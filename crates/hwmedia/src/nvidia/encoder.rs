use std::ffi::c_void;
use std::sync::mpsc;
use std::sync::Arc;

use crate::{
    Chunk, Codec, Error, Event, FlushId, FrameData, Instance, Packaging, PixelFormat, RateControl,
    SubmitError, VideoEncoderConfig, VideoEncoderInput,
};
use cudarc::driver::CudaContext;
use kodecs_nvenc::sys::nvEncodeAPI::{
    NVENC_INFINITE_GOPLENGTH, NV_ENC_BUFFER_FORMAT, NV_ENC_BUFFER_USAGE,
    NV_ENC_CODEC_PROFILE_AUTOSELECT_GUID, NV_ENC_CONFIG_VER, NV_ENC_CREATE_BITSTREAM_BUFFER,
    NV_ENC_CREATE_BITSTREAM_BUFFER_VER, NV_ENC_CREATE_INPUT_BUFFER, NV_ENC_CREATE_INPUT_BUFFER_VER,
    NV_ENC_INITIALIZE_PARAMS, NV_ENC_INITIALIZE_PARAMS_VER, NV_ENC_INPUT_RESOURCE_TYPE,
    NV_ENC_LOCK_BITSTREAM, NV_ENC_LOCK_BITSTREAM_VER, NV_ENC_LOCK_INPUT_BUFFER,
    NV_ENC_LOCK_INPUT_BUFFER_VER, NV_ENC_MAP_INPUT_RESOURCE, NV_ENC_MAP_INPUT_RESOURCE_VER,
    NV_ENC_PARAMS_RC_MODE, NV_ENC_PIC_FLAGS, NV_ENC_PIC_PARAMS, NV_ENC_PIC_PARAMS_VER,
    NV_ENC_PIC_STRUCT, NV_ENC_PIC_TYPE, NV_ENC_PRESET_CONFIG, NV_ENC_PRESET_CONFIG_VER,
    NV_ENC_PRESET_P1_GUID, NV_ENC_REGISTER_RESOURCE, NV_ENC_REGISTER_RESOURCE_VER,
    NV_ENC_TUNING_INFO,
};

use super::encode_api::{EncodeApi, Session, NV_ENC_SUCCESS};
use super::probe::{codec_guid, profile_guid};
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
    let pixel = if config.bit_depth > 8 {
        PixelFormat::P010
    } else {
        PixelFormat::Nv12
    };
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
            let bytes = if pixel == PixelFormat::P010 { 2 } else { 1 };
            if planes_view(planes, width, height, bytes).is_some() {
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
    cuda_layout(cuda, width, height, pixel).map(|_| ())
}

fn cuda_layout(
    cuda: &crate::CudaDeviceFrame,
    width: u32,
    height: u32,
    pixel: PixelFormat,
) -> Result<u32, Error> {
    let layer = crate::Layer::Backend;
    let bytes = if pixel == PixelFormat::P010 { 2 } else { 1 };
    let [luma, chroma] = cuda.planes.as_slice() else {
        return Err(Error::unsupported(
            layer,
            "a CUDA frame needs a luma and a chroma plane",
        ));
    };
    if luma.offset != 0 || cuda.pitch < width as usize * bytes || cuda.pitch == 0 {
        return Err(Error::invalid_config(
            "the CUDA frame pitch is smaller than a row",
        ));
    }
    if chroma.offset != cuda.pitch * height as usize {
        return Err(Error::unsupported(
            layer,
            "NVENC reads chroma at pitch times height, and this CUDA frame lays chroma out elsewhere",
        ));
    }
    Ok(height)
}

struct PlaneView<'a> {
    luma: &'a [u8],
    luma_stride: usize,
    chroma: &'a [u8],
    chroma_stride: usize,
}

