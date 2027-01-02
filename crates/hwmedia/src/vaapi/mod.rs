mod av1_decoder;
mod caps;
mod decoder;
mod encoder;
mod ffi;
mod hevc_decoder;
mod hevc_encoder;
mod images;
mod nvd;
mod packed;
mod probe;
mod queue;
mod structs;
mod va;

pub use va::SurfaceFormat;
mod vp9_decoder;
mod vp9_encoder;

use crate::parse::{bits, h264, hevc, vp9};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use crate::{
    Backend, Capabilities, Codec, Direction, Error, ImageDecoder, ImageDecoderConfig, ImageEncoder,
    ImageEncoderConfig, Layer, Media, Result, VideoDecoder, VideoDecoderConfig, VideoEncoder,
    VideoEncoderConfig,
};

pub use caps::{build_entries, ProbedConfig};

const MAX_INSTANCES: u32 = 8;

pub struct VaapiBackend {
    capabilities: Capabilities,
    vendor: String,
    status: String,
    device: Option<Arc<probe::Device>>,
    live: Arc<AtomicU32>,
}

struct Slot(Arc<AtomicU32>);

impl Slot {
    fn take(live: &Arc<AtomicU32>) -> Result<Slot> {
        let previous = live.fetch_add(1, Ordering::SeqCst);
        if previous >= MAX_INSTANCES {
            live.fetch_sub(1, Ordering::SeqCst);
            return Err(Error::resource_limit(format!(
                "{MAX_INSTANCES} VA-API instances are already open"
            )));
        }
        Ok(Slot(live.clone()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Slotted<T> {
    inner: T,
    _slot: Slot,
}

impl<T: crate::Instance> crate::Instance for Slotted<T> {
    type Input = T::Input;
    type Output = T::Output;

    fn submit(
        &mut self,
        input: Self::Input,
    ) -> std::result::Result<(), crate::SubmitError<Self::Input>> {
        self.inner.submit(input)
    }

    fn poll(&mut self) -> Option<crate::Event<Self::Output>> {
        self.inner.poll()
    }

    fn flush(&mut self) -> Result<crate::FlushId> {
        self.inner.flush()
    }

    fn reset(&mut self) -> Result<()> {
        self.inner.reset()
    }

    fn close(&mut self) {
        self.inner.close()
    }
}

fn implemented_formats(va_profile: i32, direction: Direction) -> u32 {
    use caps::*;
    let decode = direction == Direction::Decode;
    match va_profile {
        PROFILE_H264_BASELINE
        | PROFILE_H264_MAIN
        | PROFILE_H264_HIGH
        | PROFILE_H264_CONSTRAINED_BASELINE
        | PROFILE_HEVC_MAIN
        | PROFILE_VP9_0 => RT_YUV420,
        PROFILE_HEVC_MAIN10 if decode => RT_YUV420 | RT_YUV420_10,
        PROFILE_HEVC_MAIN10 => RT_YUV420_10,
        PROFILE_HEVC_MAIN12 if decode => RT_YUV420_12,
        PROFILE_HEVC_MAIN422_10 if decode => RT_YUV422_10,
        PROFILE_HEVC_MAIN422_12 if decode => RT_YUV422_12,
        PROFILE_HEVC_MAIN444 if decode => RT_YUV444,
        PROFILE_HEVC_MAIN444_10 if decode => RT_YUV444_10,
        PROFILE_HEVC_MAIN444_12 if decode => RT_YUV444_12,
        PROFILE_AV1_0 if decode => RT_YUV420 | RT_YUV420_10,
        PROFILE_AV1_1 if decode => {
            RT_YUV420
                | RT_YUV420_10
                | RT_YUV420_12
                | RT_YUV422
                | RT_YUV422_10
                | RT_YUV422_12
                | RT_YUV444
                | RT_YUV444_10
                | RT_YUV444_12
        }
        PROFILE_JPEG_BASELINE if decode => {
            RT_YUV420 | RT_YUV422 | RT_YUV444 | RT_YUV411 | RT_YUV400
        }
        PROFILE_JPEG_BASELINE => RT_YUV420,
        PROFILE_VP9_2 => RT_YUV420_10 | RT_YUV420_12,
        PROFILE_VP9_1 | PROFILE_VP9_3 if decode => RT_YUV444 | RT_YUV444_10 | RT_YUV444_12,
        _ => 0,
    }
}

fn implemented(probed: Vec<ProbedConfig>) -> Vec<crate::CodecCaps> {
    let usable: Vec<ProbedConfig> = probed
        .into_iter()
        .filter_map(|mut c| {
            let direction = caps::direction_of(c.entrypoint)?;
            let formats = implemented_formats(c.va_profile, direction);
            c.rt_formats &= formats;
            c.dmabuf_formats &= formats;
            if c.va_profile == caps::PROFILE_JPEG_BASELINE {
                c.dmabuf_formats = 0;
            }
            (c.rt_formats != 0).then_some(c)
        })
        .collect();
    build_entries(&usable)
        .into_iter()
        .map(|mut e| {
            e.max_instances = MAX_INSTANCES;
            e.low_latency = e.direction == Direction::Decode || e.low_latency;
            e.max_frame_rate = 0;
            e
        })
        .collect()
}

pub fn backend() -> Arc<dyn Backend> {
    Arc::new(VaapiBackend::probe())
}

impl VaapiBackend {
    pub fn probe() -> Self {
        Self::probe_nodes(probe::render_nodes())
    }

    pub fn probe_node(node: &str) -> Self {
        Self::probe_nodes(vec![node.to_string()])
    }

    pub fn probe_device(target: &crate::DeviceTarget) -> Self {
        let nodes = probe::render_nodes()
            .into_iter()
            .filter(|node| target.names(&probe::node_identity(node)))
            .collect();
        Self::probe_nodes(nodes)
    }

    fn probe_nodes(nodes: Vec<String>) -> Self {
        let va = match ffi::Va::load() {
            Ok(va) => va,
            Err(e) => return Self::without_hardware(format!("libva is not loadable: {e}")),
        };
        if nodes.is_empty() {
            return Self::without_hardware("no DRM render node".into());
        }
        let mut failures = Vec::new();
        for node in nodes {
            match probe::Device::shared(&va, &node) {
                Ok(device) => {
                    let mut entries = implemented(device.probe());
                    for entry in &mut entries {
                        entry.device = Some(device.identity.clone());
                        entry.provider = device.vendor.clone();
                    }
                    if entries.is_empty() {
                        failures.push(format!("{node}: no usable VA-API entrypoint"));
                        continue;
                    }
                    return Self {
                        capabilities: Capabilities {
                            backend: "vaapi".into(),
                            entries,
                        },
                        vendor: device.vendor.clone(),
                        status: format!("{node}: {}", device.vendor),
                        device: Some(device),
                        live: Arc::new(AtomicU32::new(0)),
                    };
                }
                Err(e) => failures.push(e),
            }
        }
        Self::without_hardware(failures.join("; "))
    }

    fn without_hardware(status: String) -> Self {
        Self {
            capabilities: Capabilities::empty("vaapi"),
            vendor: String::new(),
            status,
            device: None,
            live: Arc::new(AtomicU32::new(0)),
        }
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn vendor(&self) -> &str {
        &self.vendor
    }

    pub fn is_nvidia(&self) -> bool {
        let vendor = self.vendor.to_ascii_lowercase();
        vendor.contains("nvdec") || vendor.contains("nvidia")
    }

    fn device(&self) -> Result<&Arc<probe::Device>> {
        self.device
            .as_ref()
            .ok_or_else(|| Error::no_hardware(self.status.clone()))
    }
}

impl Backend for VaapiBackend {
    fn open_image_decoder(&self, config: ImageDecoderConfig) -> Result<Box<ImageDecoder>> {
        self.capabilities
            .check(Media::Image, Direction::Decode, &config)?;
        let slot = Slot::take(&self.live)?;
        let max = self
            .capabilities
            .find(Media::Image, Direction::Decode, &config.codec)
            .iter()
            .fold((0, 0), |max, e| {
                (e.max_width.max(max.0), e.max_height.max(max.1))
            });
        Ok(Box::new(Slotted {
            inner: images::open_decoder(self.device()?, &config, max)?,
            _slot: slot,
        }))
    }

    fn open_image_encoder(&self, config: ImageEncoderConfig) -> Result<Box<ImageEncoder>> {
        self.capabilities
            .check(Media::Image, Direction::Encode, &config)?;
        let slot = Slot::take(&self.live)?;
        Ok(Box::new(Slotted {
            inner: images::open_encoder(self.device()?, &config)?,
            _slot: slot,
        }))
    }

    fn name(&self) -> &str {
        "vaapi"
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        self.capabilities
            .check(Media::Video, Direction::Decode, &config)?;
        let slot = Slot::take(&self.live)?;
        match config.codec {
            Codec::H264 => Ok(Box::new(Slotted {
                inner: queue::VaDecoder(decoder::H264Decoder::open(self.device()?, config)?),
                _slot: slot,
            })),
            Codec::Hevc => Ok(Box::new(Slotted {
                inner: queue::VaDecoder(hevc_decoder::HevcDecoder::open(self.device()?, config)?),
                _slot: slot,
            })),
            Codec::Vp9 => Ok(Box::new(Slotted {
                inner: queue::VaDecoder(vp9_decoder::Vp9Decoder::open(self.device()?, config)?),
                _slot: slot,
            })),
            Codec::Av1 => Ok(Box::new(Slotted {
                inner: queue::VaDecoder(av1_decoder::Av1Decoder::open(self.device()?, config)?),
                _slot: slot,
            })),
            _ => Err(Error::unsupported(
                Layer::Backend,
                "the VA-API decoder is built for H.264, HEVC, VP9 and AV1 only",
            )),
        }
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        self.capabilities
            .check(Media::Video, Direction::Encode, &config)?;
        let slot = Slot::take(&self.live)?;
        match config.codec {
            Codec::H264 => Ok(Box::new(Slotted {
                inner: queue::VaEncoder::new(encoder::H264Encoder::open(self.device()?, config)?),
                _slot: slot,
            })),
            Codec::Hevc => Ok(Box::new(Slotted {
                inner: queue::VaEncoder::new(hevc_encoder::HevcEncoder::open(
                    self.device()?,
                    config,
                )?),
                _slot: slot,
            })),
            Codec::Vp9 => Ok(Box::new(Slotted {
                inner: queue::VaEncoder::new(vp9_encoder::Vp9Encoder::open(
                    self.device()?,
                    config,
                )?),
                _slot: slot,
            })),
            _ => Err(Error::unsupported(
                Layer::Backend,
                "the VA-API encoder is built for H.264, HEVC and VP9 only",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChromaFormat, RateControl};
    use caps::*;

    fn decode(profile: i32, rt: u32, w: u32, h: u32) -> ProbedConfig {
        ProbedConfig {
            va_profile: profile,
            entrypoint: ENTRYPOINT_VLD,
            rt_formats: rt,
            rate_control: 0,
            min_width: 0,
            min_height: 0,
            max_width: w,
            max_height: h,
            dmabuf_formats: RT_YUV420 | RT_YUV420_10,
        }
    }

    #[test]
    fn implemented_decode_profiles_are_all_openable_by_a_decoder() {
        let all = [
            PROFILE_H264_BASELINE,
            PROFILE_H264_MAIN,
            PROFILE_H264_HIGH,
            PROFILE_H264_CONSTRAINED_BASELINE,
            PROFILE_HEVC_MAIN,
            PROFILE_HEVC_MAIN10,
            PROFILE_HEVC_MAIN12,
            PROFILE_HEVC_MAIN422_10,
            PROFILE_HEVC_MAIN422_12,
            PROFILE_HEVC_MAIN444,
            PROFILE_HEVC_MAIN444_10,
            PROFILE_HEVC_MAIN444_12,
            PROFILE_HEVC_SCC_MAIN,
            PROFILE_HEVC_SCC_MAIN10,
            PROFILE_HEVC_SCC_MAIN444,
            PROFILE_HEVC_SCC_MAIN444_10,
            PROFILE_VP9_0,
            PROFILE_VP9_1,
            PROFILE_VP9_2,
            PROFILE_VP9_3,
            PROFILE_AV1_0,
            PROFILE_AV1_1,
            PROFILE_JPEG_BASELINE,
        ];
        let decodable = [
            PROFILE_H264_BASELINE,
            PROFILE_H264_MAIN,
            PROFILE_H264_HIGH,
            PROFILE_H264_CONSTRAINED_BASELINE,
            PROFILE_HEVC_MAIN,
            PROFILE_HEVC_MAIN10,
            PROFILE_HEVC_MAIN12,
            PROFILE_HEVC_MAIN422_10,
            PROFILE_HEVC_MAIN422_12,
            PROFILE_HEVC_MAIN444,
            PROFILE_HEVC_MAIN444_10,
            PROFILE_HEVC_MAIN444_12,
            PROFILE_VP9_0,
            PROFILE_VP9_1,
            PROFILE_VP9_2,
            PROFILE_VP9_3,
            PROFILE_AV1_0,
            PROFILE_AV1_1,
            PROFILE_JPEG_BASELINE,
        ];
        let every_format = RT_YUV420
            | RT_YUV422
            | RT_YUV444
            | RT_YUV411
            | RT_YUV400
            | RT_YUV420_10
            | RT_YUV422_10
            | RT_YUV444_10
            | RT_YUV420_12
            | RT_YUV422_12
            | RT_YUV444_12;
        for profile in all {
            let formats = implemented_formats(profile, Direction::Decode);
            if formats != 0 {
                assert!(decodable.contains(&profile), "no decoder opens {profile}");
            }
        }
        for profile in decodable {
            assert_ne!(
                implemented_formats(profile, Direction::Decode),
                0,
                "decoder opens {profile} but no format is implemented"
            );
        }
        for profile in [
            PROFILE_HEVC_SCC_MAIN,
            PROFILE_HEVC_SCC_MAIN10,
            PROFILE_HEVC_SCC_MAIN444,
            PROFILE_HEVC_SCC_MAIN444_10,
        ] {
            assert_eq!(implemented_formats(profile, Direction::Decode), 0);
            assert_eq!(implemented_formats(profile, Direction::Encode), 0);
            let mut config = decode(profile, every_format, 1920, 1080);
            config.dmabuf_formats = every_format;
            assert!(implemented(vec![config]).is_empty());
        }
    }

    #[test]
    fn a_depth_lists_dmabuf_only_when_its_surface_format_exports() {
        let formats = [(8, RT_YUV420), (10, RT_YUV420_10)];
        let every = formats.iter().fold(0, |bits, (_, rt)| bits | rt);
        for exported in [0, RT_YUV420, RT_YUV420_10, every] {
            let mut config = decode(PROFILE_HEVC_MAIN10, every, 1920, 1080);
            config.dmabuf_formats = exported;
            let entries = implemented(vec![config]);
            for (depth, rt) in formats {
                let offering: Vec<_> = entries
                    .iter()
                    .filter(|e| e.bit_depths.contains(&depth))
                    .collect();
                assert_eq!(offering.len(), 1, "exported {exported:#x}, {depth} bit");
                assert_eq!(
                    offering[0].native.contains(&crate::NativeKind::DmaBuf),
                    exported & rt != 0,
                    "exported {exported:#x}, {depth} bit"
                );
            }
        }
    }

    #[test]
    fn the_minimum_is_the_smallest_any_profile_reports() {
        let sized = |profile, width, height| ProbedConfig {
            min_width: width,
            min_height: height,
            ..decode(profile, RT_YUV420, 1920, 1080)
        };
        let entries = build_entries(&[
            sized(PROFILE_HEVC_MAIN, 144, 128),
            sized(PROFILE_HEVC_MAIN10, 130, 144),
        ]);
        assert_eq!((entries[0].min_width, entries[0].min_height), (130, 128));
    }

    #[test]
    fn an_encoder_lists_no_native_output() {
        let mut config = decode(PROFILE_H264_HIGH, RT_YUV420, 1920, 1080);
        config.entrypoint = ENTRYPOINT_ENC_SLICE;
        assert!(build_entries(&[config])[0].native.is_empty());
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
                min_width: 0,
                min_height: 0,
                max_width: 4096,
                max_height: 4096,
                dmabuf_formats: 0,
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
        assert_eq!((hevc.min_width, hevc.min_height), (0, 0));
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
    fn depths_follow_what_the_driver_reports_and_the_decoders_read() {
        let main = decode(PROFILE_HEVC_MAIN, RT_YUV420, 1920, 1080);
        let main10 = decode(PROFILE_HEVC_MAIN10, RT_YUV420 | RT_YUV420_10, 1920, 1080);
        let both = implemented(vec![main.clone(), main10]);
        assert_eq!(both[0].bit_depths, vec![8, 10]);
        assert_eq!(both[0].profiles.len(), 2);
        let eight = implemented(vec![main]);
        assert_eq!(eight[0].bit_depths, vec![8]);
        let twelve = decode(PROFILE_HEVC_MAIN12, RT_YUV420_12, 1920, 1080);
        let twelve = implemented(vec![twelve]);
        assert_eq!(twelve[0].bit_depths, vec![12]);
        assert_eq!(twelve[0].chroma_formats, vec![ChromaFormat::Yuv420]);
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
    fn probes_in_one_process_share_one_display() {
        let first = VaapiBackend::probe();
        let second = VaapiBackend::probe();
        match (&first.device, &second.device) {
            (Some(a), Some(b)) => assert!(Arc::ptr_eq(a, b)),
            (None, None) => {}
            _ => panic!("two probes disagree about the device"),
        }
    }

    #[test]
    fn a_dropped_probe_still_leaves_one_display_per_node() {
        let first = VaapiBackend::probe();
        let Some(device) = &first.device else {
            return;
        };
        let va = Arc::downgrade(&device.va);
        let address = device.display as usize;
        drop(first);
        let again = VaapiBackend::probe();
        match &again.device {
            Some(device) => {
                assert!(va.upgrade().is_some(), "the shared display was terminated");
                assert_eq!(device.display as usize, address);
            }
            None => panic!(
                "a probe after a dropped probe found no device: {}",
                again.status()
            ),
        }
    }

    #[test]
    fn empty_probe_gives_no_codec() {
        assert!(build_entries(&[]).is_empty());
    }

    #[test]
    fn a_driver_is_recognised_by_its_vendor_string() {
        for (vendor, nvidia) in [
            ("VA-API NVDEC driver [direct backend]", true),
            ("NVIDIA", true),
            ("rusticl", false),
            ("Mesa Gallium driver 25.0.0 - RADV", false),
            ("", false),
        ] {
            let backend = VaapiBackend {
                capabilities: Capabilities::empty("vaapi"),
                vendor: vendor.to_string(),
                status: String::new(),
                device: None,
                live: Arc::new(AtomicU32::new(0)),
            };
            assert_eq!(backend.is_nvidia(), nvidia, "{vendor}");
        }
    }

    #[test]
    fn backend_never_panics_and_has_no_software_codec() {
        let backend = VaapiBackend::probe();
        for entry in backend.capabilities().entries {
            assert_eq!(entry.implementation, crate::Implementation::Hardware);
            assert_eq!(entry.provider, backend.vendor());
        }
        assert!(!backend.status().is_empty() || !backend.capabilities().entries.is_empty());
    }

    #[test]
    fn open_without_hardware_is_refused_not_panicked() {
        let backend = VaapiBackend::without_hardware("none".into());
        let config = VideoDecoderConfig {
            codec: Codec::H264,
            width: 64,
            height: 64,
            ..Default::default()
        };
        assert!(backend.open_video_decoder(config).is_err());
    }
}
