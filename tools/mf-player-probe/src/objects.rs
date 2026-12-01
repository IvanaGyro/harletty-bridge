//! A Dolby stream's objects, decoded but not rendered: the audio of each bed
//! channel and each dynamic object, and where each object is over time. What
//! `--spatial` hands to Windows Spatial Sound, so that Windows renders the
//! objects itself instead of a downmix of the engine's 7.1.
//!
//! The decoder is harletty's Dolby family, the same code the Media Foundation
//! decoder links, used directly through its bridge interface (Omniphony's
//! `BRIDGE_API.md`): frames of 24-bit PCM, one label per channel, the channels
//! that carry objects, and position events in ADM Cartesian coordinates
//! (x right, y front, z up, each in [-1, 1]).

use std::collections::BTreeMap;

use abi_stable::std_types::RSlice;
use bridge_api::{FormatBridge, RChannelLabel, RCoordinateFormat, RInputTransport};
use bridge_common::family::PluginBridge;
use bridge_family_dolby::DolbyPipeline;

/// Full scale of the bridges' 24-bit samples.
const FULL_SCALE: f32 = (1 << 23) as f32;

/// A bed channel or a dynamic object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Bed(u8),
    Object(u32),
}

/// Where a dynamic object is from `sample` on, and its gain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub sample: u64,
    /// ADM Cartesian: x right, y front, z up, each in [-1, 1].
    pub pos: [f64; 3],
    pub gain: f32,
}

/// One stream's decoded sources, each as long as the whole stream.
#[derive(Debug, Default)]
pub struct Decoded {
    pub rate: u32,
    pub frames: u64,
    /// Mono float audio per source, gains already applied for beds.
    pub audio: BTreeMap<Source, Vec<f32>>,
    /// Per object, its placements in time order (the first at or before 0).
    pub placements: BTreeMap<u32, Vec<Placement>>,
    /// The bridge's name for what it decoded.
    pub label: String,
}

impl Decoded {
    /// The bed labels, in order.
    pub fn beds(&self) -> Vec<RChannelLabel> {
        self.audio
            .keys()
            .filter_map(|s| match s {
                Source::Bed(l) => Some(label_of(*l)),
                Source::Object(_) => None,
            })
            .collect()
    }

    pub fn object_ids(&self) -> Vec<u32> {
        self.audio
            .keys()
            .filter_map(|s| match s {
                Source::Object(id) => Some(*id),
                Source::Bed(_) => None,
            })
            .collect()
    }

    /// Where object `id` is at `sample`, and its gain.
    pub fn placement(&self, id: u32, sample: u64) -> Placement {
        let list = self.placements.get(&id).map(Vec::as_slice).unwrap_or(&[]);
        let i = list.partition_point(|p| p.sample <= sample);
        match i {
            0 => list.first().copied().unwrap_or(Placement {
                sample: 0,
                pos: [0.0, 1.0, 0.0],
                gain: 1.0,
            }),
            i => list[i - 1],
        }
    }

    /// Drop the first `skip` frames and keep at most `keep` after them.
    pub fn trim(&mut self, skip: u64, keep: u64) {
        let skip = skip.min(self.frames);
        let keep = keep.min(self.frames - skip);
        for samples in self.audio.values_mut() {
            samples.drain(..skip as usize);
            samples.truncate(keep as usize);
        }
        for list in self.placements.values_mut() {
            // Keep the placement in force at `skip`, moved to 0.
            let first = list.partition_point(|p| p.sample <= skip).saturating_sub(1);
            list.drain(..first);
            for p in list.iter_mut() {
                p.sample = p.sample.saturating_sub(skip);
            }
        }
        self.frames = keep;
    }
}

/// `RChannelLabel` by its `#[repr(u8)]` value, for the bed keys.
pub fn label_of(value: u8) -> RChannelLabel {
    use RChannelLabel::*;
    [
        L, R, C, LFE, Ls, Rs, Tfl, Tfr, Tsl, Tsr, Tbl, Tbr, Lsc, Rsc, Lb, Rb, Cb, Tc, Lsd, Rsd, Lw,
        Rw, Tfc, LFE2, Object, Lh, Rh, Ch, Lhs, Rhs,
    ]
    .into_iter()
    .find(|l| *l as u8 == value)
    .unwrap_or(Unknown)
}

