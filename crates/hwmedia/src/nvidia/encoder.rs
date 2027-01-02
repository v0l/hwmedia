use std::ffi::c_void;
use std::sync::mpsc;
use std::sync::Arc;

use crate::{
    ChromaFormat, Chunk, Codec, Error, Event, FlushId, FrameData, Instance, Packaging, PixelFormat,
    RateControl, SubmitError, VideoEncoderConfig, VideoEncoderInput,
};
use cudarc::driver::CudaContext;
use kodecs_nvenc::sys::nvEncodeAPI::{
    NVENC_INFINITE_GOPLENGTH, NV_ENC_BUFFER_FORMAT, NV_ENC_BUFFER_USAGE, NV_ENC_CAPS,
    NV_ENC_CODEC_PROFILE_AUTOSELECT_GUID, NV_ENC_CONFIG_VER, NV_ENC_CREATE_BITSTREAM_BUFFER,
    NV_ENC_CREATE_BITSTREAM_BUFFER_VER, NV_ENC_CREATE_INPUT_BUFFER, NV_ENC_CREATE_INPUT_BUFFER_VER,
    NV_ENC_INITIALIZE_PARAMS, NV_ENC_INITIALIZE_PARAMS_VER, NV_ENC_INPUT_RESOURCE_TYPE,
    NV_ENC_LOCK_BITSTREAM, NV_ENC_LOCK_BITSTREAM_VER, NV_ENC_LOCK_INPUT_BUFFER,
    NV_ENC_LOCK_INPUT_BUFFER_VER, NV_ENC_MAP_INPUT_RESOURCE, NV_ENC_MAP_INPUT_RESOURCE_VER,
    NV_ENC_PARAMS_RC_MODE, NV_ENC_PIC_FLAGS, NV_ENC_PIC_PARAMS, NV_ENC_PIC_PARAMS_VER,
    NV_ENC_PIC_STRUCT, NV_ENC_PIC_TYPE, NV_ENC_PRESET_CONFIG, NV_ENC_PRESET_CONFIG_VER,
    NV_ENC_PRESET_P1_GUID, NV_ENC_QP, NV_ENC_REGISTER_RESOURCE, NV_ENC_REGISTER_RESOURCE_VER,
    NV_ENC_TUNING_INFO,
};

use super::encode_api::{EncodeApi, Revision, Session, NV_ENC_SUCCESS};
use super::layout::{bytes_per_sample, chroma_plane_rows, chroma_planes, pixel_for, total_rows};
use super::probe::{codec_guid, profile_guid};
use super::probe::{CAPS_SUPPORT_YUV422_ENCODE, NV16_FORMAT, P210_FORMAT};
use super::queue::{Command, Link, Taken, Worker};

const INPUT_CAPACITY: usize = 4;
const OUTPUT_CAPACITY: usize = 8;
const TARGET_QUALITY: u8 = 28;

pub(crate) struct NvEncoder {
    worker: Worker<VideoEncoderInput, Chunk>,
    width: u32,
    height: u32,
    pixel: PixelFormat,
    _claim: crate::gpu_guard::Claim,
}

pub(crate) fn open(
    api: &'static EncodeApi,
    context: Arc<CudaContext>,
    config: VideoEncoderConfig,
) -> Result<Box<NvEncoder>, Error> {
    if config.packaging != Packaging::AnnexB {
        return Err(Error::unsupported(
            crate::Layer::Backend,
            "NVENC writes Annex B, length prefixed output is not offered",
        ));
    }
    let pixel = pixel_for(config.chroma, config.bit_depth > 8).ok_or_else(|| {
        Error::unsupported(crate::Layer::Backend, "NVENC takes no monochrome input")
    })?;
    let claim = crate::gpu_guard::global().claim(
        crate::gpu_guard::Kind::Nvenc,
        super::identity::identity_of(&context).pci_bus_id,
    )?;
    let (ready_tx, ready_rx) = mpsc::channel();
    let (width, height) = (config.width, config.height);
    let worker =
        Worker::spawn(
            INPUT_CAPACITY,
            OUTPUT_CAPACITY,
            false,
            move |link| match Engine::start(api, context, &config) {
                Ok(engine) => {
                    let _ = ready_tx.send(Ok(()));
                    engine.run(link);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            },
        )?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Box::new(NvEncoder {
            worker,
            width,
            height,
            pixel,
            _claim: claim,
        })),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(Error::platform(0, "the NVENC worker stopped while opening")),
    }
}

