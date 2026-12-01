//! Real TrueHD through the session: an Atmos stream and a 5.1 one, downloaded
//! by CI (never committed; see `.github/workflows`). Point
//! `HARLETTY_MF_TRUEHD_DIR` at a folder holding
//!
//! - `atmos.thd`: https://fate-suite.ffmpeg.org/truehd/atmos.thd
//! - `ffvii.mkv`: "TrueHD Sample 1 (Final Fantasy VII Advent Children).mkv",
//!   from https://samples.ffmpeg.org/A-codecs/TrueHD/. Its audio blocks are
//!   fed one by one with their timestamps, as a player's demuxer would.
//!
//! Without the variable the tests say so and pass, so a plain `cargo test`
//! needs no download; CI also sets `HARLETTY_MF_REQUIRE_TRUEHD=1`, which makes
//! a missing file a failure.

use std::path::PathBuf;

use harletty_mf::portable::codecs::{CODECS, Codec};
use harletty_mf::portable::session::{Block, Session, Setup};

mod built;

const STEREO: u32 = 0x3;
/// 7.1.4: FL FR C LFE BL BR SL SR TFL TFR TBL TBR.
const SEVEN_ONE_FOUR: u32 = 0x63F | 0x1000 | 0x4000 | 0x8000 | 0x20000;

fn truehd() -> &'static Codec {
    CODECS.iter().find(|c| c.option == "truehd").unwrap()
}

/// The sample `name`, or `None` (a skip) when no folder was given.
fn sample(name: &str) -> Option<Vec<u8>> {
    let Some(dir) = std::env::var_os("HARLETTY_MF_TRUEHD_DIR").map(PathBuf::from) else {
        assert!(
            std::env::var_os("HARLETTY_MF_REQUIRE_TRUEHD").is_none(),
            "HARLETTY_MF_REQUIRE_TRUEHD is set but HARLETTY_MF_TRUEHD_DIR is not"
        );
        eprintln!("skipped: HARLETTY_MF_TRUEHD_DIR is not set");
        return None;
    };
    Some(std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}")))
}

/// One Matroska block of the audio track: its payload and its time.
struct Packet {
    data: Vec<u8>,
    pts_hns: i64,
}

/// The vint at `at`: (value, length). `None` for an unknown size (all ones).
fn vint(bytes: &[u8], at: usize, keep_marker: bool) -> Option<(Option<u64>, usize)> {
    let first = *bytes.get(at)?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || at + len > bytes.len() {
        return None;
    }
    let mut value = if keep_marker {
        first as u64
    } else {
        (first as u64) & ((1u64 << (8 - len)) - 1)
    };
    let mut ones = value == (1u64 << (8 - len)) - 1;
    for &b in &bytes[at + 1..at + len] {
        value = (value << 8) | b as u64;
        ones &= b == 0xFF;
    }
    Some((
        if ones && !keep_marker {
            None
        } else {
            Some(value)
        },
        len,
    ))
}

/// The audio track's blocks, in file order. A flat scan: the master elements
/// that matter are stepped into, everything else is skipped by its size, so
/// unknown-size segments and clusters need no special case. Lacing is not
/// handled (TrueHD in Matroska is not laced).
fn mkv_audio_packets(bytes: &[u8]) -> Vec<Packet> {
    const MASTERS: [u64; 5] = [0x18538067, 0x1F43B675, 0xA0, 0x1654AE6B, 0xAE];
    let (mut at, mut scale_ns, mut cluster_ms) = (0usize, 1_000_000u64, 0u64);
    let (mut entry_number, mut entry_audio, mut audio_track) = (0u64, false, None);
    let mut packets = Vec::new();
    while at < bytes.len() {
        let Some((Some(id), id_len)) = vint(bytes, at, true) else {
            break;
        };
        let Some((size, size_len)) = vint(bytes, at + id_len, false) else {
            break;
        };
        let body = at + id_len + size_len;
        if MASTERS.contains(&id) {
            if id == 0xAE {
                (entry_number, entry_audio) = (0, false);
            }
            at = body;
            continue;
        }
        let end = body + size.unwrap_or(0) as usize;
        let payload = bytes.get(body..end.min(bytes.len())).unwrap_or(&[]);
        let uint = |p: &[u8]| p.iter().fold(0u64, |v, &b| (v << 8) | b as u64);
        match id {
            0x2AD7B1 => scale_ns = uint(payload),
            // Track number and type may come in either order.
            0xD7 | 0x83 => {
                if id == 0xD7 {
                    entry_number = uint(payload);
                } else {
                    entry_audio = uint(payload) == 2;
                }
                if entry_audio && entry_number != 0 {
                    audio_track = Some(entry_number);
                }
            }
            0xE7 => cluster_ms = uint(payload),
            0xA3 | 0xA1 => {
                if let Some((Some(number), n)) = vint(payload, 0, false) {
                    if Some(number) == audio_track && payload.len() > n + 3 {
                        let rel = i16::from_be_bytes([payload[n], payload[n + 1]]) as i64;
                        let ticks = cluster_ms as i64 + rel;
                        packets.push(Packet {
                            data: payload[n + 3..].to_vec(),
                            pts_hns: ticks * scale_ns as i64 / 100,
                        });
                    }
                }
            }
            _ => {}
        }
        at = end;
    }
    packets
}

