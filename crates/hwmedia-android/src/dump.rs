use hwmedia_core::{
    Capabilities, ChromaFormat, Codec, CodecCaps, Direction, HdrFormat, Implementation, Media,
    ProfileCaps,
};

pub const DOLBY_VISION_MIME: &str = "video/dolby-vision";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodecInfo {
    pub mime: String,
    pub name: String,
    pub encoder: bool,
    pub hardware: bool,
    pub tunneled: bool,
    pub secure: bool,
    pub max_width: u32,
    pub max_height: u32,
    pub max_frame_rate: u32,
    pub max_instances: u32,
    pub profiles: Vec<(String, u32, u32)>,
}

pub fn codec_for_mime(mime: &str) -> Option<Codec> {
    Some(match mime {
        "video/avc" => Codec::H264,
        "video/hevc" => Codec::Hevc,
        "video/av01" => Codec::Av1,
        "video/x-vnd.on2.vp8" => Codec::Vp8,
        "video/x-vnd.on2.vp9" => Codec::Vp9,
        DOLBY_VISION_MIME => Codec::Other("dolby-vision".into()),
        "audio/mp4a-latm" => Codec::Aac,
        "audio/opus" => Codec::Opus,
        "audio/flac" => Codec::Flac,
        "audio/mpeg" => Codec::Mp3,
        _ => return None,
    })
}

fn hdr_of_profile(mime: &str, profile: &str) -> Option<HdrFormat> {
    if mime == DOLBY_VISION_MIME {
        return Some(HdrFormat::DolbyVision);
    }
    if profile.contains("HDR10Plus") {
        Some(HdrFormat::Hdr10Plus)
    } else if profile.contains("HDR") {
        Some(HdrFormat::Hdr10)
    } else {
        None
    }
}

fn is_ten_bit(mime: &str, profile: &str) -> bool {
    mime == DOLBY_VISION_MIME
        || profile.contains("10")
        || profile.contains("HDR")
        || profile.contains("Profile2")
        || profile.contains("Profile3")
}

fn parse_hex(text: &str) -> Option<u32> {
    let start = text.find("(0x")? + 3;
    let end = text[start..].find(')')? + start;
    u32::from_str_radix(&text[start..end], 16).ok()
}

fn parse_range_max(value: &str) -> Option<(u32, u32)> {
    let upper = value.rsplit('-').next()?;
    match upper.split_once('x') {
        Some((w, h)) => Some((w.trim().parse().ok()?, h.trim().parse().ok()?)),
        None => Some((upper.trim().parse().ok()?, 0)),
    }
}

fn parse_details(info: &mut CodecInfo, details: &str) {
    for pair in details.split(',') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "feature-tunneled-playback" => info.tunneled = value == "1",
            "feature-secure-playback" => info.secure = value == "1",
            "size-range" => {
                if let Some((w, h)) = parse_range_max(value) {
                    info.max_width = w;
                    info.max_height = h;
                }
            }
            "frame-rate-range" => {
                if let Some((fps, _)) = parse_range_max(value) {
                    info.max_frame_rate = fps;
                }
            }
            "max-concurrent-instances" => {
                info.max_instances = value.parse().unwrap_or(0);
            }
            _ => {}
        }
    }
}

fn quoted(line: &str) -> Option<&str> {
    let start = line.find(['"', '\''])? + 1;
    let end = line[start..].find(['"', '\''])? + start;
    Some(&line[start..end])
}

pub fn parse_media_codec_dump(dump: &str) -> Vec<CodecInfo> {
    #[derive(PartialEq)]
    enum Section {
        None,
        Profiles,
    }
    let mut out: Vec<CodecInfo> = Vec::new();
    let mut mime = String::new();
    let mut encoder = false;
    let mut section = Section::None;
    for raw in dump.lines() {
        let line = raw.trim();
        if line.starts_with("Decoder infos by media types") {
            encoder = false;
            continue;
        }
        if line.starts_with("Encoder infos by media types") {
            encoder = true;
            continue;
        }
        if line.starts_with("Media type") {
            mime = quoted(line).unwrap_or_default().to_string();
            section = Section::None;
            continue;
        }
        if line.starts_with("Decoder ") || line.starts_with("Encoder ") {
            let name = quoted(line).unwrap_or_default().to_string();
            let secure = name.ends_with(".secure");
            out.push(CodecInfo {
                mime: mime.clone(),
                name,
                encoder: line.starts_with("Encoder ") || encoder,
                secure,
                ..CodecInfo::default()
            });
            section = Section::None;
            continue;
        }
        let Some(current) = out.last_mut() else {
            continue;
        };
        if let Some(rest) = line.strip_prefix("attributes:") {
            current.hardware = rest.contains("hw-accelerated: yes")
                || rest.contains("hardware-accelerated: yes")
                || (rest.contains("software-only: no") && !rest.contains("hw-accelerated: no"));
            section = Section::None;
        } else if line.starts_with("profile/levels:") {
            section = Section::Profiles;
        } else if let Some(rest) = line.strip_prefix("details:") {
            parse_details(current, rest);
            section = Section::None;
        } else if line.starts_with("colors:") || line.starts_with("owner:") || line.starts_with("rank:") || line.starts_with("aliases:") {
            section = Section::None;
        } else if section == Section::Profiles && line.contains('/') && line.contains("(0x") {
            let (profile, level) = line.split_once('/').unwrap_or((line, ""));
            let name = profile.split_whitespace().next().unwrap_or_default().to_string();
            let profile_id = parse_hex(profile).unwrap_or(0);
            let level_id = parse_hex(level).unwrap_or(0);
            current.profiles.push((name, profile_id, level_id));
        }
    }
    out
}