impl Instance for NvEncoder {
    type Input = VideoEncoderInput;
    type Output = Chunk;

    fn submit(&mut self, input: VideoEncoderInput) -> Result<(), SubmitError<VideoEncoderInput>> {
        if let Err(e) = check_frame(&input, self.width, self.height, self.pixel) {
            return Err(SubmitError::Failed(e, input));
        }
        self.worker.submit(input, |_| true)
    }

    fn poll(&mut self) -> Option<Event<Chunk>> {
        self.worker.poll()
    }

    fn flush(&mut self) -> crate::Result<FlushId> {
        self.worker.flush()
    }

    fn reset(&mut self) -> crate::Result<()> {
        self.worker.reset()
    }

    fn close(&mut self) {
        self.worker.close();
    }
}

fn check_frame(
    input: &VideoEncoderInput,
    width: u32,
    height: u32,
    pixel: PixelFormat,
) -> Result<(), Error> {
    let frame = &input.frame;
    if frame.width != width || frame.height != height {
        return Err(Error::invalid_config(format!(
            "frame is {}x{} but the encoder is {}x{}",
            frame.width, frame.height, width, height
        )));
    }
    match &frame.data {
        FrameData::Cpu { format, planes } if *format == pixel => {
            if planes_view(planes, width, height, pixel).is_some() {
                Ok(())
            } else {
                Err(Error::invalid_config("frame planes are too small"))
            }
        }
        FrameData::Cpu { format, .. } => Err(Error::unsupported(
            crate::Layer::Backend,
            format!("encoder wants {pixel:?} frames, got {format:?}"),
        )),
        FrameData::Native(native) => check_native(native, frame.width, frame.height, pixel),
    }
}

fn check_native(
    native: &crate::NativeFrame,
    width: u32,
    height: u32,
    pixel: PixelFormat,
) -> Result<(), Error> {
    let layer = crate::Layer::Backend;
    let Some(cuda) = native.cuda() else {
        return Err(Error::unsupported(
            layer,
            format!(
                "{:?} frames are not accepted by this encoder, only CUDA device frames",
                native.kind
            ),
        ));
    };
    if cuda.format != pixel {
        return Err(Error::unsupported(
            layer,
            format!(
                "encoder wants {pixel:?} frames, got a {:?} CUDA frame",
                cuda.format
            ),
        ));
    }
    cuda_layout(cuda, width, height, pixel)
}

fn cuda_layout(
    cuda: &crate::CudaDeviceFrame,
    width: u32,
    height: u32,
    pixel: PixelFormat,
) -> Result<(), Error> {
    let layer = crate::Layer::Backend;
    let bytes = bytes_per_sample(pixel);
    if cuda.planes.len() != 1 + chroma_planes(pixel) {
        return Err(Error::unsupported(
            layer,
            "a CUDA frame needs a luma plane and the chroma planes of its format",
        ));
    }
    if cuda.planes[0].offset != 0 || cuda.pitch < width as usize * bytes || cuda.pitch == 0 {
        return Err(Error::invalid_config(
            "the CUDA frame pitch is smaller than a row",
        ));
    }
    for (n, chroma) in cuda.planes.iter().enumerate().skip(1) {
        if chroma.offset != cuda.pitch * height as usize * n {
            return Err(Error::unsupported(
                layer,
                "NVENC reads chroma at pitch times height, and this CUDA frame lays chroma out elsewhere",
            ));
        }
    }
    Ok(())
}

struct PlaneView<'a> {
    planes: Vec<(&'a [u8], usize)>,
    chroma_rows: usize,
}

