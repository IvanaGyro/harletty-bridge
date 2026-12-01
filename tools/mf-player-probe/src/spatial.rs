//! `--spatial`: play a Dolby stream's objects through Windows Spatial Sound
//! (`ISpatialAudioClient`), so that the spatial format chosen in Windows'
//! sound settings (Windows Sonic for Headphones, Dolby Atmos for Headphones,
//! …) renders the objects itself. The reference that the engine's 7.1 render,
//! downmixed by Windows, is compared with.
//!
//! The passage is read with a Media Foundation source reader (compressed, no
//! decoder), decoded by `objects`, then streamed out: each bed channel the
//! spatial format has natively as a static object, every other bed channel
//! and every dynamic object as a dynamic object, placed per buffer at its
//! position in force.

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::{VT_BLOB, VT_I8};
use windows::core::{GUID, HSTRING};

use bridge_api::RChannelLabel;

use crate::objects::{Decoded, ObjectDecoder, Source, label_of, to_windows};

/// TrueHD's Media Foundation subtype (`MFAudioFormat_Dolby_TrueHD`, not in
/// the `windows` crate).
const TRUEHD: GUID = GUID::from_u128(0xeb27cec4_163e_4ca3_8b74_8e25f91b517e);
/// Where dynamic objects are placed: a sphere of this many metres.
const RADIUS_M: f32 = 1.0;

/// Read `seconds` of the first audio track from `start` s, and decode its
/// objects.
pub fn decode(file: &str, start: u64, seconds: u64) -> Result<Decoded, String> {
    let e = |what: &str, err: windows::core::Error| format!("{what}: {err}");
    unsafe {
        let path = std::path::absolute(file).unwrap_or_else(|_| file.into());
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)
            .map_err(|x| e("open the file", x))?;
        let all = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
        let audio = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
        reader
            .SetStreamSelection(all, false)
            .map_err(|x| e("streams", x))?;
        reader
            .SetStreamSelection(audio, true)
            .map_err(|x| e("audio stream", x))?;
        let subtype = reader
            .GetNativeMediaType(audio, 0)
            .and_then(|t| t.GetGUID(&MF_MT_SUBTYPE))
            .map_err(|x| e("audio type", x))?;
        let codec = match subtype {
            TRUEHD => "truehd",
            s if s == MFAudioFormat_Dolby_DDPlus => "eac3",
            s if s == MFAudioFormat_Dolby_AC3 => "ac3",
            s => {
                return Err(format!(
                    "the first audio track is {s:?}, not TrueHD or E-AC-3"
                ));
            }
        };
        let start_hns = start as i64 * 10_000_000;
        if start > 0 {
            let at = PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_I8,
                        Anonymous: PROPVARIANT_0_0_0 { hVal: start_hns },
                        ..Default::default()
                    }),
                },
            };
            reader
                .SetCurrentPosition(&GUID::zeroed(), &at)
                .map_err(|x| e("seek", x))?;
        }
        let mut decoder = ObjectDecoder::new(codec, None)?;
        // A second more than asked: decoding starts at the next sync point.
        let end_hns = start_hns + (seconds as i64 + 1) * 10_000_000;
        let mut first_hns: Option<i64> = None;
        loop {
            let (mut flags, mut ts) = (0u32, 0i64);
            let mut sample: Option<IMFSample> = None;
            reader
                .ReadSample(
                    audio,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample),
                )
                .map_err(|x| e("read", x))?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
            let Some(sample) = sample else { continue };
            first_hns.get_or_insert(ts);
            let buffer = sample
                .ConvertToContiguousBuffer()
                .map_err(|x| e("sample", x))?;
            let (mut data, mut len) = (std::ptr::null_mut(), 0u32);
            buffer
                .Lock(&mut data, None, Some(&mut len))
                .map_err(|x| e("lock", x))?;
            let bytes = std::slice::from_raw_parts(data, len as usize).to_vec();
            let _ = buffer.Unlock();
            decoder.push(&bytes)?;
            if ts >= end_hns {
                break;
            }
        }
        let mut decoded = decoder.finish();
        if decoded.frames == 0 {
            return Err("nothing decoded".into());
        }
        // The source reader lands on a packet at or before `start`.
        let rate = decoded.rate as i64;
        let skip = (start_hns - first_hns.unwrap_or(start_hns)).max(0) * rate / 10_000_000;
        decoded.trim(skip as u64, seconds * decoded.rate as u64);
        Ok(decoded)
    }
}

