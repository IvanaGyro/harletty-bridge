//! The session on the real engine and the real bridge libraries, decoding the
//! repository's own fixtures (the E-AC-3 JOC and DTS ones the bridge tests use).
//!
//! The decoders are linked into the library (plan D10). The reference session
//! loads the same families as bridge DLLs through `Engine::from_paths`: the
//! cdylibs cargo builds because the plugin crates are dev-dependencies, next to
//! this test's executable.

use std::path::{Path, PathBuf};

use harletty_mf::portable::codecs::{CODECS, Codec};
use harletty_mf::portable::session::{self, Block, Session, Setup};

mod built;

const EAC3: &[u8] = include_bytes!("../../harletty/tests/fixtures/joc_atmos_1s.eac3");
const DTS: &[u8] = include_bytes!("../../harletty/tests/fixtures/dts_core_tone_10f.dts");

const STEREO: u32 = 0x3;
/// 7.1.4: FL FR C LFE BL BR SL SR TFL TFR TBL TBR.
const SEVEN_ONE_FOUR: u32 = 0x63F | 0x1000 | 0x4000 | 0x8000 | 0x20000;

fn codec(option: &str) -> &'static Codec {
    CODECS.iter().find(|c| c.option == option).unwrap()
}

/// The folder holding `codec`'s bridge library, built because the plugin
/// crates are dev-dependencies (see `built`).
fn bridge_dir(codec: &Codec) -> PathBuf {
    let file = session::bridge_file_name(codec.bridge);
    built::dir_of(&file).unwrap_or_else(|| panic!("{file} was not built"))
}

fn setup(tag: &str) -> Setup {
    let work = std::env::temp_dir().join(format!("harletty-mf-{tag}-{}", std::process::id()));
    Setup {
        work_dir: work,
        engine_config: None,
        stereo_endpoint_mask: None,
    }
}

/// The stream as a host feeds it: pieces of `size` bytes.
fn decode(session: &mut Session, stream: &[u8], size: usize) -> Vec<Block> {
    let mut blocks = Vec::new();
    for piece in stream.chunks(size) {
        blocks.extend(session.push(piece, None).expect("push"));
    }
    blocks.extend(session.drain().expect("drain"));
    blocks
}

fn peak(blocks: &[Block]) -> f32 {
    blocks
        .iter()
        .flat_map(|b| b.samples.iter())
        .fold(0.0, |m, &v| m.max(v.abs()))
}

fn frames(blocks: &[Block]) -> usize {
    blocks.iter().map(|b| b.frames).sum()
}

#[test]
fn joc_objects_render_to_a_seven_one_four_layout() {
    let mut session =
        Session::open(codec("eac3"), 48_000, SEVEN_ONE_FOUR, &setup("joc")).expect("open");
    assert_eq!((session.channels(), session.mask()), (12, SEVEN_ONE_FOUR));
    let blocks = decode(&mut session, EAC3, 64 * 1024);
    eprintln!(
        "joc: {} blocks, {} frames, peak {}",
        blocks.len(),
        frames(&blocks),
        peak(&blocks)
    );
    assert!(!blocks.is_empty());
    for b in &blocks {
        assert_eq!(b.samples.len(), b.frames * 12);
    }
    // About a second of audio, and not silence.
    let seconds = frames(&blocks) as f64 / 48_000.0;
    assert!((0.5..=2.0).contains(&seconds), "{seconds} s");
    assert!(peak(&blocks) > 1e-3, "silent output");
}

#[test]
fn blocks_tile_on_the_timeline() {
    let mut session = Session::open(codec("eac3"), 48_000, STEREO, &setup("tile")).expect("open");
    let blocks = decode(&mut session, EAC3, 64 * 1024);
    assert!(blocks.len() > 1);
    for pair in blocks.windows(2) {
        assert_eq!(pair[0].start_hns + pair[0].duration_hns, pair[1].start_hns);
    }
}