fn setup(tag: &str) -> Setup {
    Setup {
        work_dir: std::env::temp_dir().join(format!("harletty-mf-{tag}-{}", std::process::id())),
        engine_config: None,
        stereo_endpoint_mask: None,
    }
}

fn decode(session: &mut Session, stream: &[u8], size: usize) -> Vec<Block> {
    let mut blocks = Vec::new();
    for piece in stream.chunks(size) {
        blocks.extend(session.push(piece, None).expect("push"));
    }
    blocks.extend(session.drain().expect("drain"));
    blocks
}

fn frames(blocks: &[Block]) -> usize {
    blocks.iter().map(|b| b.frames).sum()
}

fn peak(blocks: &[Block]) -> f32 {
    blocks
        .iter()
        .flat_map(|b| b.samples.iter())
        .fold(0.0, |m, &v| m.max(v.abs()))
}

/// Decode `name` to `mask` and check what any real stream must satisfy; returns
/// the blocks for further checks.
fn plays(name: &str, mask: u32, tag: &str) -> Option<Vec<Block>> {
    let stream = sample(name)?;
    let mut session = Session::open(truehd(), 48_000, mask, &setup(tag)).expect("open");
    if mask == STEREO {
        // A stereo endpoint gets the whole stream on 7.1 (plan, Phase 6 step 0).
        assert_eq!((session.channels(), session.mask()), (8, 0x63F));
    }
    let blocks = decode(&mut session, &stream, 4096);
    let seconds = frames(&blocks) as f64 / 48_000.0;
    eprintln!(
        "{name} -> 0x{mask:X}: {} blocks, {seconds:.2} s, peak {}",
        blocks.len(),
        peak(&blocks)
    );
    assert!(!blocks.is_empty(), "{name}: no output");
    for b in &blocks {
        assert_eq!(b.samples.len(), b.frames * session.channels() as usize);
    }
    for pair in blocks.windows(2) {
        assert_eq!(pair[0].start_hns + pair[0].duration_hns, pair[1].start_hns);
    }
    assert!(peak(&blocks) > 1e-3, "{name}: silent output");
    assert!(peak(&blocks) < 8.0, "{name}: absurd peak {}", peak(&blocks));
    Some(blocks)
}

#[test]
fn an_atmos_stream_renders_to_seven_one_four() {
    plays("atmos.thd", SEVEN_ONE_FOUR, "atmos-714");
}

#[test]
fn an_atmos_stream_on_a_stereo_endpoint_renders_to_seven_one() {
    plays("atmos.thd", STEREO, "atmos-stereo");
}

/// The Matroska sample, packet by packet with timestamps.
fn plays_mkv(mask: u32, tag: &str) -> Option<(Vec<Packet>, Vec<Block>)> {
    let packets = mkv_audio_packets(&sample("ffvii.mkv")?);
    assert!(packets.len() > 100, "found {} audio blocks", packets.len());
    let mut session = Session::open(truehd(), 48_000, mask, &setup(tag)).expect("open");
    let mut blocks = Vec::new();
    for p in &packets {
        blocks.extend(session.push(&p.data, Some(p.pts_hns)).expect("push"));
    }
    blocks.extend(session.drain().expect("drain"));
    let seconds = frames(&blocks) as f64 / 48_000.0;
    eprintln!(
        "ffvii.mkv -> 0x{mask:X}: {} packets, {} blocks, {seconds:.2} s, peak {}",
        packets.len(),
        blocks.len(),
        peak(&blocks)
    );
    // Every packet is stamped and each stamp re-anchors the clock (plan,
    // "Timestamps"), while Matroska stamps are whole milliseconds: a block may
    // start up to a millisecond off where the last one ended. Not more.
    for pair in blocks.windows(2) {
        let gap = pair[1].start_hns - (pair[0].start_hns + pair[0].duration_hns);
        assert!(gap.abs() <= 10_000, "gap of {gap} x 100 ns between blocks");
    }
    assert!(peak(&blocks) > 1e-3, "silent output");
    // The sample is 16.18 s long.
    assert!((15.5..=16.5).contains(&seconds), "{seconds} s");
    Some((packets, blocks))
}