/// The static object type a bed channel can be, if any.
fn static_type(label: RChannelLabel) -> Option<AudioObjectType> {
    use RChannelLabel::*;
    Some(match label {
        L => AudioObjectType_FrontLeft,
        R => AudioObjectType_FrontRight,
        C => AudioObjectType_FrontCenter,
        LFE => AudioObjectType_LowFrequency,
        Ls => AudioObjectType_SideLeft,
        Rs => AudioObjectType_SideRight,
        Lb => AudioObjectType_BackLeft,
        Rb => AudioObjectType_BackRight,
        Cb => AudioObjectType_BackCenter,
        Tfl => AudioObjectType_TopFrontLeft,
        Tfr => AudioObjectType_TopFrontRight,
        Tbl => AudioObjectType_TopBackLeft,
        Tbr => AudioObjectType_TopBackRight,
        _ => return None,
    })
}

/// Where a bed channel without a static type is placed (ADM Cartesian).
fn bed_position(label: RChannelLabel) -> [f64; 3] {
    use RChannelLabel::*;
    match label {
        L => [-1.0, 1.0, 0.0],
        R => [1.0, 1.0, 0.0],
        Ls | Lsd => [-1.0, 0.0, 0.0],
        Rs | Rsd => [1.0, 0.0, 0.0],
        Lb => [-1.0, -1.0, 0.0],
        Rb => [1.0, -1.0, 0.0],
        Cb => [0.0, -1.0, 0.0],
        Lsc => [-0.5, 1.0, 0.0],
        Rsc => [0.5, 1.0, 0.0],
        Lw => [-1.0, 0.5, 0.0],
        Rw => [1.0, 0.5, 0.0],
        Tfl | Lh => [-1.0, 1.0, 1.0],
        Tfr | Rh => [1.0, 1.0, 1.0],
        Tfc | Ch => [0.0, 1.0, 1.0],
        Tsl | Lhs => [-1.0, 0.0, 1.0],
        Tsr | Rhs => [1.0, 0.0, 1.0],
        Tbl => [-1.0, -1.0, 1.0],
        Tbr => [1.0, -1.0, 1.0],
        Tc => [0.0, 0.0, 1.0],
        _ => [0.0, 1.0, 0.0],
    }
}

enum Kind {
    Static,
    Placed(u32),
    Fixed([f32; 3]),
}

struct Output {
    source: Source,
    kind: Kind,
    object_type: AudioObjectType,
    object: Option<ISpatialAudioObject>,
}

