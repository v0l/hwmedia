use crate::{Codec, HdrFormat, Implementation};

pub const DOLBY_VISION_MIME: &str = "video/dolby-vision";
pub const DOLBY_VISION_NAME: &str = "dolby-vision";

pub fn dolby_vision() -> Codec {
    Codec::Other(DOLBY_VISION_NAME.into())
}

pub fn mime(codec: &Codec) -> Option<&'static str> {
    Some(match codec {
        Codec::H264 => "video/avc",
        Codec::Hevc => "video/hevc",
        Codec::Vp8 => "video/x-vnd.on2.vp8",
        Codec::Vp9 => "video/x-vnd.on2.vp9",
        Codec::Av1 => "video/av01",
        Codec::Aac => "audio/mp4a-latm",
        Codec::Opus => "audio/opus",
        Codec::Flac => "audio/flac",
        Codec::Mp3 => "audio/mpeg",
        Codec::Other(name) if name == DOLBY_VISION_NAME => DOLBY_VISION_MIME,
        _ => return None,
    })
}

pub fn codec_for_mime(mime: &str) -> Option<Codec> {
    Some(match mime {
        "video/avc" => Codec::H264,
        "video/hevc" => Codec::Hevc,
        "video/av01" => Codec::Av1,
        "video/x-vnd.on2.vp8" => Codec::Vp8,
        "video/x-vnd.on2.vp9" => Codec::Vp9,
        DOLBY_VISION_MIME => dolby_vision(),
        "audio/mp4a-latm" => Codec::Aac,
        "audio/opus" => Codec::Opus,
        "audio/flac" => Codec::Flac,
        "audio/mpeg" => Codec::Mp3,
        _ => return None,
    })
}

pub fn is_software_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("omx.google.")
        || lower.starts_with("c2.android.")
        || lower.starts_with("c2.google.")
        || lower.contains("goldfish")
        || lower.contains(".sw.")
        || lower.ends_with(".sw")
}

pub fn implementation_of(name: &str) -> Implementation {
    if is_software_name(name) {
        Implementation::NotHardware
    } else {
        Implementation::Hardware
    }
}

pub const PROFILE_PROBES: [(&str, &[u32]); 4] = [
    ("video/hevc", &[0x2, 0x1000, 0x2000]),
    ("video/av01", &[0x2, 0x1000, 0x2000]),
    ("video/avc", &[0x10, 0x1000, 0x2000]),
    ("video/x-vnd.on2.vp9", &[0x4, 0x1000, 0x4000]),
];

pub fn probe_profiles(mime: &str) -> &'static [u32] {
    PROFILE_PROBES
        .iter()
        .find(|(m, _)| *m == mime)
        .map_or(&[], |(_, ids)| ids)
}

pub fn hdr_of_profile(mime: &str, name: &str, id: u32) -> Option<HdrFormat> {
    if mime == DOLBY_VISION_MIME {
        return Some(HdrFormat::DolbyVision);
    }
    if name.contains("HDR10Plus") {
        return Some(HdrFormat::Hdr10Plus);
    }
    if name.contains("HDR") {
        return Some(HdrFormat::Hdr10);
    }
    match (mime, id) {
        ("video/hevc" | "video/av01" | "video/avc", 0x1000) => Some(HdrFormat::Hdr10),
        ("video/hevc" | "video/av01" | "video/avc", 0x2000) => Some(HdrFormat::Hdr10Plus),
        ("video/x-vnd.on2.vp9", 0x1000 | 0x2000) => Some(HdrFormat::Hdr10),
        ("video/x-vnd.on2.vp9", 0x4000 | 0x8000) => Some(HdrFormat::Hdr10Plus),
        _ => None,
    }
}

pub fn is_ten_bit_profile(mime: &str, name: &str, id: u32) -> bool {
    if mime == DOLBY_VISION_MIME
        || name.contains("10")
        || name.contains("HDR")
        || name.contains("Profile2")
        || name.contains("Profile3")
    {
        return true;
    }
    match mime {
        "video/hevc" | "video/av01" => matches!(id, 0x2 | 0x1000 | 0x2000),
        "video/avc" => matches!(id, 0x10 | 0x20 | 0x1000 | 0x2000),
        "video/x-vnd.on2.vp9" => matches!(id, 0x4 | 0x8 | 0x1000 | 0x2000 | 0x4000 | 0x8000),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_codecs_are_software() {
        assert!(is_software_name("c2.android.avc.decoder"));
        assert!(is_software_name("OMX.google.aac.decoder"));
        assert!(is_software_name("c2.goldfish.h264.decoder"));
        assert!(!is_software_name("c2.qti.avc.decoder"));
        assert!(!is_software_name("OMX.qcom.video.decoder.avc"));
    }

    #[test]
    fn dolby_vision_has_a_mime_both_ways() {
        assert_eq!(mime(&dolby_vision()), Some(DOLBY_VISION_MIME));
        assert_eq!(codec_for_mime(DOLBY_VISION_MIME), Some(dolby_vision()));
    }

    #[test]
    fn profile_ids_classify_hdr_and_depth() {
        assert_eq!(
            hdr_of_profile("video/hevc", "", 0x1000),
            Some(HdrFormat::Hdr10)
        );
        assert_eq!(
            hdr_of_profile("video/hevc", "", 0x2000),
            Some(HdrFormat::Hdr10Plus)
        );
        assert_eq!(hdr_of_profile("video/hevc", "", 1), None);
        assert!(is_ten_bit_profile("video/hevc", "", 2));
        assert!(!is_ten_bit_profile("video/hevc", "", 1));
        assert!(is_ten_bit_profile("video/x-vnd.on2.vp9", "", 4));
        assert!(!is_ten_bit_profile("video/x-vnd.on2.vp9", "", 1));
    }
}