#[test]
fn a_five_one_track_plays_through_its_whole_length_to_seven_one_four() {
    plays_mkv(SEVEN_ONE_FOUR, "ffvii-714");
}

#[test]
fn a_five_one_track_on_a_stereo_endpoint_renders_to_seven_one_on_the_timeline() {
    if let Some((packets, blocks)) = plays_mkv(STEREO, "ffvii-stereo") {
        // Output starts where the first packet does, and ends near the last.
        let first = packets[0].pts_hns;
        assert!(
            (blocks[0].start_hns - first).abs() < 2_000_000,
            "starts off"
        );
        let last = blocks.last().unwrap();
        let end = last.start_hns + last.duration_hns;
        assert!(
            (end - packets.last().unwrap().pts_hns).abs() < 5_000_000,
            "ends off"
        );
    }
}

#[test]
fn the_linked_in_decoder_equals_the_bridge_dll_on_real_truehd() {
    let file = harletty_mf::portable::session::bridge_file_name(truehd().bridge);
    let bridges = built::dir_of(&file).unwrap_or_else(|| panic!("{file} was not built"));
    for name in ["atmos.thd", "ffvii.mkv"] {
        let Some(mut stream) = sample(name) else {
            return;
        };
        if name.ends_with(".mkv") {
            // The audio payloads back to back, as one raw stream.
            stream = mkv_audio_packets(&stream)
                .into_iter()
                .flat_map(|p| p.data)
                .collect();
        }
        let mut linked = Session::open(truehd(), 48_000, STEREO, &setup("eq-a")).unwrap();
        let mut reference =
            Session::open_reference(truehd(), 48_000, STEREO, &setup("eq-b"), &bridges).unwrap();
        assert_eq!(
            decode(&mut linked, &stream, 4096),
            decode(&mut reference, &stream, 4096),
            "{name}: the two sessions differ"
        );
    }
}

/// This process's memory (MiB) and open handles (file descriptors off Windows).
fn resources() -> (f64, u64) {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
        let process = GetCurrentProcess();
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        let _ = GetProcessMemoryInfo(process, &mut counters, counters.cb);
        let mut handles = 0u32;
        let _ = GetProcessHandleCount(process, &mut handles);
        (counters.WorkingSetSize as f64 / 1048576.0, handles as u64)
    }
    #[cfg(not(windows))]
    {
        let pages: f64 = std::fs::read_to_string("/proc/self/statm")
            .ok()
            .and_then(|s| s.split_whitespace().nth(1)?.parse().ok())
            .unwrap_or(0.0);
        let fds = std::fs::read_dir("/proc/self/fd").map_or(0, |d| d.count() as u64);
        (pages * 4096.0 / 1048576.0, fds)
    }
}

/// The plan's soak (Phase 3, step 6) without a player or a person: open a
/// session, decode the whole TrueHD track with seeks in it (`reset` every 2000
/// packets, as a flush on a seek does), drop the session, and again, for
/// `HARLETTY_MF_SOAK_SECS` seconds. Memory and handles are sampled after each
/// round; after the warm-up rounds they must stay flat. Off unless the variable
/// is set (CI sets it).
#[test]
fn soak_neither_memory_nor_handles_grow() {
    let seconds: u64 = std::env::var("HARLETTY_MF_SOAK_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if seconds == 0 {
        eprintln!("skipped: HARLETTY_MF_SOAK_SECS is not set");
        return;
    }
    let Some(file) = sample("ffvii.mkv") else {
        return;
    };
    let packets = mkv_audio_packets(&file);
    let started = std::time::Instant::now();
    let mut series: Vec<(f64, u64)> = Vec::new();
    let mut round = 0;
    while started.elapsed().as_secs() < seconds {
        let mut session =
            Session::open(truehd(), 48_000, STEREO, &setup(&format!("soak{round}"))).unwrap();
        for (i, p) in packets.iter().enumerate() {
            if i % 2000 == 1999 {
                session.reset();
            }
            session.push(&p.data, Some(p.pts_hns)).expect("push");
        }
        session.drain().expect("drain");
        drop(session);
        series.push(resources());
        let (mib, handles) = series[series.len() - 1];
        eprintln!(
            "round {round} (+{}s): {mib:.1} MiB, {handles} handles",
            started.elapsed().as_secs()
        );
        round += 1;
    }
    assert!(
        series.len() >= 8,
        "only {} rounds in {seconds} s",
        series.len()
    );
    // The first rounds fill caches (tables, thread pools): the baseline is the
    // highest of rounds 3-4; the rest must not rise above it by more than noise.
    let baseline = &series[2..4];
    let (base_mib, base_handles) = (
        baseline.iter().map(|r| r.0).fold(0.0, f64::max),
        baseline.iter().map(|r| r.1).max().unwrap(),
    );
    let rest = &series[4..];
    let (top_mib, top_handles) = (
        rest.iter().map(|r| r.0).fold(0.0, f64::max),
        rest.iter().map(|r| r.1).max().unwrap(),
    );
    eprintln!(
        "soak: {} rounds; baseline {base_mib:.1} MiB / {base_handles} handles, \
         highest after {top_mib:.1} MiB / {top_handles} handles",
        series.len()
    );
    assert!(
        top_mib <= base_mib + 30.0,
        "memory grew: {base_mib:.1} -> {top_mib:.1} MiB"
    );
    assert!(
        top_handles <= base_handles + 16,
        "handles grew: {base_handles} -> {top_handles}"
    );
    // A leak per round shows as a trend too: the last quarter against the first.
    let quarter = rest.len() / 4;
    if quarter > 0 {
        let mean = |r: &[(f64, u64)]| r.iter().map(|x| x.0).sum::<f64>() / r.len() as f64;
        let (early, late) = (mean(&rest[..quarter]), mean(&rest[rest.len() - quarter..]));
        assert!(
            late <= early + 15.0,
            "memory trends upward: {early:.1} -> {late:.1} MiB"
        );
    }
}