/// Stream `d` through Windows Spatial Sound; returns what was set up.
pub fn play(d: &Decoded) -> Result<String, String> {
    let e = |what: &str, err: windows::core::Error| format!("{what}: {err}");
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|x| e("enumerator", x))?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|x| e("default endpoint", x))?;
        let client: ISpatialAudioClient = device.Activate(CLSCTX_ALL, None).map_err(|x| {
            e(
                "Windows Spatial Sound (turn on Windows Sonic for Headphones or Dolby Atmos for \
                 Headphones in the sound settings)",
                x,
            )
        })?;
        let native = client
            .GetNativeStaticObjectTypeMask()
            .map_err(|x| e("static object types", x))?;
        let max_dynamic = client
            .GetMaxDynamicObjectCount()
            .map_err(|x| e("dynamic object count", x))?;
        if max_dynamic == 0 {
            return Err(
                "Windows Spatial Sound offers no dynamic objects: spatial sound is off. Turn on \
                 Windows Sonic for Headphones or Dolby Atmos for Headphones."
                    .into(),
            );
        }
        let formats = client
            .GetSupportedAudioObjectFormatEnumerator()
            .map_err(|x| e("object formats", x))?;
        let format = formats.GetFormat(0).map_err(|x| e("object format", x))?;
        let f = format.read_unaligned();
        let (rate, channels, bits) = (f.nSamplesPerSec, f.nChannels, f.wBitsPerSample);
        if rate != d.rate || channels != 1 || bits != 32 {
            return Err(format!(
                "Spatial Sound wants {rate} Hz, {channels} channel(s), {bits} bits; the stream is {} Hz",
                d.rate
            ));
        }

        // Which source goes out as what.
        let mut outputs = Vec::new();
        let mut static_mask = 0i32;
        let mut dropped = Vec::new();
        for &source in d.audio.keys() {
            match source {
                Source::Object(id) => outputs.push(Output {
                    source,
                    kind: Kind::Placed(id),
                    object_type: AudioObjectType_Dynamic,
                    object: None,
                }),
                Source::Bed(value) => {
                    let label = label_of(value);
                    match static_type(label) {
                        Some(t) if native.0 & t.0 != 0 => {
                            static_mask |= t.0;
                            outputs.push(Output {
                                source,
                                kind: Kind::Static,
                                object_type: t,
                                object: None,
                            });
                        }
                        // A low-frequency channel is not placed anywhere.
                        _ if matches!(label, RChannelLabel::LFE | RChannelLabel::LFE2) => {
                            dropped.push(format!("{label:?}"))
                        }
                        _ => outputs.push(Output {
                            source,
                            kind: Kind::Fixed(to_windows(bed_position(label), RADIUS_M)),
                            object_type: AudioObjectType_Dynamic,
                            object: None,
                        }),
                    }
                }
            }
        }
        let dynamic = outputs
            .iter()
            .filter(|o| !matches!(o.kind, Kind::Static))
            .count() as u32;
        if dynamic > max_dynamic {
            return Err(format!(
                "the stream needs {dynamic} dynamic objects, Spatial Sound offers {max_dynamic}"
            ));
        }

        let event = CreateEventW(None, false, false, None).map_err(|x| e("event", x))?;
        let params = SpatialAudioObjectRenderStreamActivationParams {
            ObjectFormat: format,
            StaticObjectTypeMask: AudioObjectType(static_mask),
            MinDynamicObjectCount: dynamic,
            MaxDynamicObjectCount: dynamic,
            Category: AudioCategory_Movie,
            EventHandle: event,
            NotifyObject: ManuallyDrop::new(None),
        };
        let activation = PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB {
                            cbSize: std::mem::size_of::<
                                SpatialAudioObjectRenderStreamActivationParams,
                            >() as u32,
                            pBlobData: &params as *const _ as *mut u8,
                        },
                    },
                    ..Default::default()
                }),
            },
        };
        let stream: ISpatialAudioObjectRenderStream = client
            .ActivateSpatialAudioStream(&activation)
            .map_err(|x| e("spatial stream", x))?;
        stream.Start().map_err(|x| e("start", x))?;

        let mut at: u64 = 0;
        let mut result = Ok(());
        // One buffer past the end, so the last one is not cut off.
        while at < d.frames + 4800 {
            if WaitForSingleObject(event, 200) != WAIT_OBJECT_0 {
                result = Err("Spatial Sound stopped asking for audio".to_string());
                break;
            }
            let (mut available, mut count) = (0u32, 0u32);
            if let Err(x) = stream.BeginUpdatingAudioObjects(&mut available, &mut count) {
                result = Err(e("update", x));
                break;
            }
            for o in outputs.iter_mut() {
                if o.object.is_none() {
                    match stream.ActivateSpatialAudioObject(o.object_type) {
                        Ok(obj) => o.object = Some(obj),
                        Err(x) => {
                            result = Err(e("activate an object", x));
                            break;
                        }
                    }
                }
                let obj = o.object.as_ref().expect("activated");
                let (mut buf, mut len) = (std::ptr::null_mut(), 0u32);
                if obj.GetBuffer(&mut buf, &mut len).is_err() {
                    continue;
                }
                let out = std::slice::from_raw_parts_mut(buf as *mut f32, (len / 4) as usize);
                let samples = &d.audio[&o.source];
                for (i, v) in out.iter_mut().enumerate() {
                    *v = samples.get(at as usize + i).copied().unwrap_or(0.0);
                }
                match o.kind {
                    Kind::Static => {}
                    Kind::Placed(id) => {
                        let p = d.placement(id, at);
                        let [x, y, z] = to_windows(p.pos, RADIUS_M);
                        let _ = obj.SetPosition(x, y, z);
                        let _ = obj.SetVolume(p.gain);
                    }
                    Kind::Fixed([x, y, z]) => {
                        let _ = obj.SetPosition(x, y, z);
                    }
                }
            }
            let _ = stream.EndUpdatingAudioObjects();
            if result.is_err() {
                break;
            }
            at += count as u64;
        }
        let _ = stream.Stop();
        let _ = CloseHandle(event);
        result?;
        Ok(format!(
            "spatial: played {:.1} s of '{}' through Windows Spatial Sound: {} static object(s) \
             (mask 0x{:X} of native 0x{:X}), {} dynamic of at most {}{}",
            d.frames as f64 / d.rate as f64,
            d.label,
            outputs.len() as u32 - dynamic,
            static_mask,
            native.0,
            dynamic,
            max_dynamic,
            if dropped.is_empty() {
                String::new()
            } else {
                format!(", dropped {}", dropped.join(" "))
            }
        ))
    }
}