/// Decodes a TrueHD (or E-AC-3) stream into [`Decoded`].
pub struct ObjectDecoder {
    bridge: PluginBridge<DolbyPipeline>,
    out: Decoded,
    bed_gain: BTreeMap<u32, f32>,
}

impl ObjectDecoder {
    /// `codec` is the bridge's `input_codec` name (`truehd`, `eac3`);
    /// `presentation` as the engine passes it (`None` for the best one).
    pub fn new(codec: &str, presentation: Option<&str>) -> Result<Self, String> {
        let mut bridge = PluginBridge::<DolbyPipeline>::new(false);
        if !bridge.configure("input_codec".into(), codec.into()) {
            return Err(format!(
                "the Dolby bridge does not take input_codec {codec}"
            ));
        }
        if let Some(p) = presentation
            && !bridge.configure("presentation".into(), p.into())
        {
            return Err(format!("the Dolby bridge does not take presentation {p}"));
        }
        if bridge.coordinate_format() != RCoordinateFormat::Cartesian {
            return Err("the Dolby bridge does not report Cartesian positions".into());
        }
        Ok(Self {
            bridge,
            out: Decoded::default(),
            bed_gain: BTreeMap::new(),
        })
    }

    /// One access unit, or any piece of the raw stream.
    pub fn push(&mut self, data: &[u8]) -> Result<(), String> {
        let result = self
            .bridge
            .push_packet(RSlice::from_slice(data), RInputTransport::Raw, 0);
        if !result.error_message.is_empty() {
            return Err(result.error_message.to_string());
        }
        for frame in result.frames.iter() {
            self.frame(frame);
        }
        Ok(())
    }

    fn frame(&mut self, frame: &bridge_api::RDecodedFrame) {
        let start = self.out.frames;
        let n = frame.sample_count as u64;
        let channels = frame.channel_count as usize;
        if self.out.rate == 0 {
            self.out.rate = frame.sampling_frequency;
        }
        if self.out.label.is_empty() {
            self.out.label = self.bridge.source_label().to_string();
        }
        // Which channel is which object, in this frame.
        let mut channel_object: BTreeMap<u32, u32> = BTreeMap::new();
        for meta in frame.metadata.iter() {
            for oc in meta.object_channels.iter() {
                channel_object.insert(oc.channel, oc.id);
            }
            for g in meta.channel_gains.iter() {
                self.bed_gain.insert(g.channel, db(g.gain_db));
            }
            for e in meta.events.iter() {
                let gain = db(e.gain_db);
                let list = self.out.placements.entry(e.id).or_default();
                // A gain-only event keeps the object where it was.
                let pos = if e.has_pos {
                    e.pos
                } else {
                    match list.last() {
                        Some(last) => last.pos,
                        None => continue,
                    }
                };
                list.push(Placement {
                    sample: e.sample_pos,
                    pos,
                    gain,
                });
            }
        }
        for (c, label) in frame.channel_labels.iter().enumerate().take(channels) {
            let (source, gain) = match channel_object.get(&(c as u32)) {
                Some(&id) => (
                    Source::Object(id),
                    // Object gains travel with the placement; see `placement`.
                    1.0,
                ),
                None if *label == RChannelLabel::Object => continue,
                None => (
                    Source::Bed(*label as u8),
                    *self.bed_gain.get(&(c as u32)).unwrap_or(&1.0),
                ),
            };
            let samples = self.out.audio.entry(source).or_default();
            samples.resize(start as usize, 0.0);
            samples.extend(
                (0..n as usize).map(|i| frame.pcm[i * channels + c] as f32 / FULL_SCALE * gain),
            );
        }
        self.out.frames = start + n;
    }

    /// Everything decoded, every source padded to the same length.
    pub fn finish(mut self) -> Decoded {
        let frames = self.out.frames as usize;
        for samples in self.out.audio.values_mut() {
            samples.resize(frames, 0.0);
        }
        for list in self.out.placements.values_mut() {
            list.sort_by_key(|p| p.sample);
        }
        self.out
    }
}

fn db(gain_db: i8) -> f32 {
    10f32.powf(gain_db as f32 / 20.0)
}

