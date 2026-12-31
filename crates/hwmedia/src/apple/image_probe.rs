use crate::{Capabilities, Codec, CodecCaps, Direction, Implementation, Media};

pub const UTI_JPEG: &str = "public.jpeg";
pub const UTI_PNG: &str = "public.png";
pub const UTI_HEIC: &str = "public.heic";
pub const UTI_AVIF: &str = "public.avif";

pub const IMAGE_CODECS: [(Codec, &str); 4] = [
    (Codec::Jpeg, UTI_JPEG),
    (Codec::Png, UTI_PNG),
    (Codec::Heic, UTI_HEIC),
    (Codec::Avif, UTI_AVIF),
];

pub fn uti_for(codec: &Codec) -> Option<&'static str> {
    IMAGE_CODECS
        .iter()
        .find(|(c, _)| c == codec)
        .map(|(_, uti)| *uti)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Probe {
    pub source_types: Vec<String>,
    pub destination_types: Vec<String>,
    pub hevc_hardware_decode: bool,
    pub hevc_hardware_encode: bool,
    pub jpeg_hardware_decode: bool,
    pub jpeg_hardware_encode: bool,
}

impl Probe {
    fn reads(&self, uti: &str) -> bool {
        self.source_types.iter().any(|t| t == uti)
    }

    fn writes(&self, uti: &str) -> bool {
        self.destination_types.iter().any(|t| t == uti)
    }
}

fn implementation(codec: &Codec, direction: Direction, probe: &Probe) -> Implementation {
    let hardware = match (codec, direction) {
        (Codec::Heic, Direction::Decode) => probe.hevc_hardware_decode,
        (Codec::Heic, Direction::Encode) => probe.hevc_hardware_encode,
        (Codec::Jpeg, Direction::Decode) => probe.jpeg_hardware_decode,
        (Codec::Jpeg, Direction::Encode) => probe.jpeg_hardware_encode,
        _ => false,
    };
    if hardware {
        Implementation::Hardware
    } else {
        Implementation::NotHardware
    }
}

pub fn capabilities_from(name: &str, probe: &Probe) -> Capabilities {
    let mut caps = Capabilities::empty(name);
    for (codec, uti) in IMAGE_CODECS {
        for direction in [Direction::Decode, Direction::Encode] {
            let present = match direction {
                Direction::Decode => probe.reads(uti),
                Direction::Encode => probe.writes(uti),
            };
            if present {
                caps.entries.push(CodecCaps::new(
                    Media::Image,
                    direction,
                    codec.clone(),
                    implementation(&codec, direction, probe),
                ));
            }
        }
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn entry(caps: &Capabilities, codec: Codec, d: Direction) -> Option<&CodecCaps> {
        caps.find(Media::Image, d, &codec).into_iter().next()
    }

    #[test]
    fn only_probed_types_are_listed() {
        let probe = Probe {
            source_types: types(&[UTI_JPEG, UTI_PNG, UTI_HEIC, UTI_AVIF]),
            destination_types: types(&[UTI_JPEG, UTI_PNG, UTI_HEIC]),
            ..Default::default()
        };
        let caps = capabilities_from("apple", &probe);
        assert!(entry(&caps, Codec::Avif, Direction::Decode).is_some());
        assert!(entry(&caps, Codec::Avif, Direction::Encode).is_none());
        assert_eq!(caps.entries.len(), 7);
    }

    #[test]
    fn heic_is_hardware_only_when_the_probe_says_so() {
        let mut probe = Probe {
            source_types: types(&[UTI_HEIC]),
            destination_types: types(&[UTI_HEIC]),
            hevc_hardware_decode: true,
            hevc_hardware_encode: false,
            ..Default::default()
        };
        let caps = capabilities_from("apple", &probe);
        assert_eq!(
            entry(&caps, Codec::Heic, Direction::Decode)
                .unwrap()
                .implementation,
            Implementation::Hardware
        );
        assert_eq!(
            entry(&caps, Codec::Heic, Direction::Encode)
                .unwrap()
                .implementation,
            Implementation::NotHardware
        );
        probe.hevc_hardware_decode = false;
        let caps = capabilities_from("apple", &probe);
        assert_eq!(
            entry(&caps, Codec::Heic, Direction::Decode)
                .unwrap()
                .implementation,
            Implementation::NotHardware
        );
    }

    #[test]
    fn jpeg_follows_its_own_probe() {
        let mut probe = Probe {
            source_types: types(&[UTI_JPEG]),
            destination_types: types(&[UTI_JPEG]),
            jpeg_hardware_decode: true,
            ..Default::default()
        };
        let found = |probe: &Probe, direction| {
            entry(&capabilities_from("apple", probe), Codec::Jpeg, direction)
                .unwrap()
                .implementation
        };
        assert_eq!(found(&probe, Direction::Decode), Implementation::Hardware);
        assert_eq!(
            found(&probe, Direction::Encode),
            Implementation::NotHardware
        );
        probe.jpeg_hardware_decode = false;
        probe.jpeg_hardware_encode = true;
        assert_eq!(
            found(&probe, Direction::Decode),
            Implementation::NotHardware
        );
        assert_eq!(found(&probe, Direction::Encode), Implementation::Hardware);
    }

    #[test]
    fn png_and_avif_are_never_reported_as_hardware() {
        let all = types(&[UTI_JPEG, UTI_PNG, UTI_HEIC, UTI_AVIF]);
        let probe = Probe {
            source_types: all.clone(),
            destination_types: all,
            hevc_hardware_decode: true,
            hevc_hardware_encode: true,
            jpeg_hardware_decode: true,
            jpeg_hardware_encode: true,
        };
        let caps = capabilities_from("apple", &probe);
        for e in &caps.entries {
            let expect = if matches!(e.codec, Codec::Heic | Codec::Jpeg) {
                Implementation::Hardware
            } else {
                Implementation::NotHardware
            };
            assert_eq!(e.implementation, expect, "{}", e.codec);
        }
    }

    #[test]
    fn non_hardware_needs_the_allow_flag() {
        let probe = Probe {
            source_types: types(&[UTI_JPEG]),
            destination_types: types(&[UTI_JPEG]),
            ..Default::default()
        };
        let caps = capabilities_from("apple", &probe);
        let mut config = crate::ImageDecoderConfig {
            codec: Codec::Jpeg,
            ..Default::default()
        };
        let err = caps
            .check(Media::Image, Direction::Decode, &config)
            .unwrap_err();
        assert_eq!(err.kind, crate::ErrorKind::NoHardware);
        config.allow_not_hardware = true;
        caps.check(Media::Image, Direction::Decode, &config)
            .unwrap();
    }
}