fn planes_view(
    planes: &[crate::Plane],
    width: u32,
    height: u32,
    bytes: usize,
) -> Option<PlaneView<'_>> {
    let (w, h) = (width as usize, height as usize);
    let chroma_rows = h.div_ceil(2);
    let row_bytes = w * bytes;
    match planes {
        [single] => {
            let luma_len = single.stride * h;
            let total = luma_len + single.stride * chroma_rows;
            if single.stride < row_bytes || single.data.len() < total {
                return None;
            }
            Some(PlaneView {
                luma: &single.data[..luma_len],
                luma_stride: single.stride,
                chroma: &single.data[luma_len..total],
                chroma_stride: single.stride,
            })
        }
        [luma, chroma] => {
            if luma.stride < row_bytes
                || chroma.stride < row_bytes
                || luma.data.len() < luma.stride * h
                || chroma.data.len() < chroma.stride * chroma_rows
            {
                return None;
            }
            Some(PlaneView {
                luma: &luma.data,
                luma_stride: luma.stride,
                chroma: &chroma.data,
                chroma_stride: chroma.stride,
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

struct Engine {
    session: Session,
    input: *mut c_void,
    output: *mut c_void,
    width: u32,
    height: u32,
    bytes: usize,
    buffer_format: NV_ENC_BUFFER_FORMAT,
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
        let session = Session::open(api, context).map_err(|e| Error::platform(0, e))?;
        let ten_bit = config.bit_depth > 8;
        let buffer_format = if ten_bit {
            NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_YUV420_10BIT
        } else {
            NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12
        };
        let codec_guid = codec_guid(&config.codec)
            .ok_or_else(|| Error::unsupported(crate::Layer::Backend, "codec has no NVENC id"))?;
        let tuning = NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY;
        let mut preset = NV_ENC_PRESET_CONFIG {
            version: NV_ENC_PRESET_CONFIG_VER,
            ..Default::default()
        };
        preset.presetCfg.version = NV_ENC_CONFIG_VER;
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
        cfg.version = NV_ENC_CONFIG_VER;
        cfg.profileGUID = match config.profile {
            Some(p) => profile_guid(&config.codec, p).ok_or_else(|| {
                Error::unsupported(
                    crate::Layer::Capability,
                    format!("profile {p} is not known"),
                )
            })?,
            None if ten_bit && config.codec == Codec::Hevc => {
                profile_guid(&config.codec, 2).expect("main10 is known")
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
            RateControl::Vbr | RateControl::ConstantQuality => {
                NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_VBR
            }
        };
        rc.averageBitRate = config.bitrate_bps;
        rc.maxBitRate = config.bitrate_bps;
        rc.vbvBufferSize = (config.bitrate_bps / fps).max(1);
        rc.vbvInitialDelay = rc.vbvBufferSize;
        rc.set_enableLookahead(0);
        rc.set_enableExtLookahead(0);
        if config.rate_control == RateControl::ConstantQuality {
            rc.targetQuality = TARGET_QUALITY;
            rc.averageBitRate = 0;
        }
        let layers = u32::from(config.temporal_layers.max(1));
        unsafe {
            match config.codec {
                Codec::H264 => {
                    let c = &mut cfg.encodeCodecConfig.h264Config;
                    c.set_repeatSPSPPS(1);
                    c.idrPeriod = cfg.gopLength;
                    if layers > 1 {
                        c.set_enableTemporalSVC(1);
                        c.numTemporalLayers = layers;
                        c.maxTemporalLayers = layers;
                    }
                }
                Codec::Hevc => {
                    let c = &mut cfg.encodeCodecConfig.hevcConfig;
                    c.set_repeatSPSPPS(1);
                    c.idrPeriod = cfg.gopLength;
                    c.maxTemporalLayersMinus1 = layers - 1;
                    c.set_chromaFormatIDC(1);
                    if ten_bit {
                        c.set_pixelBitDepthMinus8(2);
                    }
                }
                Codec::Av1 => {
                    let c = &mut cfg.encodeCodecConfig.av1Config;
                    c.set_repeatSeqHdr(1);
                    c.idrPeriod = cfg.gopLength;
                    c.maxTemporalLayersMinus1 = layers - 1;
                    c.set_chromaFormatIDC(1);
                    if ten_bit {
                        c.set_inputPixelBitDepthMinus8(2);
                        c.set_pixelBitDepthMinus8(2);
                    }
                }
                _ => {}
            }
        }
        let mut init = NV_ENC_INITIALIZE_PARAMS {
            version: NV_ENC_INITIALIZE_PARAMS_VER,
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
            bufferFormat: buffer_format,
            encodeConfig: &mut *cfg,
            ..Default::default()
        };
        let status = unsafe { (api.initialize)(session.handle, &mut init) };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncInitializeEncoder", status));
        }

        let mut input_params = NV_ENC_CREATE_INPUT_BUFFER {
            version: NV_ENC_CREATE_INPUT_BUFFER_VER,
            width: config.width,
            height: config.height,
            bufferFmt: buffer_format,
            ..Default::default()
        };
        let status = unsafe { (api.create_input)(session.handle, &mut input_params) };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncCreateInputBuffer", status));
        }
        let mut output_params = NV_ENC_CREATE_BITSTREAM_BUFFER {
            version: NV_ENC_CREATE_BITSTREAM_BUFFER_VER,
            ..Default::default()
        };
        let status = unsafe { (api.create_bitstream)(session.handle, &mut output_params) };
        if status != NV_ENC_SUCCESS {
            unsafe { (api.destroy_input)(session.handle, input_params.inputBuffer) };
            return Err(nv_error("nvEncCreateBitstreamBuffer", status));
        }
        Ok(Self {
            session,
            input: input_params.inputBuffer,
            output: output_params.bitstreamBuffer,
            width: config.width,
            height: config.height,
            bytes: if ten_bit { 2 } else { 1 },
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
        if self.bytes == 2 {
            PixelFormat::P010
        } else {
            PixelFormat::Nv12
        }
    }

    fn copy_in(&self, view: &PlaneView<'_>) -> Result<usize, Error> {
        let api = self.session.api;
        let handle = self.session.handle;
        let mut lock = NV_ENC_LOCK_INPUT_BUFFER {
            version: NV_ENC_LOCK_INPUT_BUFFER_VER,
            inputBuffer: self.input,
            ..Default::default()
        };
        let status = unsafe { (api.lock_input)(handle, &mut lock) };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncLockInputBuffer", status));
        }
        let pitch = lock.pitch as usize;
        let row_bytes = self.width as usize * self.bytes;
        let base = lock.bufferDataPtr.cast::<u8>();
        let height = self.height as usize;
        unsafe {
            for row in 0..height {
                let src = &view.luma[row * view.luma_stride..row * view.luma_stride + row_bytes];
                std::ptr::copy_nonoverlapping(src.as_ptr(), base.add(row * pitch), row_bytes);
            }
            for row in 0..height.div_ceil(2) {
                let src =
                    &view.chroma[row * view.chroma_stride..row * view.chroma_stride + row_bytes];
                std::ptr::copy_nonoverlapping(
                    src.as_ptr(),
                    base.add((height + row) * pitch),
                    row_bytes,
                );
            }
            (api.unlock_input)(handle, self.input);
        }
        Ok(pitch)
    }

    fn map_cuda(&self, cuda: &crate::CudaDeviceFrame, rows: u32) -> Result<MappedInput, Error> {
        let api = self.session.api;
        let handle = self.session.handle;
        let mut register = NV_ENC_REGISTER_RESOURCE {
            version: NV_ENC_REGISTER_RESOURCE_VER,
            resourceType: NV_ENC_INPUT_RESOURCE_TYPE::NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR,
            width: self.width,
            height: rows,
            pitch: cuda.pitch as u32,
            resourceToRegister: cuda.device_ptr as usize as *mut c_void,
            bufferFormat: self.buffer_format,
            bufferUsage: NV_ENC_BUFFER_USAGE::NV_ENC_INPUT_IMAGE,
            ..unsafe { std::mem::zeroed() }
        };
        let status = unsafe { (api.register_resource)(handle, &mut register) };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncRegisterResource", status));
        }
        let mut map = NV_ENC_MAP_INPUT_RESOURCE {
            version: NV_ENC_MAP_INPUT_RESOURCE_VER,
            registeredResource: register.registeredResource,
            ..unsafe { std::mem::zeroed() }
        };
        let status = unsafe { (api.map_input)(handle, &mut map) };
        if status != NV_ENC_SUCCESS {
            unsafe { (api.unregister_resource)(handle, register.registeredResource) };
            return Err(nv_error("nvEncMapInputResource", status));
        }
        Ok(MappedInput {
            api,
            session: handle,
            registered: register.registeredResource,
            input: map.mappedResource,
        })
    }

    fn encode(&mut self, input: &VideoEncoderInput) -> Result<Chunk, Error> {
        let api = self.session.api;
        let handle = self.session.handle;
        let pitch;
        let mut native_input = None;
        match &input.frame.data {
            FrameData::Cpu { planes, .. } => {
                let view = planes_view(planes, self.width, self.height, self.bytes)
                    .ok_or_else(|| Error::invalid_config("frame planes are too small"))?;
                pitch = self.copy_in(&view)?;
            }
            FrameData::Native(native) => {
                let cuda = native
                    .cuda()
                    .ok_or_else(|| Error::unsupported(crate::Layer::Backend, "native frame"))?;
                let rows = cuda_layout(cuda, self.width, self.height, self.pixel())?;
                let mapped = self.map_cuda(cuda, rows)?;
                pitch = cuda.pitch;
                native_input = Some(mapped);
            }
        }

        let mut flags = 0u32;
        if input.key_frame || self.force_idr {
            flags |= NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR as u32
                | NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_OUTPUT_SPSPPS as u32;
        }
        let mut pic = NV_ENC_PIC_PARAMS {
            version: NV_ENC_PIC_PARAMS_VER,
            inputWidth: self.width,
            inputHeight: self.height,
            inputPitch: pitch as u32,
            encodePicFlags: flags,
            inputTimeStamp: input.frame.pts_us as u64,
            inputBuffer: native_input
                .as_ref()
                .map_or(self.input, |mapped| mapped.input),
            outputBitstream: self.output,
            bufferFmt: self.buffer_format,
            pictureStruct: NV_ENC_PIC_STRUCT::NV_ENC_PIC_STRUCT_FRAME,
            ..Default::default()
        };
        let status = unsafe { (api.encode)(handle, &mut pic) };
        if status != NV_ENC_SUCCESS {
            return Err(nv_error("nvEncEncodePicture", status));
        }
        self.force_idr = false;

        let mut out = NV_ENC_LOCK_BITSTREAM {
            version: NV_ENC_LOCK_BITSTREAM_VER,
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
        unsafe { (api.unlock_bitstream)(handle, self.output) };
        let mut chunk = Chunk::new(data, pts, key);
        chunk.duration_us = input.frame.duration_us;
        Ok(chunk)
    }

    fn release(self) {
        let api = self.session.api;
        let _ = self.session.context.bind_to_thread();
        let mut eos = NV_ENC_PIC_PARAMS {
            version: NV_ENC_PIC_PARAMS_VER,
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