/// An ADM Cartesian position (x right, y front, z up) as a direction in
/// Windows Spatial Sound's frame (x right, y up, z behind the listener), on a
/// sphere of `radius` metres. The origin, which has no direction, is put in
/// front.
pub fn to_windows(pos: [f64; 3], radius: f32) -> [f32; 3] {
    let [x, y, z] = pos;
    let (wx, wy, wz) = (x, z, -y);
    let length = (wx * wx + wy * wy + wz * wz).sqrt();
    if length < 1e-6 {
        return [0.0, 0.0, -radius];
    }
    let scale = radius as f64 / length;
    [
        (wx * scale) as f32,
        (wy * scale) as f32,
        (wz * scale) as f32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adm_front_is_windows_minus_z_and_up_is_plus_y() {
        assert_eq!(to_windows([0.0, 1.0, 0.0], 1.0), [0.0, 0.0, -1.0]);
        assert_eq!(to_windows([1.0, 0.0, 0.0], 2.0), [2.0, 0.0, 0.0]);
        assert_eq!(to_windows([0.0, 0.0, 1.0], 1.0), [0.0, 1.0, 0.0]);
        assert_eq!(to_windows([0.0, 0.0, 0.0], 1.0), [0.0, 0.0, -1.0]);
        let [x, y, z] = to_windows([-1.0, 1.0, 1.0], 1.0);
        assert!((x * x + y * y + z * z - 1.0).abs() < 1e-6 && x < 0.0 && y > 0.0 && z < 0.0);
    }

    #[test]
    fn labels_round_trip() {
        for l in [
            RChannelLabel::L,
            RChannelLabel::LFE,
            RChannelLabel::Tbr,
            RChannelLabel::Rhs,
        ] {
            assert_eq!(label_of(l as u8), l);
        }
    }

    #[test]
    fn placements_hold_until_the_next_and_trim_keeps_the_one_in_force() {
        let mut d = Decoded {
            rate: 48_000,
            frames: 100,
            ..Default::default()
        };
        d.audio
            .insert(Source::Object(10), (0..100).map(|i| i as f32).collect());
        let at = |sample, x| Placement {
            sample,
            pos: [x, 0.0, 0.0],
            gain: 1.0,
        };
        d.placements
            .insert(10, vec![at(0, -1.0), at(40, 0.0), at(80, 1.0)]);
        assert_eq!(d.placement(10, 39).pos[0], -1.0);
        assert_eq!(d.placement(10, 40).pos[0], 0.0);
        d.trim(50, 20);
        assert_eq!(d.frames, 20);
        assert_eq!(d.audio[&Source::Object(10)][0], 50.0);
        assert_eq!(d.audio[&Source::Object(10)].len(), 20);
        assert_eq!(d.placement(10, 0).pos[0], 0.0);
        assert_eq!(d.placement(10, 30).pos[0], 1.0);
    }
}

/// Decodes `HARLETTY_MF_TRUEHD_DIR/atmos.thd` when that is set: the object
/// count, the label, and that the events fall inside the decoded frames.
#[cfg(test)]
mod sample {
    use super::*;

    #[test]
    fn atmos_thd_decodes_to_objects_with_placements() {
        let Some(dir) = std::env::var_os("HARLETTY_MF_TRUEHD_DIR") else {
            eprintln!("skipped: HARLETTY_MF_TRUEHD_DIR is not set");
            return;
        };
        let stream = std::fs::read(std::path::Path::new(&dir).join("atmos.thd")).unwrap();
        let mut decoder = ObjectDecoder::new("truehd", None).unwrap();
        for piece in stream.chunks(4096) {
            decoder.push(piece).unwrap();
        }
        let d = decoder.finish();
        let last_event = d.placements.values().flatten().map(|p| p.sample).max();
        eprintln!(
            "{}: {} Hz, {} frames, beds {:?}, {} objects, {} placements, last event at {:?}",
            d.label,
            d.rate,
            d.frames,
            d.beds(),
            d.object_ids().len(),
            d.placements.values().map(Vec::len).sum::<usize>(),
            last_event
        );
        for id in d.object_ids().iter().take(4) {
            let peak = d.audio[&Source::Object(*id)]
                .iter()
                .fold(0f32, |m, v| m.max(v.abs()));
            eprintln!(
                "object {id}: peak {peak:.4}, placements {:?}",
                d.placements
                    .get(id)
                    .map(|l| l.iter().take(3).collect::<Vec<_>>())
            );
        }
        assert_eq!(d.rate, 48_000);
        assert!(!d.object_ids().is_empty(), "no objects");
        assert!(
            last_event.unwrap() < d.frames,
            "events past the decoded frames"
        );
        for id in d.object_ids() {
            assert!(
                d.placements.contains_key(&id),
                "object {id} has no placement"
            );
        }
    }
}