#[test]
fn the_same_stream_in_other_piece_sizes_decodes_the_same() {
    let mut a = Session::open(codec("eac3"), 48_000, STEREO, &setup("a")).expect("open");
    let mut b = Session::open(codec("eac3"), 48_000, STEREO, &setup("b")).expect("open");
    let one = decode(&mut a, EAC3, 64 * 1024);
    let other = decode(&mut b, EAC3, 4 * 1024);
    assert_eq!(frames(&one), frames(&other));
    assert_eq!(peak(&one), peak(&other));
}

#[test]
fn dts_core_decodes_to_stereo() {
    let mut session = Session::open(codec("dts"), 48_000, STEREO, &setup("dts")).expect("open");
    let blocks = decode(&mut session, DTS, 64 * 1024);
    eprintln!(
        "dts: {} blocks, {} frames, peak {}",
        blocks.len(),
        frames(&blocks),
        peak(&blocks)
    );
    assert!(frames(&blocks) > 0);
    assert!(peak(&blocks) > 1e-3, "silent output");
}

#[test]
fn reset_forgets_the_stream_but_not_the_setup() {
    let mut session = Session::open(codec("eac3"), 48_000, STEREO, &setup("reset")).expect("open");
    let first = decode(&mut session, EAC3, 64 * 1024);
    session.reset();
    let second = decode(&mut session, EAC3, 64 * 1024);
    assert_eq!(frames(&first), frames(&second));
    // The second pass starts over on the timeline.
    assert_eq!(second[0].start_hns, first[0].start_hns);
}

/// The linked-in session is the bridge-DLL session: same engine, same
/// output, bit for bit, on every fixture and every output.
#[test]
fn linked_in_decoders_equal_the_bridge_dlls() {
    let cases: [(&str, &[u8], u32); 4] = [
        ("eac3", EAC3, SEVEN_ONE_FOUR),
        ("eac3", EAC3, STEREO),
        ("dts", DTS, STEREO),
        ("dts", DTS, SEVEN_ONE_FOUR),
    ];
    for (option, stream, mask) in cases {
        let codec = codec(option);
        let mut linked = Session::open(codec, 48_000, mask, &setup("linked")).expect("linked");
        let mut reference =
            Session::open_reference(codec, 48_000, mask, &setup("ref"), &bridge_dir(codec))
                .expect("reference");
        let (a, b) = (
            decode(&mut linked, stream, 4 * 1024),
            decode(&mut reference, stream, 4 * 1024),
        );
        assert!(!a.is_empty(), "{option} 0x{mask:X}: no output");
        assert_eq!(a, b, "{option} 0x{mask:X}: the two sessions differ");
    }
}

#[test]
fn a_missing_bridge_is_an_error_naming_the_file() {
    let err = Session::open_reference(
        codec("dts"),
        48_000,
        STEREO,
        &setup("missing"),
        Path::new("no-such-folder"),
    )
    .unwrap_err();
    assert!(
        err.contains("not found") && err.contains("harletty_dts_bridge"),
        "{err}"
    );
}

/// A deterministic stream of pseudo-random numbers, so a failure reproduces.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

/// Feed `stream` to a fresh session in 1 KiB pieces, ignoring what comes out:
/// the point is only that it returns. Errors are fine (a host reports them and
/// goes on); a panic or a hang is not.
fn survives(option: &str, stream: Vec<u8>, label: &str) {
    let (done, result) = std::sync::mpsc::channel();
    let option = option.to_owned();
    let tag = label.to_owned();
    std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(|| {
            let mut session =
                Session::open(codec(&option), 48_000, STEREO, &setup(&tag)).expect("open");
            for piece in stream.chunks(1024) {
                // The transform resets after an error; so does this.
                if session.push(piece, None).is_err() {
                    session.reset();
                }
            }
            let _ = session.drain();
        });
        let _ = done.send(outcome.is_ok());
    });
    match result.recv_timeout(std::time::Duration::from_secs(120)) {
        Ok(true) => {}
        Ok(false) => panic!("{label}: the session panicked"),
        Err(_) => panic!("{label}: the session did not return"),
    }
}