// Phase 6 step 0: a stereo endpoint with `stereo_endpoint_mask` at 7.1.4.

/// All of a render's samples, interleaved.
fn samples(blocks: &[Block]) -> Vec<f32> {
    blocks
        .iter()
        .flat_map(|b| b.samples.iter().copied())
        .collect()
}

/// Per-channel peaks of an interleaved render of `channels` channels.
fn channel_peaks(blocks: &[Block], channels: usize) -> Vec<f32> {
    let mut peaks = vec![0f32; channels];
    for frame in samples(blocks).chunks_exact(channels) {
        for (p, v) in peaks.iter_mut().zip(frame) {
            *p = p.max(v.abs());
        }
    }
    peaks
}

/// `stream` decoded for a stereo endpoint, with `stereo_endpoint_mask` set.
fn on_a_stereo_endpoint(stream: &[u8], option: Option<u32>, tag: &str) -> Vec<Block> {
    let mut setup = setup(tag);
    setup.stereo_endpoint_mask = option;
    let mut session = Session::open(truehd(), 48_000, STEREO, &setup).expect("open");
    decode(&mut session, stream, 4096)
}

#[test]
fn a_five_one_track_leaves_the_tops_silent_at_seven_one_four() {
    let Some(stream) = sample("ffvii.mkv") else {
        return;
    };
    let stream: Vec<u8> = mkv_audio_packets(&stream)
        .into_iter()
        .flat_map(|p| p.data)
        .collect();
    let seven_one = on_a_stereo_endpoint(&stream, None, "ffvii-tops-71");
    let seven_one_four = on_a_stereo_endpoint(&stream, Some(SEVEN_ONE_FOUR), "ffvii-tops-714");
    eprintln!(
        "ffvii.mkv at 7.1.4, channel peaks {:?}",
        channel_peaks(&seven_one_four, 12)
    );
    let (a, b) = (samples(&seven_one), samples(&seven_one_four));
    assert!(peak(&seven_one) > 1e-3, "silent output");
    assert_eq!(
        a.len() / 8,
        b.len() / 12,
        "the two renders differ in length"
    );
    for (frame8, frame12) in a.chunks_exact(8).zip(b.chunks_exact(12)) {
        assert_eq!(
            frame8,
            &frame12[..8],
            "the bed differs between 7.1 and 7.1.4"
        );
        assert_eq!(&frame12[8..], &[0.0; 4], "the top channels are not silent");
    }
}

#[test]
fn an_atmos_stream_puts_signal_in_the_tops_at_seven_one_four() {
    let Some(stream) = sample("atmos.thd") else {
        return;
    };
    let blocks = on_a_stereo_endpoint(&stream, Some(SEVEN_ONE_FOUR), "atmos-tops-714");
    let peaks = channel_peaks(&blocks, 12);
    eprintln!("atmos.thd at 7.1.4, channel peaks {peaks:?}");
    // The sample's objects reach the tops only faintly (about -109 dBFS
    // when this was written), but a stream without objects gives exactly 0.
    assert!(
        peaks[8..].iter().all(|&p| p > 0.0),
        "a top channel is silent: {peaks:?}"
    );
}
