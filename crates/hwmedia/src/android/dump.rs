use crate::{Capabilities, ChromaFormat, CodecCaps, Direction, Implementation, Media, ProfileCaps};

use crate::android::names::{codec_for_mime, hdr_of_profile, is_software_name, is_ten_bit_profile};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodecInfo {
    pub mime: String,
    pub name: String,
    pub encoder: bool,
    pub hardware: bool,
    pub tunneled: bool,
    pub secure: bool,
    pub min_width: u32,
    pub min_height: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub max_frame_rate: u32,
    pub max_instances: u32,
    pub profiles: Vec<(String, u32, u32)>,
}

fn parse_hex(text: &str) -> Option<u32> {
    let start = text.find("(0x")? + 3;
    let end = text[start..].find(')')? + start;
    u32::from_str_radix(&text[start..end], 16).ok()
}

fn leading_number(text: &str) -> Option<u32> {
    let digits: String = text
        .trim()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

fn parse_profile_line(line: &str) -> Option<(String, u32, u32)> {
    let entry = line
        .trim()
        .trim_start_matches('[')
        .trim()
        .trim_end_matches([',', ']']);
    if entry.is_empty() {
        return None;
    }
    if entry.contains("(0x") {
        let (profile, level) = entry.split_once('/')?;
        let name = profile.split_whitespace().next()?.to_string();
        return Some((name, parse_hex(profile)?, parse_hex(level)?));
    }
    let (profile, rest) = entry.split_once('/')?;
    let id = leading_number(profile)?;
    let level = leading_number(rest).unwrap_or(0);
    let name = rest
        .split_once('(')
        .and_then(|(_, inner)| inner.split('/').next())
        .unwrap_or("")
        .trim()
        .to_string();
    Some((name, id, level))
}

fn parse_range_min(value: &str) -> Option<(u32, u32)> {
    parse_size(value.split_once('-')?.0)
}

fn parse_range_max(value: &str) -> Option<(u32, u32)> {
    parse_size(value.rsplit('-').next()?)
}

fn parse_size(upper: &str) -> Option<(u32, u32)> {
    match upper.split_once('x') {
        Some((w, h)) => Some((w.trim().parse().ok()?, h.trim().parse().ok()?)),
        None => Some((upper.trim().parse().ok()?, 0)),
    }
}

fn apply_detail(info: &mut CodecInfo, key: &str, value: &str) {
    let value = value.trim().trim_matches('"');
    match key.trim() {
        "feature-tunneled-playback" => info.tunneled = value == "1",
        "feature-secure-playback" => info.secure |= value == "1",
        "size-range" => {
            if let Some((w, h)) = parse_range_min(value) {
                info.min_width = w;
                info.min_height = h;
            }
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
        "max-concurrent-instances" => info.max_instances = value.parse().unwrap_or(0),
        _ => {}
    }
}

fn parse_inline_details(info: &mut CodecInfo, details: &str) {
    for pair in details.split(',') {
        if let Some((key, value)) = pair.split_once('=') {
            apply_detail(info, key, value);
        }
    }
}

fn parse_message_detail(info: &mut CodecInfo, line: &str) {
    let Some((left, value)) = line.split_once('=') else {
        return;
    };
    let key = left.split_whitespace().last().unwrap_or("");
    apply_detail(info, key, value);
}

fn quoted(line: &str) -> Option<&str> {
    let start = line.find(['"', '\''])? + 1;
    let end = line[start..].find(['"', '\''])? + start;
    Some(&line[start..end])
}

fn hardware_of(attributes: &str) -> bool {
    let yes = |key: &str| {
        attributes.contains(&format!("{key}: yes")) || attributes.contains(&format!("{key}: 1"))
    };
    let no = |key: &str| {
        attributes.contains(&format!("{key}: no")) || attributes.contains(&format!("{key}: 0"))
    };
    yes("hw-accelerated")
        || yes("hardware-accelerated")
        || (no("software-only") && !no("hw-accelerated"))
}

#[derive(PartialEq)]
enum Section {
    None,
    Attributes,
    Profiles,
    Details,
}

pub fn parse_media_codec_dump(dump: &str) -> Vec<CodecInfo> {
    let mut out: Vec<CodecInfo> = Vec::new();
    let mut mime = String::new();
    let mut encoder = false;
    let mut section = Section::None;
    let mut attributes = String::new();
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
        if line.starts_with("Decoder \"") || line.starts_with("Encoder \"") {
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
        if section == Section::Attributes {
            attributes.push(' ');
            attributes.push_str(line);
            if line.contains(']') {
                current.hardware = hardware_of(&attributes);
                section = Section::None;
            }
            continue;
        }
        if section == Section::Profiles {
            if let Some(entry) = parse_profile_line(line) {
                current.profiles.push(entry);
            }
            if line.contains(']') || line.starts_with("colors:") {
                section = Section::None;
            }
            continue;
        }
        if section == Section::Details {
            if line == "}" {
                section = Section::None;
            } else {
                parse_message_detail(current, line);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("attributes:") {
            attributes = rest.to_string();
            if rest.contains(']') {
                current.hardware = hardware_of(&attributes);
            } else {
                section = Section::Attributes;
            }
        } else if let Some(rest) = line.strip_prefix("profile/levels:") {
            if let Some(entry) = parse_profile_line(rest) {
                current.profiles.push(entry);
            }
            if !rest.contains(']') {
                section = Section::Profiles;
            }
        } else if let Some(rest) = line.strip_prefix("details:") {
            if rest.contains("AMessage") {
                section = Section::Details;
            } else {
                parse_inline_details(current, rest);
            }
        }
    }
    out
}

pub fn annotate(entry: &mut CodecCaps, info: &CodecInfo) {
    entry.tunneled |= info.tunneled;
    entry.secure |= info.secure;
    for (name, profile, _) in &info.profiles {
        if entry.media == Media::Video && is_ten_bit_profile(&info.mime, name, *profile) {
            entry.bit_depths.push(10);
        }
        if let Some(hdr) = hdr_of_profile(&info.mime, name, *profile) {
            if !entry.hdr.contains(&hdr) {
                entry.hdr.push(hdr);
            }
        }
    }
    entry.bit_depths.sort_unstable();
    entry.bit_depths.dedup();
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
        let implementation = if info.hardware && !is_software_name(&info.name) {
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
        entry.include_minimum(existing.is_none(), (info.min_width, info.min_height));
        entry.max_width = entry.max_width.max(info.max_width);
        entry.max_height = entry.max_height.max(info.max_height);
        entry.max_frame_rate = entry.max_frame_rate.max(info.max_frame_rate);
        entry.max_instances = entry.max_instances.max(info.max_instances);
        if media == Media::Video && !entry.bit_depths.contains(&8) {
            entry.bit_depths.push(8);
        }
        for (_, profile, level) in &info.profiles {
            match entry.profiles.iter_mut().find(|p| p.profile == *profile) {
                Some(p) => p.max_level = p.max_level.max(*level),
                None => entry.profiles.push(ProfileCaps {
                    profile: *profile,
                    max_level: *level,
                }),
            }
        }
        annotate(entry, info);
    }
    caps
}

pub fn capabilities_from_dump(dump: &str) -> Capabilities {
    capabilities_from_infos(&parse_media_codec_dump(dump))
}

#[cfg(test)]
mod tests {
    use crate::{Codec, HdrFormat};

    use super::*;
    use crate::android::names::dolby_vision;

    const PHONE: &str = include_str!("../../tests/fixtures/phone_media_codec.txt");
    const TV: &str = include_str!("../../tests/fixtures/tv_media_codec.txt");
    const EMULATOR: &str = include_str!("../../tests/fixtures/google_tv_emulator_media_codec.txt");

    fn entry(caps: &Capabilities, codec: Codec, imp: Implementation) -> &CodecCaps {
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
        let dv = entry(&caps, dolby_vision(), Implementation::Hardware);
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
        for e in [hevc, avc] {
            assert!(
                e.min_width > 0 && e.min_width < e.max_width,
                "{:?}",
                e.codec
            );
            assert!(
                e.min_height > 0 && e.min_height < e.max_height,
                "{:?}",
                e.codec
            );
        }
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

    #[test]
    fn recorded_google_tv_dump_parses_multi_line_layout() {
        let infos = parse_media_codec_dump(EMULATOR);
        let hevc: Vec<_> = infos
            .iter()
            .filter(|i| i.mime == "video/hevc" && !i.encoder)
            .collect();
        assert_eq!(hevc.len(), 2);
        assert_eq!(hevc[0].name, "c2.goldfish.hevc.decoder");
        assert!(hevc[0].hardware);
        assert_eq!((hevc[0].max_width, hevc[0].max_height), (4096, 4096));
        assert_eq!(hevc[0].max_frame_rate, 480);
        assert_eq!(hevc[0].profiles[0], ("Main".to_string(), 1, 524288));
        assert!(!hevc[1].hardware);
        assert!(!hevc[0].tunneled);
        assert!(!hevc[0].secure);
    }

    #[test]
    fn recorded_google_tv_dump_never_calls_goldfish_hardware() {
        let caps = capabilities_from_dump(EMULATOR);
        assert!(!caps.entries.is_empty());
        assert!(caps
            .entries
            .iter()
            .all(|e| e.implementation == Implementation::NotHardware));
    }

    #[test]
    fn recorded_google_tv_dump_reads_ten_bit_av1() {
        let caps = capabilities_from_dump(EMULATOR);
        let av1 = entry(&caps, Codec::Av1, Implementation::NotHardware);
        assert_eq!(av1.bit_depths, vec![8, 10]);
        assert!(av1.hdr.is_empty());
    }
}