fn planes_view(
    planes: &[crate::Plane],
    width: u32,
    height: u32,
    pixel: PixelFormat,
) -> Option<PlaneView<'_>> {
    let (w, h) = (width as usize, height as usize);
    let chroma_rows = chroma_plane_rows(pixel, h);
    let row_bytes = w * bytes_per_sample(pixel);
    let wanted = 1 + chroma_planes(pixel);
    match planes {
        [single] => {
            if single.stride < row_bytes || single.data.len() < single.stride * total_rows(pixel, h)
            {
                return None;
            }
            let mut out = Vec::new();
            let mut at = 0;
            for rows in std::iter::once(h).chain(std::iter::repeat_n(chroma_rows, wanted - 1)) {
                out.push((&single.data[at..at + single.stride * rows], single.stride));
                at += single.stride * rows;
            }
            Some(PlaneView {
                planes: out,
                chroma_rows,
            })
        }
        many if many.len() == wanted => {
            for (n, plane) in many.iter().enumerate() {
                let rows = if n == 0 { h } else { chroma_rows };
                if plane.stride < row_bytes || plane.data.len() < plane.stride * rows {
                    return None;
                }
            }
            Some(PlaneView {
                planes: many.iter().map(|p| (&p.data[..], p.stride)).collect(),
                chroma_rows,
            })
        }
        _ => None,
    }
}

struct MappedInput {
    api: &'static EncodeApi,
    session: *mut c_void,
    registered: *mut c_void,
    input: *mut c_void,
}

impl Drop for MappedInput {
    fn drop(&mut self) {
        unsafe {
            (self.api.unmap_input)(self.session, self.input);
            (self.api.unregister_resource)(self.session, self.registered);
        }
    }
}

const H264_BIT_DEPTHS: usize = 0;
const HEVC_BIT_DEPTHS: usize = 2;
const AV1_BIT_DEPTHS: usize = 0;

struct Engine {
    session: Session,
    input: *mut c_void,
    output: *mut c_void,
    width: u32,
    height: u32,
    pixel: PixelFormat,
    layers: u32,
    buffer_format: u32,
    force_idr: bool,
}

unsafe impl Send for Engine {}

fn nv_error(what: &str, status: u32) -> Error {
    Error::platform(
        i64::from(status),
        format!("{what} returned NVENC status {status}"),
    )
}