#[test]
fn corrupted_and_truncated_streams_never_panic_or_hang() {
    for (option, fixture) in [("eac3", EAC3), ("dts", DTS)] {
        let mut rng = Lcg(0x5EED);
        // Truncated anywhere, including mid-frame.
        for cut in [1, 7, fixture.len() / 3, fixture.len() / 2 + 1] {
            survives(
                option,
                fixture[..cut].to_vec(),
                &format!("{option}-cut{cut}"),
            );
        }
        // Bits flipped: a few, many, and in the header of the first frame.
        for (n, label) in [(1, "one"), (16, "few"), (fixture.len() / 8, "many")] {
            let mut bytes = fixture.to_vec();
            for _ in 0..n {
                let at = rng.next() as usize % bytes.len();
                bytes[at] ^= 1 << (rng.next() % 8);
            }
            survives(option, bytes, &format!("{option}-flip-{label}"));
        }
        let mut head = fixture.to_vec();
        for byte in head.iter_mut().take(16) {
            *byte ^= 0xFF;
        }
        survives(option, head, &format!("{option}-head"));
        // Garbage, and nothing sensible at all.
        let garbage: Vec<u8> = (0..64 * 1024).map(|_| rng.next() as u8).collect();
        survives(option, garbage, &format!("{option}-garbage"));
        survives(option, vec![0; 64 * 1024], &format!("{option}-zeros"));
        survives(option, vec![0xFF; 64 * 1024], &format!("{option}-ones"));
    }
}

/// A session whose engine is configured by `yaml` (Omniphony's `config.yaml`
/// schema), the way a user's `mf-config.yaml` configures it.
fn configured(option: &str, mask: u32, yaml: &str, tag: &str) -> Session {
    let mut setup = setup(tag);
    std::fs::create_dir_all(&setup.work_dir).unwrap();
    let path = setup.work_dir.join("mf-config.yaml");
    std::fs::write(&path, yaml).unwrap();
    setup.engine_config = Some(path);
    Session::open(codec(option), 48_000, mask, &setup).unwrap_or_else(|e| panic!("open: {e}"))
}

fn render(session: &mut Session, stream: &[u8]) -> Vec<Block> {
    decode(session, stream, 4 * 1024)
}

#[test]
fn the_engine_takes_drc_from_the_config() {
    let plain = render(
        &mut Session::open(codec("eac3"), 48_000, STEREO, &setup("drc-plain")).unwrap(),
        EAC3,
    );
    let off = render(
        &mut configured("eac3", STEREO, "render:\n  drc_mode: Off\n", "drc-off"),
        EAC3,
    );
    let heavy = render(
        &mut configured(
            "eac3",
            STEREO,
            "render:\n  drc_mode: heavy/RF\n",
            "drc-heavy",
        ),
        EAC3,
    );
    // Off is the default; heavy compression changes the signal.
    assert_eq!(plain, off, "drc_mode: Off is not the default");
    assert_eq!(frames(&heavy), frames(&off));
    assert_ne!(heavy, off, "drc_mode: heavy/RF changed nothing");
}

#[test]
fn the_engine_takes_the_presentation_from_the_config() {
    // A substream the stream does not have must not stop playback: the bridge
    // keeps its default (the engine warns), and the audio is the default's.
    let plain = render(
        &mut Session::open(codec("eac3"), 48_000, STEREO, &setup("pres-plain")).unwrap(),
        EAC3,
    );
    let asked = render(
        &mut configured("eac3", STEREO, "render:\n  presentation: 3\n", "pres-3"),
        EAC3,
    );
    assert!(!asked.is_empty());
    assert_eq!(frames(&plain), frames(&asked));
}

#[test]
fn a_config_that_does_not_parse_means_the_defaults_not_a_failure() {
    let plain = render(
        &mut Session::open(codec("dts"), 48_000, STEREO, &setup("cfg-plain")).unwrap(),
        DTS,
    );
    let broken = render(
        &mut configured(
            "dts",
            STEREO,
            "render: [this is: not\n  a mapping",
            "cfg-broken",
        ),
        DTS,
    );
    assert_eq!(plain, broken);
}

// Phase 6 step 0: what a stereo or mono endpoint gets.

const SEVEN_ONE: u32 = 0x63F;

