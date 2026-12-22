#![cfg(all(target_os = "linux", feature = "webos"))]

use std::path::Path;

const NAMED_FACTS: [(&str, &str); 31] = [
    (
        "SDL_LIBRARY_NAMES",
        "library file names searched, not a capability",
    ),
    (
        "LS2_LIBRARY_NAMES",
        "library file names searched, not a capability",
    ),
    (
        "LIBRARY_NAMES",
        "library file names searched, not a capability",
    ),
    ("CONFIG_NAMES", "the webOS config keys that are read"),
    (
        "CHROMATICITY_UNIT",
        "SMPTE ST 2086 SEI units, a format fact",
    ),
    ("LUMINANCE_UNIT", "SMPTE ST 2086 SEI units, a format fact"),
    ("NS_PER_US", "unit conversion"),
    (
        "ATMOS_EXTRA_CHANNELS",
        "the Starfish ac3PlusInfo rule for Atmos in DD+, as Kodi sends it",
    ),
    (
        "V1_SAMPLE_RATES",
        "NDL v1 ABI: the rates the AAC entry point takes, it has no query",
    ),
    (
        "V2_OPUS_RATES",
        "NDL v2 ABI: the Opus entry point rates, it has no query",
    ),
    (
        "NDL_OPUS_CHANNELS",
        "NDL v2 ABI: Opus entry point channel ceiling, capped by the TV codec list",
    ),
    (
        "NDL_V1_MAX_WIDTH",
        "NDL v1 ABI: H.264 only, 1080p, no query",
    ),
    (
        "NDL_V1_MAX_HEIGHT",
        "NDL v1 ABI: H.264 only, 1080p, no query",
    ),
    ("NDL_V1_AAC_CHANNELS", "NDL v1 ABI: stereo AAC only"),
    (
        "QUEUE_CAPACITY",
        "queue between the caller and the feed thread, not a device value",
    ),
    ("FEEDS_PER_POLL", "work per poll call, not a device value"),
    (
        "RENDER_QUEUE_LIMIT",
        "frames ahead of the platform clock, not a device value",
    ),
    (
        "STARFISH_VIDEO_CODECS",
        "the video type words the Starfish load names; limits come from the TV codec list",
    ),
    (
        "DOLBY_VISION_CODECS",
        "Dolby Vision is carried in HEVC only on this pipeline",
    ),
    ("HDR10_CODECS", "codecs that carry HDR10 metadata"),
    ("EVENT_LOAD_COMPLETED", "Starfish event number"),
    ("EVENT_FRAME_READY", "Starfish event number"),
    ("EVENT_INT_ERROR", "Starfish event number"),
    ("EVENT_STR_ERROR", "Starfish event number"),
    (
        "OBJECT_WORDS",
        "size of the C++ player object the library constructs in place",
    ),
    (
        "SOURCE_BUFFER_AUDIO_MAX",
        "Starfish source buffer for audio, a pipeline setting",
    ),
    (
        "SOURCE_BUFFER_FRAMES",
        "video source buffer depth in raw frames, a pipeline setting",
    ),
    (
        "RAW_420_BYTES_PER_PIXEL_X2",
        "4:2:0 sampling, a format fact",
    ),
    (
        "PCM_BYTES_PER_SAMPLE",
        "S16LE, the only PCM format the load names",
    ),
    (
        "DOLBY_SAMPLE_RATES",
        "ATSC A/52 and E-AC-3 sample rates, a format fact",
    ),
    (
        "DTS_SAMPLE_RATES",
        "DTS core rates the pipeline takes, a format fact",
    ),
];

const SHAPE_ONLY: [&str; 1] = ["ALL"];

fn numeric_consts(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim_start)
        .filter_map(|l| l.strip_prefix("pub ").or(Some(l)))
        .filter_map(|l| l.strip_prefix("const "))
        .filter_map(|l| l.split_once(':'))
        .filter(|(_, ty)| {
            let ty = ty.trim_start();
            !ty.starts_with('&') && !ty.starts_with("c_") && !ty.starts_with("Duration")
        })
        .map(|(name, _)| name.trim().to_string())
        .collect()
}

#[test]
fn every_webos_capability_literal_is_a_named_protocol_or_abi_fact() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/webos");
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let body = text.split("#[cfg(test)]").next().unwrap_or_default();
        for name in numeric_consts(body) {
            found.push((
                path.file_name().unwrap().to_string_lossy().to_string(),
                name,
            ));
        }
    }
    let unnamed: Vec<_> = found
        .iter()
        .filter(|(_, n)| {
            !NAMED_FACTS.iter().any(|(f, _)| f == n) && !SHAPE_ONLY.contains(&n.as_str())
        })
        .collect();
    assert!(
        unnamed.is_empty(),
        "capability literals without a named reason (read them from the TV or add a reason): {unnamed:?}"
    );
    for (name, _) in NAMED_FACTS {
        assert!(
            found.iter().any(|(_, n)| n == name),
            "{name} is gone, drop it from the allowlist"
        );
    }
}
