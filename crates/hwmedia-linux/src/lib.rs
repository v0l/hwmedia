mod caps;
mod ffi;
mod probe;

use std::sync::Arc;

use hwmedia_core::{Backend, Capabilities};

pub use caps::{build_entries, ProbedConfig};

pub struct VaapiBackend {
    capabilities: Capabilities,
    status: String,
}

impl VaapiBackend {
    pub fn probe() -> Self {
        let va = match ffi::Va::load() {
            Ok(va) => va,
            Err(e) => return Self::without_hardware(format!("libva is not loadable: {e}")),
        };
        let nodes = probe::render_nodes();
        if nodes.is_empty() {
            return Self::without_hardware("no DRM render node".into());
        }
        let mut failures = Vec::new();
        for node in nodes {
            match probe::Device::open(&va, &node) {
                Ok(device) => {
                    let entries = build_entries(&device.probe());
                    if entries.is_empty() {
                        failures.push(format!("{node}: no usable VA-API entrypoint"));
                        continue;
                    }
                    return Self {
                        capabilities: Capabilities {
                            backend: "linux".into(),
                            entries,
                        },
                        status: format!("{node}: {}", device.vendor),
                    };
                }
                Err(e) => failures.push(e),
            }
        }
        Self::without_hardware(failures.join("; "))
    }

    fn without_hardware(status: String) -> Self {
        Self {
            capabilities: Capabilities::empty("linux"),
            status,
        }
    }

    pub fn status(&self) -> &str {
        &self.status
    }
}

impl Backend for VaapiBackend {
    fn name(&self) -> &str {
        "linux"
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }
}

pub fn backend() -> Arc<dyn Backend> {
    Arc::new(VaapiBackend::probe())
}

#[cfg(test)]
mod tests {
    use super::*;
    use caps::*;
    use hwmedia_core::{ChromaFormat, Codec, Direction, RateControl};

    fn decode(profile: i32, rt: u32, w: u32, h: u32) -> ProbedConfig {
        ProbedConfig {
            va_profile: profile,
            entrypoint: ENTRYPOINT_VLD,
            rt_formats: rt,
            rate_control: 0,
            max_width: w,
            max_height: h,
        }
    }

    #[test]
    fn profiles_merge_per_codec_and_direction() {
        let entries = build_entries(&[
            decode(PROFILE_HEVC_MAIN, RT_YUV420, 8192, 4320),
            decode(PROFILE_HEVC_MAIN10, RT_YUV420 | RT_YUV420_10, 8192, 8192),
            ProbedConfig {
                va_profile: PROFILE_H264_HIGH,
                entrypoint: ENTRYPOINT_ENC_SLICE_LP,
                rt_formats: RT_YUV420,
                rate_control: RC_CBR | RC_VBR | RC_CQP,
                max_width: 4096,
                max_height: 4096,
            },
        ]);
        assert_eq!(entries.len(), 2);
        let hevc = entries
            .iter()
            .find(|e| e.codec == Codec::Hevc && e.direction == Direction::Decode)
            .unwrap();
        assert_eq!(hevc.profiles.len(), 2);
        assert_eq!(hevc.bit_depths, vec![8, 10]);
        assert_eq!(hevc.max_height, 8192);
        let h264 = entries
            .iter()
            .find(|e| e.codec == Codec::H264 && e.direction == Direction::Encode)
            .unwrap();
        assert_eq!(
            h264.rate_control,
            vec![
                RateControl::Vbr,
                RateControl::Cbr,
                RateControl::ConstantQuality
            ]
        );
        assert_eq!(h264.chroma_formats, vec![ChromaFormat::Yuv420]);
    }

    #[test]
    fn unknown_profiles_and_entrypoints_are_left_out() {
        let mut vc1 = decode(2, RT_YUV420, 1920, 1080);
        assert!(build_entries(&[vc1.clone()]).is_empty());
        vc1.va_profile = PROFILE_H264_MAIN;
        vc1.entrypoint = 2;
        assert!(build_entries(&[vc1]).is_empty());
    }

    #[test]
    fn empty_probe_gives_no_codec() {
        assert!(build_entries(&[]).is_empty());
    }

    #[test]
    fn backend_never_panics_and_has_no_software_codec() {
        let backend = VaapiBackend::probe();
        for entry in backend.capabilities().entries {
            assert_eq!(entry.implementation, hwmedia_core::Implementation::Hardware);
        }
        assert!(!backend.status().is_empty() || !backend.capabilities().entries.is_empty());
    }
}