impl Engine {
    fn start(
        api: &'static EncodeApi,
        context: Arc<CudaContext>,
        config: &VideoEncoderConfig,
    ) -> Result<Self, Error> {
        context
            .bind_to_thread()
            .map_err(|e| Error::platform(0, format!("binding the CUDA context: {e:?}")))?;
        let ten_bit = config.bit_depth > 8;
        let sdk13 = api.revision == Revision::Sdk13;
        if ten_bit && config.codec == Codec::H264 && !sdk13 {
            return Err(Error::unsupported(
                crate::Layer::Os,
                "H.264 10 bit needs a driver with NVENC 13.0",
            ));
        }
        let depth = u32::from(config.bit_depth.max(8));
        let session = Session::open(api, context)?;
        let pixel = pixel_for(config.chroma, ten_bit).ok_or_else(|| {
            Error::unsupported(crate::Layer::Backend, "NVENC takes no monochrome input")
        })?;
        let wide = config.chroma == ChromaFormat::Yuv444;
        let halved = config.chroma == ChromaFormat::Yuv422;
        let buffer_format = match pixel {
            PixelFormat::P010 => NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_YUV420_10BIT as u32,
            PixelFormat::I444 => NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_YUV444 as u32,
            PixelFormat::I444P16 => NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_YUV444_10BIT as u32,
            PixelFormat::Nv16 => NV16_FORMAT,
            PixelFormat::P210 => P210_FORMAT,
            _ => NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12 as u32,
        };
        let chroma_idc = match config.chroma {
            ChromaFormat::Yuv444 => 3,
            ChromaFormat::Yuv422 => 2,
            _ => 1,
        };
        let codec_guid = codec_guid(&config.codec)
            .ok_or_else(|| Error::unsupported(crate::Layer::Backend, "codec has no NVENC id"))?;
        let minimum = |cap| session.cap(codec_guid, cap).unwrap_or(0).max(0) as u32;
        let min_width = minimum(NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MIN);
        let min_height = minimum(NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MIN);
        if halved
            && session
                .cap_raw(codec_guid, CAPS_SUPPORT_YUV422_ENCODE)
                .unwrap_or(0)
                == 0
        {
            return Err(Error::unsupported(
                crate::Layer::Os,
                format!("this NVENC does not encode {} 4:2:2", config.codec),
            ));
        }
        if ten_bit && minimum(NV_ENC_CAPS::NV_ENC_CAPS_SUPPORT_10BIT_ENCODE) == 0 {
            return Err(Error::unsupported(
                crate::Layer::Os,
                format!("this NVENC does not encode {} 10 bit", config.codec),
            ));
        }
        if halved && !config.width.is_multiple_of(2) {
            return Err(Error::unsupported(
                crate::Layer::Backend,
                format!(
                    "NVENC encodes 4:2:2 in even widths only, not {}",
                    config.width
                ),
            ));
        }
        if !wide && !halved && (!config.width.is_multiple_of(2) || !config.height.is_multiple_of(2))
        {
            return Err(Error::unsupported(
                crate::Layer::Backend,
                format!(
                    "NVENC encodes 4:2:0 in even sizes only, not {}x{}",
                    config.width, config.height
                ),
            ));
        }
        if config.width < min_width || config.height < min_height {
            return Err(Error::unsupported(
                crate::Layer::Os,
                format!(
                    "NVENC encodes {} from {min_width}x{min_height} up, not {}x{}",
                    config.codec, config.width, config.height
                ),
            ));
        }
        let tuning = NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY;
        let mut preset = NV_ENC_PRESET_CONFIG {
            version: session.stamp(NV_ENC_PRESET_CONFIG_VER, 5),
            ..Default::default()
        };
        preset.presetCfg.version = session.stamp(NV_ENC_CONFIG_VER, 9);
        let status = unsafe {
            (api.preset_ex)(
                session.handle,
                codec_guid,
                NV_ENC_PRESET_P1_GUID,
                tuning,
                &mut preset,
            )
        };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncGetEncodePresetConfigEx", status));
        }
        let mut cfg = Box::new(preset.presetCfg);
        cfg.version = session.stamp(NV_ENC_CONFIG_VER, 9);
        cfg.profileGUID = match config.profile {
            Some(p) => profile_guid(&config.codec, p).ok_or_else(|| {
                Error::unsupported(
                    crate::Layer::Capability,
                    format!("profile {p} is not known"),
                )
            })?,
            None if (wide || halved) && config.codec == Codec::Hevc => {
                profile_guid(&config.codec, 4).expect("frext is known")
            }
            None if wide && config.codec == Codec::H264 => {
                profile_guid(&config.codec, 244).expect("high 4:4:4 is known")
            }
            None if ten_bit && config.codec == Codec::Hevc => {
                profile_guid(&config.codec, 2).expect("main10 is known")
            }
            None if halved && config.codec == Codec::H264 => {
                profile_guid(&config.codec, 122).expect("high 4:2:2 is known")
            }
            None if ten_bit && config.codec == Codec::H264 => {
                profile_guid(&config.codec, 110).expect("high 10 is known")
            }
            None => NV_ENC_CODEC_PROFILE_AUTOSELECT_GUID,
        };
        let gop = config.key_interval.unwrap_or(NVENC_INFINITE_GOPLENGTH);
        cfg.gopLength = if gop == 0 {
            NVENC_INFINITE_GOPLENGTH
        } else {
            gop
        };
        cfg.frameIntervalP = 1;
        let fps = (config.frame_rate_num / config.frame_rate_den.max(1)).max(1);
        let rc = &mut cfg.rcParams;
        rc.rateControlMode = match config.rate_control {
            RateControl::Cbr => NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_CBR,
            RateControl::Vbr => NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_VBR,
            RateControl::ConstantQuality => NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_CONSTQP,
        };
        rc.averageBitRate = config.bitrate_bps;
        rc.maxBitRate = config.bitrate_bps;
        rc.vbvBufferSize = (config.bitrate_bps / fps).max(1);
        rc.vbvInitialDelay = rc.vbvBufferSize;
        rc.set_enableLookahead(0);
        rc.set_enableExtLookahead(0);
        if config.rate_control == RateControl::ConstantQuality {
            let qp = u32::from(TARGET_QUALITY);
            rc.constQP = NV_ENC_QP {
                qpInterP: qp,
                qpInterB: qp,
                qpIntra: qp,
            };
            rc.averageBitRate = 0;
            rc.maxBitRate = 0;
        }
        let layers = u32::from(config.temporal_layers.max(1));
        unsafe {
            match config.codec {
                Codec::H264 => {
                    let c = &mut cfg.encodeCodecConfig.h264Config;
                    c.set_repeatSPSPPS(1);
                    c.idrPeriod = cfg.gopLength;
                    c.chromaFormatIDC = chroma_idc;
                    if sdk13 {
                        c.reserved1[H264_BIT_DEPTHS..H264_BIT_DEPTHS + 2].fill(depth);
                    }
                    if layers > 1 {
                        c.set_enableTemporalSVC(1);
                        c.numTemporalLayers = layers;
                        c.maxTemporalLayers = layers;
                        if sdk13 {
                            c.maxNumRefFrames = layers * 2;
                        }
                    }
                }
                Codec::Hevc => {
                    let c = &mut cfg.encodeCodecConfig.hevcConfig;
                    c.set_repeatSPSPPS(1);
                    c.idrPeriod = cfg.gopLength;
                    c.maxTemporalLayersMinus1 = layers - 1;
                    c.set_chromaFormatIDC(chroma_idc);
                    if sdk13 {
                        c.reserved1[HEVC_BIT_DEPTHS..HEVC_BIT_DEPTHS + 2].fill(depth);
                    } else if ten_bit {
                        c.set_pixelBitDepthMinus8(2);
                    }
                }
                Codec::Av1 => {
                    let c = &mut cfg.encodeCodecConfig.av1Config;
                    c.set_repeatSeqHdr(1);
                    c.idrPeriod = cfg.gopLength;
                    c.maxTemporalLayersMinus1 = layers - 1;
                    c.set_chromaFormatIDC(1);
                    if sdk13 {
                        c.reserved1[AV1_BIT_DEPTHS..AV1_BIT_DEPTHS + 2].fill(depth);
                    } else if ten_bit {
                        c.set_inputPixelBitDepthMinus8(2);
                        c.set_pixelBitDepthMinus8(2);
                    }
                }
                _ => {}
            }
        }
        let mut init = std::mem::MaybeUninit::new(NV_ENC_INITIALIZE_PARAMS {
            version: session.stamp(NV_ENC_INITIALIZE_PARAMS_VER, 7),
            encodeGUID: codec_guid,
            presetGUID: NV_ENC_PRESET_P1_GUID,
            tuningInfo: tuning,
            encodeWidth: config.width,
            encodeHeight: config.height,
            darWidth: config.width,
            darHeight: config.height,
            frameRateNum: config.frame_rate_num,
            frameRateDen: config.frame_rate_den,
            enablePTD: 1,
            encodeConfig: &mut *cfg,
            ..Default::default()
        });
        unsafe {
            std::ptr::addr_of_mut!((*init.as_mut_ptr()).bufferFormat)
                .cast::<u32>()
                .write(buffer_format);
        }
        let status = unsafe { (api.initialize)(session.handle, init.as_mut_ptr()) };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncInitializeEncoder", status));
        }

        let mut input_params = std::mem::MaybeUninit::new(NV_ENC_CREATE_INPUT_BUFFER {
            version: session.stamp(NV_ENC_CREATE_INPUT_BUFFER_VER, 2),
            width: config.width,
            height: config.height,
            ..Default::default()
        });
        unsafe {
            std::ptr::addr_of_mut!((*input_params.as_mut_ptr()).bufferFmt)
                .cast::<u32>()
                .write(buffer_format);
        }
        let status = unsafe { (api.create_input)(session.handle, input_params.as_mut_ptr()) };
        let input_buffer =
            unsafe { std::ptr::addr_of!((*input_params.as_ptr()).inputBuffer).read() };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncCreateInputBuffer", status));
        }
        let mut output_params = NV_ENC_CREATE_BITSTREAM_BUFFER {
            version: session.stamp(NV_ENC_CREATE_BITSTREAM_BUFFER_VER, 1),
            ..Default::default()
        };
        let status = unsafe { (api.create_bitstream)(session.handle, &mut output_params) };
        if status != NV_ENC_SUCCESS {
            unsafe { (api.destroy_input)(session.handle, input_buffer) };
            return Err(nv_error("nvEncCreateBitstreamBuffer", status));
        }
        Ok(Self {
            session,
            input: input_buffer,
            output: output_params.bitstreamBuffer,
            width: config.width,
            height: config.height,
            pixel,
            layers,
            buffer_format,
            force_idr: false,
        })
    }

    fn run(mut self, link: Link<VideoEncoderInput, Chunk>) {
        let _ = self.session.context.bind_to_thread();
        let mut active = false;
        loop {
            let wait = !active;
            let Some(taken) = link.take(wait) else {
                break;
            };
            let Some(Taken {
                command,
                generation,
            }) = taken
            else {
                if active && !link.has_input() {
                    active = false;
                    link.emit_now(Event::NeedMoreInput);
                }
                continue;
            };
            match command {
                Command::Input(input) => {
                    active = true;
                    match self.encode(&input) {
                        Ok(chunk) => link.emit(generation, Event::Output(chunk)),
                        Err(e) => link.emit(generation, Event::Error(e)),
                    }
                }
                Command::Flush(id) => link.emit(generation, Event::Flushed(id)),
                Command::Reset => {
                    self.force_idr = true;
                    active = false;
                }
            }
        }
        self.release();
    }

    fn pixel(&self) -> PixelFormat {
        self.pixel
    }

    fn copy_in(&self, view: &PlaneView<'_>) -> Result<usize, Error> {
        let api = self.session.api;
        let handle = self.session.handle;
        let mut lock = NV_ENC_LOCK_INPUT_BUFFER {
            version: self.session.stamp(NV_ENC_LOCK_INPUT_BUFFER_VER, 1),
            inputBuffer: self.input,
            ..Default::default()
        };
        let status = unsafe { (api.lock_input)(handle, &mut lock) };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncLockInputBuffer", status));
        }
        let pitch = lock.pitch as usize;
        let row_bytes = self.width as usize * bytes_per_sample(self.pixel);
        let base = lock.bufferDataPtr.cast::<u8>();
        let height = self.height as usize;
        unsafe {
            let mut row_at = 0;
            for (n, (data, stride)) in view.planes.iter().enumerate() {
                let rows = if n == 0 { height } else { view.chroma_rows };
                for row in 0..rows {
                    let src = &data[row * stride..row * stride + row_bytes];
                    std::ptr::copy_nonoverlapping(
                        src.as_ptr(),
                        base.add((row_at + row) * pitch),
                        row_bytes,
                    );
                }
                row_at += rows;
            }
            (api.unlock_input)(handle, self.input);
        }
        Ok(pitch)
    }

    fn map_cuda(&self, cuda: &crate::CudaDeviceFrame) -> Result<MappedInput, Error> {
        let api = self.session.api;
        let handle = self.session.handle;
        let mut register = std::mem::MaybeUninit::new(NV_ENC_REGISTER_RESOURCE {
            version: self.session.stamp(NV_ENC_REGISTER_RESOURCE_VER, 5),
            resourceType: NV_ENC_INPUT_RESOURCE_TYPE::NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR,
            width: self.width,
            height: self.height,
            pitch: cuda.pitch as u32,
            resourceToRegister: cuda.device_ptr as usize as *mut c_void,
            bufferUsage: NV_ENC_BUFFER_USAGE::NV_ENC_INPUT_IMAGE,
            ..unsafe { std::mem::zeroed() }
        });
        unsafe {
            std::ptr::addr_of_mut!((*register.as_mut_ptr()).bufferFormat)
                .cast::<u32>()
                .write(self.buffer_format);
        }
        let status = unsafe { (api.register_resource)(handle, register.as_mut_ptr()) };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncRegisterResource", status));
        }
        let registered =
            unsafe { std::ptr::addr_of!((*register.as_ptr()).registeredResource).read() };
        let mut map = std::mem::MaybeUninit::<NV_ENC_MAP_INPUT_RESOURCE>::zeroed();
        unsafe {
            std::ptr::addr_of_mut!((*map.as_mut_ptr()).version)
                .write(self.session.stamp(NV_ENC_MAP_INPUT_RESOURCE_VER, 4));
            std::ptr::addr_of_mut!((*map.as_mut_ptr()).registeredResource).write(registered);
        }
        let status = unsafe { (api.map_input)(handle, map.as_mut_ptr()) };
        if status != NV_ENC_SUCCESS {
            unsafe { (api.unregister_resource)(handle, registered) };
            return Err(nv_error("nvEncMapInputResource", status));
        }
        Ok(MappedInput {
            api,
            session: handle,
            registered,
            input: unsafe { std::ptr::addr_of!((*map.as_ptr()).mappedResource).read() },
        })
    }

    fn encode(&mut self, input: &VideoEncoderInput) -> Result<Chunk, Error> {
        let api = self.session.api;
        let handle = self.session.handle;
        let pitch;
        let mut native_input = None;
        match &input.frame.data {
            FrameData::Cpu { planes, .. } => {
                let view = planes_view(planes, self.width, self.height, self.pixel)
                    .ok_or_else(|| Error::invalid_config("frame planes are too small"))?;
                pitch = self.copy_in(&view)?;
            }
            FrameData::Native(native) => {
                let cuda = native
                    .cuda()
                    .ok_or_else(|| Error::unsupported(crate::Layer::Backend, "native frame"))?;
                cuda_layout(cuda, self.width, self.height, self.pixel())?;
                let mapped = self.map_cuda(cuda)?;
                pitch = cuda.pitch;
                native_input = Some(mapped);
            }
        }

        let mut flags = 0u32;
        if input.key_frame || self.force_idr {
            flags |= NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR as u32
                | NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_OUTPUT_SPSPPS as u32;
        }
        let mut pic = std::mem::MaybeUninit::new(NV_ENC_PIC_PARAMS {
            version: self.session.stamp(NV_ENC_PIC_PARAMS_VER, 7),
            inputWidth: self.width,
            inputHeight: self.height,
            inputPitch: pitch as u32,
            encodePicFlags: flags,
            inputTimeStamp: input.frame.pts_us as u64,
            inputBuffer: native_input
                .as_ref()
                .map_or(self.input, |mapped| mapped.input),
            outputBitstream: self.output,
            pictureStruct: NV_ENC_PIC_STRUCT::NV_ENC_PIC_STRUCT_FRAME,
            ..Default::default()
        });
        unsafe {
            std::ptr::addr_of_mut!((*pic.as_mut_ptr()).bufferFmt)
                .cast::<u32>()
                .write(self.buffer_format);
        }
        let status = unsafe { (api.encode)(handle, pic.as_mut_ptr()) };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncEncodePicture", status));
        }
        self.force_idr = false;

        let mut out = NV_ENC_LOCK_BITSTREAM {
            version: self.session.stamp(NV_ENC_LOCK_BITSTREAM_VER, 2),
            outputBitstream: self.output,
            ..Default::default()
        };
        let status = unsafe { (api.lock_bitstream)(handle, &mut out) };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncLockBitstream", status));
        }
        let data = unsafe {
            std::slice::from_raw_parts(
                out.bitstreamBufferPtr.cast::<u8>(),
                out.bitstreamSizeInBytes as usize,
            )
            .to_vec()
        };
        let key = out.pictureType == NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR;
        let pts = out.outputTimeStamp as i64;
        let temporal_id = out.temporalId;
        unsafe { (api.unlock_bitstream)(handle, self.output) };
        let mut chunk = Chunk::new(data, pts, key);
        chunk.temporal_layer = (self.layers > 1).then_some(temporal_id as u8);
        chunk.duration_us = input.frame.duration_us;
        Ok(chunk)
    }

    fn release(self) {
        let api = self.session.api;
        let _ = self.session.context.bind_to_thread();
        let mut eos = NV_ENC_PIC_PARAMS {
            version: self.session.stamp(NV_ENC_PIC_PARAMS_VER, 7),
            encodePicFlags: NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_EOS as u32,
            ..Default::default()
        };
        unsafe {
            (api.encode)(self.session.handle, &mut eos);
            (api.destroy_input)(self.session.handle, self.input);
            (api.destroy_bitstream)(self.session.handle, self.output);
        }
    }
}
