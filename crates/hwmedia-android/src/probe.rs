use std::ffi::{c_void, CStr};
use std::ptr;

use hwmedia_core::{
    Capabilities, ChromaFormat, Codec as MediaCodec, CodecCaps, Direction, Implementation, Media,
    RateControl,
};

use crate::ffi::{api, Codec, Format};
use crate::formats::{implementation_of, mime, COLOR_SEMI_PLANAR};

pub const SIZE_LADDER: [(u32, u32); 9] = [
    (7680, 4320),
    (3840, 2160),
    (2560, 1440),
    (1920, 1080),
    (1280, 720),
    (854, 480),
    (640, 360),
    (320, 240),
    (176, 144),
];

pub const VIDEO_CODECS: [MediaCodec; 5] = [
    MediaCodec::H264,
    MediaCodec::Hevc,
    MediaCodec::Vp8,
    MediaCodec::Vp9,
    MediaCodec::Av1,
];

pub const AUDIO_RATES: [u32; 8] = [8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000];

#[derive(Clone, Debug)]
pub struct Candidate {
    pub name: String,
    pub implementation: Implementation,
    pub max_instances: u32,
    pub size: Option<(u32, u32, u32)>,
}

fn store_candidates(mime: &str, direction: Direction) -> Option<Vec<Candidate>> {
    let a = api();
    let next = match direction {
        Direction::Decode => a.store_next_decoder?,
        Direction::Encode => a.store_next_encoder?,
    };
    let name_of = a.info_name?;
    let type_of = a.info_type?;
    let mut format = Format::new().ok()?;
    format.set_str("mime", mime);
    let mut found = Vec::new();
    let mut info: *const c_void = ptr::null();
    for _ in 0..64 {
        let code = unsafe { next(format.as_ptr(), &mut info) };
        if code != 0 || info.is_null() {
            break;
        }
        let raw = unsafe { name_of(info) };
        if raw.is_null() {
            continue;
        }
        let name = unsafe { CStr::from_ptr(raw) }
            .to_string_lossy()
            .into_owned();
        let implementation = match unsafe { type_of(info) } {
            2 => Implementation::Hardware,
            _ => Implementation::NotHardware,
        };
        let max_instances = a
            .info_max_instances
            .map_or(0, |f| unsafe { f(info) }.max(0) as u32);
        let size = video_ranges(info);
        found.push(Candidate {
            name,
            implementation,
            max_instances,
            size,
        });
    }
    Some(found)
}

fn video_ranges(info: *const c_void) -> Option<(u32, u32, u32)> {
    let a = api();
    let caps_of = a.info_video_caps?;
    let mut caps: *const c_void = ptr::null();
    if unsafe { caps_of(info, &mut caps) } != 0 || caps.is_null() {
        return None;
    }
    let mut w = [0i32; 2];
    let mut h = [0i32; 2];
    let mut r = [0i32; 2];
    unsafe {
        (a.caps_widths?)(caps, &mut w);
        (a.caps_heights?)(caps, &mut h);
        (a.caps_rates?)(caps, &mut r);
    }
    Some((w[1].max(0) as u32, h[1].max(0) as u32, r[1].max(0) as u32))
}

fn default_candidate(mime: &str, direction: Direction) -> Option<Candidate> {
    let codec = match direction {
        Direction::Decode => Codec::decoder(mime),
        Direction::Encode => Codec::encoder(mime),
    }
    .ok()?;
    let name = codec.name()?;
    Some(Candidate {
        implementation: implementation_of(&name),
        name,
        max_instances: 0,
        size: None,
    })
}

pub fn candidates(mime: &str, direction: Direction) -> Vec<Candidate> {
    match store_candidates(mime, direction) {
        Some(found) if !found.is_empty() => found,
        _ => default_candidate(mime, direction).into_iter().collect(),
    }
}

pub fn video_format(mime: &str, width: u32, height: u32, encode: bool) -> Option<Format> {
    let mut f = Format::new().ok()?;
    f.set_str("mime", mime);
    f.set_i32("width", width as i32);
    f.set_i32("height", height as i32);
    if encode {
        f.set_i32("color-format", COLOR_SEMI_PLANAR);
        f.set_i32("bitrate", 2_000_000);
        f.set_i32("frame-rate", 30);
        f.set_i32("i-frame-interval", 1);
        f.set_i32("bitrate-mode", 2);
    }
    Some(f)
}

fn configures(name: &str, mime: &str, width: u32, height: u32, encode: bool) -> bool {
    let Some(format) = video_format(mime, width, height, encode) else {
        return false;
    };
    let Ok(mut codec) = Codec::named(name) else {
        return false;
    };
    codec.configure(&format, ptr::null_mut(), encode).is_ok()
}