fn with_option(tag: &str, stereo_endpoint_mask: Option<u32>) -> Setup {
    let mut setup = setup(tag);
    setup.stereo_endpoint_mask = stereo_endpoint_mask;
    setup
}

/// All of a stream's samples, interleaved.
fn samples(blocks: &[Block]) -> Vec<f32> {
    blocks
        .iter()
        .flat_map(|b| b.samples.iter().copied())
        .collect()
}

#[test]
fn a_stereo_or_mono_endpoint_gets_seven_one_or_seven_one_four_on_request() {
    for endpoint in [STEREO, 0x4] {
        for (option, channels, mask) in [
            (None, 8, SEVEN_ONE),
            (Some(SEVEN_ONE_FOUR), 12, SEVEN_ONE_FOUR),
            (Some(STEREO), 8, SEVEN_ONE), // too small: refused, 7.1
        ] {
            let tag = format!("ep-{endpoint:X}-{option:?}");
            let session =
                Session::open(codec("eac3"), 48_000, endpoint, &with_option(&tag, option))
                    .expect("open");
            assert_eq!(
                (session.channels(), session.mask()),
                (channels, mask),
                "endpoint 0x{endpoint:X}, stereo_endpoint_mask {option:?}"
            );
        }
    }
    // A 5.1 endpoint keeps its own layout, whatever the option says.
    let five_one = Session::open(
        codec("eac3"),
        48_000,
        0x3F,
        &with_option("ep-51", Some(SEVEN_ONE_FOUR)),
    )
    .expect("open");
    assert_eq!((five_one.channels(), five_one.mask()), (6, 0x3F));
}

/// At 7.1.4, a stream without objects must leave the four top channels exactly
/// silent, and its other eight channels must be the 7.1 session's, sample for
/// sample: the extra layout adds speakers, not a different render.
fn tops_silent_and_the_rest_as_at_seven_one(seven_one: &[Block], seven_one_four: &[Block]) {
    let (a, b) = (samples(seven_one), samples(seven_one_four));
    assert!(!a.is_empty(), "no output");
    assert_eq!(
        a.len() / 8,
        b.len() / 12,
        "the two renders differ in length"
    );
    let mut top_peak = 0f32;
    for (frame8, frame12) in a.chunks_exact(8).zip(b.chunks_exact(12)) {
        assert_eq!(
            frame8,
            &frame12[..8],
            "the bed differs between 7.1 and 7.1.4"
        );
        top_peak = frame12[8..].iter().fold(top_peak, |m, &v| m.max(v.abs()));
    }
    assert_eq!(top_peak, 0.0, "the top channels are not silent");
}

#[test]
fn a_stream_without_objects_leaves_the_tops_silent_at_seven_one_four() {
    let seven_one = decode(
        &mut Session::open(codec("dts"), 48_000, STEREO, &with_option("dts-71", None)).unwrap(),
        DTS,
        4096,
    );
    let seven_one_four = decode(
        &mut Session::open(
            codec("dts"),
            48_000,
            STEREO,
            &with_option("dts-714", Some(SEVEN_ONE_FOUR)),
        )
        .unwrap(),
        DTS,
        4096,
    );
    eprintln!(
        "dts core: 7.1 peak {}, 7.1.4 peak {}",
        peak(&seven_one),
        peak(&seven_one_four)
    );
    assert!(peak(&seven_one) > 1e-3, "silent output");
    tops_silent_and_the_rest_as_at_seven_one(&seven_one, &seven_one_four);
}

#[test]
fn binaural_only_when_the_engine_configuration_asks_for_it() {
    let asked = configured(
        "eac3",
        STEREO,
        "render:\n  binaural:\n    output_mode: binaural\n",
        "bin-asked",
    );
    assert_eq!((asked.channels(), asked.mask()), (2, STEREO));
    let mut asked = asked;
    let blocks = render(&mut asked, EAC3);
    assert!(peak(&blocks) > 1e-3, "silent binaural output");
    // Another engine setting alone does not switch it on.
    let other = configured(
        "eac3",
        STEREO,
        "render:\n  drc_mode: Off\n",
        "bin-not-asked",
    );
    assert_eq!((other.channels(), other.mask()), (8, SEVEN_ONE));
}