pub fn capabilities_from_infos(infos: &[CodecInfo]) -> Capabilities {
    let mut caps = Capabilities::empty("android");
    for info in infos {
        let Some(codec) = codec_for_mime(&info.mime) else {
            continue;
        };
        let media = if info.mime.starts_with("video/") {
            Media::Video
        } else {
            Media::Audio
        };
        let direction = if info.encoder {
            Direction::Encode
        } else {
            Direction::Decode
        };
        let implementation = if info.hardware {
            Implementation::Hardware
        } else {
            Implementation::NotHardware
        };
        let existing = caps.entries.iter().position(|e| {
            e.media == media
                && e.direction == direction
                && e.codec == codec
                && e.implementation == implementation
        });
        let index = existing.unwrap_or_else(|| {
            let mut entry = CodecCaps::new(media, direction, codec.clone(), implementation);
            if media == Media::Video {
                entry.chroma_formats.push(ChromaFormat::Yuv420);
            }
            caps.entries.push(entry);
            caps.entries.len() - 1
        });
        let entry = &mut caps.entries[index];
        entry.max_width = entry.max_width.max(info.max_width);
        entry.max_height = entry.max_height.max(info.max_height);
        entry.max_frame_rate = entry.max_frame_rate.max(info.max_frame_rate);
        entry.max_instances = entry.max_instances.max(info.max_instances);
        entry.tunneled |= info.tunneled;
        entry.secure |= info.secure;
        for (name, profile, level) in &info.profiles {
            match entry.profiles.iter_mut().find(|p| p.profile == *profile) {
                Some(p) => p.max_level = p.max_level.max(*level),
                None => entry.profiles.push(ProfileCaps {
                    profile: *profile,
                    max_level: *level,
                }),
            }
            if media == Media::Video {
                let depth = if is_ten_bit(&info.mime, name) { 10 } else { 8 };
                if !entry.bit_depths.contains(&depth) {
                    entry.bit_depths.push(depth);
                }
            }
            if let Some(hdr) = hdr_of_profile(&info.mime, name) {
                if !entry.hdr.contains(&hdr) {
                    entry.hdr.push(hdr);
                }
            }
        }
        entry.bit_depths.sort_unstable();
    }
    caps
}

pub fn capabilities_from_dump(dump: &str) -> Capabilities {
    capabilities_from_infos(&parse_media_codec_dump(dump))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE: &str = include_str!("../tests/fixtures/phone_media_codec.txt");
    const TV: &str = include_str!("../tests/fixtures/tv_media_codec.txt");

    fn entry<'a>(caps: &'a Capabilities, codec: Codec, imp: Implementation) -> &'a CodecCaps {
        caps.find(Media::Video, Direction::Decode, &codec)
            .into_iter()
            .find(|e| e.implementation == imp)
            .expect("entry")
    }

    #[test]
    fn tv_reads_tunneled_and_secure_flags() {
        let caps = capabilities_from_dump(TV);
        let hevc = entry(&caps, Codec::Hevc, Implementation::Hardware);
        assert!(hevc.tunneled);
        assert!(hevc.secure);
        let avc = entry(&caps, Codec::H264, Implementation::Hardware);
        assert!(avc.tunneled);
        assert!(!avc.secure);
    }

    #[test]
    fn tv_reads_hdr_and_bit_depth() {
        let caps = capabilities_from_dump(TV);
        let hevc = entry(&caps, Codec::Hevc, Implementation::Hardware);
        assert_eq!(hevc.hdr, vec![HdrFormat::Hdr10, HdrFormat::Hdr10Plus]);
        assert_eq!(hevc.bit_depths, vec![8, 10]);
        let av1 = entry(&caps, Codec::Av1, Implementation::Hardware);
        assert!(av1.hdr.contains(&HdrFormat::Hdr10));
        let dv = entry(&caps, Codec::Other("dolby-vision".into()), Implementation::Hardware);
        assert_eq!(dv.hdr, vec![HdrFormat::DolbyVision]);
    }

    #[test]
    fn tv_reads_size_and_frame_rate_limits() {
        let caps = capabilities_from_dump(TV);
        let hevc = entry(&caps, Codec::Hevc, Implementation::Hardware);
        assert_eq!((hevc.max_width, hevc.max_height), (7680, 4320));
        assert_eq!(hevc.max_frame_rate, 60);
        let avc = entry(&caps, Codec::H264, Implementation::Hardware);
        assert_eq!((avc.max_width, avc.max_height), (4096, 2304));
        assert_eq!(hevc.max_instances, 4);
    }

    #[test]
    fn software_decoder_is_not_hardware() {
        let caps = capabilities_from_dump(TV);
        let soft = entry(&caps, Codec::H264, Implementation::NotHardware);
        assert!(!soft.tunneled);
        assert!(!soft.secure);
    }

    #[test]
    fn phone_has_no_tv_features() {
        let caps = capabilities_from_dump(PHONE);
        let hevc = entry(&caps, Codec::Hevc, Implementation::Hardware);
        assert!(!hevc.tunneled);
        assert!(!hevc.secure);
        assert!(hevc.hdr.is_empty());
        assert_eq!(hevc.bit_depths, vec![8]);
        assert!(caps
            .find(Media::Video, Direction::Decode, &Codec::Av1)
            .is_empty());
    }

    #[test]
    fn encoders_are_kept_apart() {
        let caps = capabilities_from_dump(PHONE);
        assert!(!caps
            .find(Media::Video, Direction::Encode, &Codec::H264)
            .is_empty());
    }

    #[test]
    fn empty_dump_gives_no_entries() {
        assert!(capabilities_from_dump("").entries.is_empty());
    }
}