fn largest_size(candidate: &Candidate, mime: &str, encode: bool) -> Option<(u32, u32)> {
    if let Some((w, h, _)) = candidate.size.filter(|(w, h, _)| *w > 0 && *h > 0) {
        for (lw, lh) in SIZE_LADDER {
            if lw <= w && lh <= h && configures(&candidate.name, mime, lw, lh, encode) {
                return Some((lw, lh));
            }
        }
    }
    SIZE_LADDER
        .iter()
        .find(|(w, h)| configures(&candidate.name, mime, *w, *h, encode))
        .copied()
}

fn video_entry(
    codec: &MediaCodec,
    mime: &str,
    direction: Direction,
    candidate: &Candidate,
) -> Option<CodecCaps> {
    let encode = direction == Direction::Encode;
    let (width, height) = largest_size(candidate, mime, encode)?;
    let mut entry = CodecCaps::new(
        Media::Video,
        direction,
        codec.clone(),
        candidate.implementation,
    );
    entry.max_width = width;
    entry.max_height = height;
    entry.max_frame_rate = candidate.size.map_or(0, |(_, _, r)| r);
    entry.max_instances = candidate.max_instances;
    entry.bit_depths = vec![8];
    entry.chroma_formats = vec![ChromaFormat::Yuv420];
    if encode {
        entry.rate_control = vec![RateControl::Cbr, RateControl::Vbr];
        entry.max_temporal_layers = 1;
    }
    Some(entry)
}

fn audio_entry(
    codec: &MediaCodec,
    mime: &str,
    direction: Direction,
    candidate: &Candidate,
) -> Option<CodecCaps> {
    let encode = direction == Direction::Encode;
    let mut rates = Vec::new();
    for rate in AUDIO_RATES {
        let mut f = Format::new().ok()?;
        f.set_str("mime", mime);
        f.set_i32("sample-rate", rate as i32);
        f.set_i32("channel-count", 2);
        if encode {
            f.set_i32("bitrate", 128_000);
            if *codec == MediaCodec::Aac {
                f.set_i32("aac-profile", 2);
            }
        }
        let Ok(mut trial) = Codec::named(&candidate.name) else {
            continue;
        };
        let accepted = if encode {
            trial.configure(&f, ptr::null_mut(), true).is_ok()
        } else {
            decoder_trial(&mut trial, codec, rate)
        };
        if accepted {
            rates.push(rate);
        }
    }
    if rates.is_empty() {
        return None;
    }
    let mut entry = CodecCaps::new(
        Media::Audio,
        direction,
        codec.clone(),
        candidate.implementation,
    );
    entry.sample_rates = rates;
    entry.max_channels = 2;
    entry.max_instances = candidate.max_instances;
    Some(entry)
}

fn decoder_trial(trial: &mut Codec, codec: &MediaCodec, rate: u32) -> bool {
    let Ok(mut f) = Format::new() else {
        return false;
    };
    let mime = mime(codec).unwrap_or("");
    f.set_str("mime", mime);
    f.set_i32("sample-rate", rate as i32);
    f.set_i32("channel-count", 2);
    match codec {
        MediaCodec::Aac => f.set_buffer("csd-0", &crate::formats::aac_asc(rate, 2)),
        MediaCodec::Opus => {
            f.set_buffer("csd-0", &crate::formats::opus_head(rate, 2));
            f.set_buffer("csd-1", &80_000_000u64.to_le_bytes());
            f.set_buffer("csd-2", &80_000_000u64.to_le_bytes());
        }
        _ => {}
    }
    trial.configure(&f, ptr::null_mut(), false).is_ok()
}

pub fn probe() -> Capabilities {
    let mut caps = Capabilities::empty("android");
    for direction in [Direction::Decode, Direction::Encode] {
        for codec in VIDEO_CODECS {
            let Some(mime) = mime(&codec) else { continue };
            for candidate in candidates(mime, direction) {
                if let Some(entry) = video_entry(&codec, mime, direction, &candidate) {
                    caps.entries.push(entry);
                }
            }
        }
        for codec in [MediaCodec::Aac, MediaCodec::Opus] {
            let Some(mime) = mime(&codec) else { continue };
            for candidate in candidates(mime, direction) {
                if let Some(entry) = audio_entry(&codec, mime, direction, &candidate) {
                    caps.entries.push(entry);
                }
            }
        }
    }
    crate::images::capabilities(&mut caps);
    caps
}
