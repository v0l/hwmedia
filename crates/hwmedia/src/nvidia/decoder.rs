use std::ffi::c_void;
use std::sync::mpsc;
use std::sync::Arc;

use crate::DeviceIdentity;
use crate::{
    ChromaFormat, Chunk, ColorSpace, CudaDeviceFrame, CudaPlane, Error, Event, FlushId, FrameData,
    Instance, Layer, NativeFrame, OutputFormat, OutputPreference, Packaging, PixelFormat, Plane,
    SideData, SubmitError, VideoDecoderConfig, VideoFrame,
};
use cudarc::driver::sys::{cuCtxPopCurrent_v2, cuCtxPushCurrent_v2, CUresult};
use cudarc::driver::CudaContext;
use kodecs_nvenc::cuvid::Api;
use kodecs_nvenc::sys::cuviddec::{
    cudaVideoChromaFormat, cudaVideoCodec, cudaVideoCreateFlags, cudaVideoDeinterlaceMode,
    cudaVideoSurfaceFormat, CUvideodecoder, CUVIDDECODECAPS, CUVIDDECODECREATEINFO, CUVIDPICPARAMS,
    CUVIDPROCPARAMS,
};
use kodecs_nvenc::sys::nvcuvid::{
    CUvideopacketflags, CUvideoparser, CUVIDEOFORMAT, CUVIDPARSERDISPINFO, CUVIDPARSERPARAMS,
    CUVIDSOURCEDATAPACKET,
};

use super::download::{Download, Landed, Request};
use super::layout::{chroma_plane_rows, chroma_planes, pixel_for, row_bytes, total_rows};
use super::probe::{cuvid_chroma, cuvid_codec};
use super::queue::{Command, Link, Taken, Worker};

const INPUT_CAPACITY: usize = 4;
const OUTPUT_CAPACITY: usize = 8;
const CLOCK_RATE: u32 = 1_000_000;
const NATIVE_OUTPUT_SURFACES: u64 = 32;
const PIPELINE_SURFACES: u64 = 4;
const PIPELINE_DEPTH: usize = 2;

struct DecoderHandle {
    api: &'static Api,
    decoder: CUvideodecoder,
    context: Arc<CudaContext>,
}

unsafe impl Send for DecoderHandle {}
unsafe impl Sync for DecoderHandle {}

pub(super) struct ContextScope;

impl ContextScope {
    pub(super) fn enter(context: &CudaContext) -> Self {
        unsafe { cuCtxPushCurrent_v2(context.cu_ctx()) };
        Self
    }
}

impl Drop for ContextScope {
    fn drop(&mut self) {
        let mut popped = std::ptr::null_mut();
        unsafe { cuCtxPopCurrent_v2(&mut popped) };
    }
}

impl Drop for DecoderHandle {
    fn drop(&mut self) {
        let _scope = ContextScope::enter(&self.context);
        unsafe { (self.api.destroy_decoder)(self.decoder) };
    }
}

struct MappedSurface {
    handle: Arc<DecoderHandle>,
    device: u64,
}

impl Drop for MappedSurface {
    fn drop(&mut self) {
        let _scope = ContextScope::enter(&self.handle.context);
        unsafe { (self.handle.api.unmap_video_frame)(self.handle.decoder, self.device) };
    }
}

pub(crate) struct NvDecoder {
    worker: Worker<Chunk, VideoFrame>,
}

pub(crate) fn open(
    api: &'static Api,
    context: Arc<CudaContext>,
    config: VideoDecoderConfig,
) -> Result<Box<NvDecoder>, Error> {
    let codec = cuvid_codec(&config.codec)
        .ok_or_else(|| Error::unsupported(Layer::Backend, "codec has no NVDEC id"))?;
    if config.packaging != Packaging::AnnexB
        && matches!(config.codec, crate::Codec::H264 | crate::Codec::Hevc)
    {
        return Err(Error::unsupported(
            Layer::Backend,
            "NVDEC parses Annex B, length prefixed input is not offered",
        ));
    }
    let deep = config.bit_depth > 8;
    let Some(want) = pixel_for(config.chroma, deep) else {
        return Err(Error::unsupported(
            Layer::Backend,
            "monochrome output is not offered",
        ));
    };
    if let OutputPreference::Cpu(format) = config.output {
        if format != want {
            return Err(Error::unsupported(
                Layer::Backend,
                format!("decoder delivers {want:?}, not {format:?}"),
            ));
        }
    }
    let (ready_tx, ready_rx) = mpsc::channel();
    let worker = Worker::spawn(
        INPUT_CAPACITY,
        OUTPUT_CAPACITY,
        true,
        move |link| match context.bind_to_thread() {
            Ok(()) => {
                let _ = ready_tx.send(Ok(()));
                run(api, context, codec, config, link);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(Error::platform(0, format!("CUDA context: {e:?}"))));
            }
        },
    )?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Box::new(NvDecoder { worker })),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(Error::platform(0, "the NVDEC worker stopped while opening")),
    }
}

impl Instance for NvDecoder {
    type Input = Chunk;
    type Output = VideoFrame;

    fn submit(&mut self, input: Chunk) -> Result<(), SubmitError<Chunk>> {
        self.worker.submit(input, |c| c.key)
    }

    fn poll(&mut self) -> Option<Event<VideoFrame>> {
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

struct Frame {
    width: u32,
    height: u32,
    pixel: PixelFormat,
}

struct Ctx {
    api: &'static Api,
    context: Arc<CudaContext>,
    native: bool,
    handle: Option<Arc<DecoderHandle>>,
    codec: cudaVideoCodec,
    chroma: cudaVideoChromaFormat,
    link: Link<Chunk, VideoFrame>,
    output: OutputPreference,
    generation: u64,
    decoder: CUvideodecoder,
    frame: Option<Frame>,
    identity: DeviceIdentity,
    download: Option<Download>,
    surface_height: u32,
    color: ColorSpace,
    emitted: u64,
    failed: bool,
}

impl Ctx {
    fn fail(&mut self, error: Error) {
        if !self.failed {
            self.failed = true;
            self.link.emit(self.generation, Event::Error(error));
        }
    }

    fn land_oldest(&mut self) -> bool {
        let Some(landed) = self.download.as_mut().and_then(Download::finish_oldest) else {
            return false;
        };
        self.emit_landed(landed);
        true
    }

    fn land_all(&mut self) {
        while self.land_oldest() {}
    }

    fn emit_landed(&mut self, landed: Landed) {
        unsafe { (self.api.unmap_video_frame)(self.decoder, landed.device) };
        match landed.data {
            Ok(data) => {
                self.emitted += 1;
                self.link.emit(
                    self.generation,
                    Event::Output(VideoFrame {
                        width: landed.width,
                        height: landed.height,
                        pts_us: landed.pts_us,
                        duration_us: None,
                        color: self.color,
                        hdr: None,
                        data: FrameData::Cpu {
                            format: landed.pixel,
                            planes: vec![Plane {
                                data,
                                stride: landed.row_bytes,
                            }],
                        },
                    }),
                );
            }
            Err(e) => self.fail(e),
        }
    }

    fn destroy_decoder(&mut self) {
        if !self.decoder.is_null() {
            self.land_all();
        }
        self.download = None;
        self.handle = None;
        self.decoder = std::ptr::null_mut();
    }
}

fn create_refusal(status: u32) -> Error {
    if status == CUresult::CUDA_ERROR_NOT_SUPPORTED as u32 {
        Error::unsupported(Layer::Os, "NVDEC refused the stream format")
    } else if status == CUresult::CUDA_ERROR_OUT_OF_MEMORY as u32 {
        Error::resource_limit("NVDEC has no room for another decoder")
    } else {
        Error::platform(i64::from(status), "cuvidCreateDecoder failed")
    }
}

fn minimum_size(api: &Api, format: &CUVIDEOFORMAT) -> Result<(), Error> {
    let mut caps: CUVIDDECODECAPS = unsafe { std::mem::zeroed() };
    caps.eCodecType = format.codec;
    caps.eChromaFormat = format.chroma_format;
    caps.nBitDepthMinus8 = u32::from(format.bit_depth_luma_minus8);
    let status = unsafe { (api.get_decoder_caps)(&mut caps) };
    if status.0 != 0 || caps.bIsSupported == 0 {
        return Err(Error::unsupported(
            Layer::Os,
            "NVDEC refused the stream format",
        ));
    }
    let (min_width, min_height) = (u32::from(caps.nMinWidth), u32::from(caps.nMinHeight));
    if format.coded_width < min_width || format.coded_height < min_height {
        return Err(Error::unsupported(
            Layer::Os,
            format!(
                "NVDEC decodes {min_width}x{min_height} and larger, the stream is {}x{}",
                format.coded_width, format.coded_height
            ),
        ));
    }
    Ok(())
}

const SURFACE_NV16: u32 = 4;
const SURFACE_P216: u32 = 5;

pub(crate) fn surface_format(pixel: PixelFormat) -> u32 {
    match pixel {
        PixelFormat::Nv12 => cudaVideoSurfaceFormat::cudaVideoSurfaceFormat_NV12 as u32,
        PixelFormat::P010 => cudaVideoSurfaceFormat::cudaVideoSurfaceFormat_P016 as u32,
        PixelFormat::I444 => cudaVideoSurfaceFormat::cudaVideoSurfaceFormat_YUV444 as u32,
        PixelFormat::Nv16 => SURFACE_NV16,
        PixelFormat::P210 => SURFACE_P216,
        _ => cudaVideoSurfaceFormat::cudaVideoSurfaceFormat_YUV444_16Bit as u32,
    }
}

unsafe extern "C" fn on_sequence(user: *mut c_void, format: *mut CUVIDEOFORMAT) -> i32 {
    let ctx = unsafe { &mut *user.cast::<Ctx>() };
    let format = unsafe { &*format };
    let ten_bit = format.bit_depth_luma_minus8 > 0;
    let surfaces = u64::from(format.min_num_decode_surfaces).max(1) + 2;
    let Some(pixel) = pixel_for(
        match format.chroma_format {
            cudaVideoChromaFormat::cudaVideoChromaFormat_444 => ChromaFormat::Yuv444,
            cudaVideoChromaFormat::cudaVideoChromaFormat_420 => ChromaFormat::Yuv420,
            cudaVideoChromaFormat::cudaVideoChromaFormat_422 => ChromaFormat::Yuv422,
            _ => ChromaFormat::Mono,
        },
        ten_bit,
    ) else {
        ctx.fail(Error::unsupported(
            Layer::Backend,
            "monochrome streams are not decoded",
        ));
        return 0;
    };
    if format.chroma_format != ctx.chroma {
        ctx.fail(Error::unsupported(
            Layer::Backend,
            "the stream chroma format is not the one the decoder was opened for",
        ));
        return 0;
    }
    let depth = format.bit_depth_luma_minus8 + 8;
    let refusal = match ctx.output {
        OutputPreference::Cpu(wanted) if wanted != pixel => Some(Error::unsupported(
            Layer::Backend,
            format!("a {depth} bit stream is delivered as {pixel:?}, not {wanted:?}"),
        )),
        _ => minimum_size(ctx.api, format).err(),
    };
    if let Some(e) = refusal {
        ctx.fail(e);
        return 0;
    }
    let width = (format.display_area.right - format.display_area.left).max(0) as u32;
    let height = (format.display_area.bottom - format.display_area.top).max(0) as u32;
    let (width, height) = if width == 0 || height == 0 {
        (format.coded_width, format.coded_height)
    } else {
        (width, height)
    };
    let (target_width, target_height) = (width.next_multiple_of(2), height.next_multiple_of(2));
    ctx.destroy_decoder();
    let mut create = std::mem::MaybeUninit::<CUVIDDECODECREATEINFO>::zeroed();
    let info = unsafe { &mut *create.as_mut_ptr() };
    info.ulWidth = u64::from(format.coded_width);
    info.ulHeight = u64::from(format.coded_height);
    info.ulNumDecodeSurfaces = surfaces;
    info.CodecType = ctx.codec;
    info.ChromaFormat = format.chroma_format;
    info.ulCreationFlags = cudaVideoCreateFlags::cudaVideoCreate_PreferCUVID as u64;
    info.bitDepthMinus8 = u64::from(format.bit_depth_luma_minus8);
    info.ulMaxWidth = info.ulWidth;
    info.ulMaxHeight = info.ulHeight;
    info.display_area.left = format.display_area.left as i16;
    info.display_area.top = format.display_area.top as i16;
    info.display_area.right = (format.display_area.left + target_width as i32) as i16;
    info.display_area.bottom = (format.display_area.top + target_height as i32) as i16;
    info.DeinterlaceMode = cudaVideoDeinterlaceMode::cudaVideoDeinterlaceMode_Weave;
    info.ulTargetWidth = u64::from(target_width);
    info.ulTargetHeight = u64::from(target_height);
    info.ulNumOutputSurfaces = if ctx.native {
        NATIVE_OUTPUT_SURFACES
    } else {
        PIPELINE_SURFACES
    };
    unsafe {
        std::ptr::addr_of_mut!((*create.as_mut_ptr()).OutputFormat)
            .cast::<u32>()
            .write(surface_format(pixel));
    }
    let status = unsafe { (ctx.api.create_decoder)(&mut ctx.decoder, create.as_mut_ptr()) };
    if status.0 != 0 {
        ctx.decoder = std::ptr::null_mut();
        ctx.fail(create_refusal(status.0));
        return 0;
    }
    ctx.handle = Some(Arc::new(DecoderHandle {
        api: ctx.api,
        decoder: ctx.decoder,
        context: ctx.context.clone(),
    }));
    ctx.surface_height = target_height;
    ctx.frame = Some(Frame {
        width,
        height,
        pixel,
    });
    if !ctx.native {
        let row_bytes = row_bytes(pixel, width);
        let rows = total_rows(pixel, height as usize);
        match Download::new(&ctx.context, row_bytes * rows) {
            Ok(download) => ctx.download = Some(download),
            Err(e) => {
                ctx.fail(e);
                return 0;
            }
        }
    }
    ctx.link.emit(
        ctx.generation,
        Event::FormatChanged(OutputFormat::Video {
            width,
            height,
            color: ctx.color,
        }),
    );
    surfaces as i32
}

unsafe extern "C" fn on_decode(user: *mut c_void, pic: *mut CUVIDPICPARAMS) -> i32 {
    let ctx = unsafe { &mut *user.cast::<Ctx>() };
    if ctx.decoder.is_null() {
        return 0;
    }
    let status = unsafe { (ctx.api.decode_picture)(ctx.decoder, pic) };
    if status.0 != 0 {
        ctx.fail(Error::platform(
            i64::from(status.0),
            "cuvidDecodePicture failed",
        ));
        return 0;
    }
    1
}

unsafe extern "C" fn on_display(user: *mut c_void, disp: *mut CUVIDPARSERDISPINFO) -> i32 {
    let ctx = unsafe { &mut *user.cast::<Ctx>() };
    if disp.is_null() {
        return 1;
    }
    let disp = unsafe { &*disp };
    if ctx.decoder.is_null() || !ctx.link.current(ctx.generation) {
        return 1;
    }
    match read_frame(ctx, disp) {
        Ok(Some(frame)) => {
            ctx.emitted += 1;
            ctx.link.emit(ctx.generation, Event::Output(frame));
            1
        }
        Ok(None) => 1,
        Err(e) => {
            ctx.fail(e);
            0
        }
    }
}

fn read_frame(ctx: &mut Ctx, disp: &CUVIDPARSERDISPINFO) -> Result<Option<VideoFrame>, Error> {
    let frame = ctx
        .frame
        .as_ref()
        .ok_or_else(|| Error::invalid_state("a picture came before the sequence header"))?;
    let (width, height, pixel) = (frame.width, frame.height, frame.pixel);
    let mut params: CUVIDPROCPARAMS = unsafe { std::mem::zeroed() };
    params.progressive_frame = disp.progressive_frame;
    params.top_field_first = disp.top_field_first;
    let mut device = 0u64;
    let mut pitch = 0u32;
    let status = unsafe {
        (ctx.api.map_video_frame)(
            ctx.decoder,
            disp.picture_index,
            &mut device,
            &mut pitch,
            &mut params,
        )
    };
    if status.0 != 0 {
        return Err(Error::platform(
            i64::from(status.0),
            "cuvidMapVideoFrame64 failed",
        ));
    }
    let row_bytes = row_bytes(pixel, width);
    if ctx.native {
        let handle = ctx
            .handle
            .clone()
            .ok_or_else(|| Error::invalid_state("a picture came without a decoder"))?;
        let chroma_rows = chroma_plane_rows(pixel, height as usize);
        let mut planes = vec![CudaPlane {
            offset: 0,
            width_bytes: row_bytes,
            rows: height as usize,
        }];
        for plane in 1..=chroma_planes(pixel) {
            planes.push(CudaPlane {
                offset: pitch as usize * ctx.surface_height as usize * plane,
                width_bytes: row_bytes,
                rows: chroma_rows,
            });
        }
        let surface = MappedSurface { handle, device };
        let device_frame =
            CudaDeviceFrame::new(device, pitch as usize, pixel, planes, Box::new(surface));
        return Ok(Some(VideoFrame {
            width,
            height,
            pts_us: disp.timestamp,
            duration_us: None,
            color: ctx.color,
            hdr: None,
            data: FrameData::Native(
                NativeFrame::cuda_device(device_frame).on_device(ctx.identity.clone()),
            ),
        }));
    }
    let Some(download) = ctx.download.as_mut() else {
        unsafe { (ctx.api.unmap_video_frame)(ctx.decoder, device) };
        return Err(Error::invalid_state("no download ring for this stream"));
    };
    let chroma_rows = chroma_plane_rows(pixel, height as usize);
    let request = Request {
        device,
        pitch: pitch as usize,
        chroma_offset: u64::from(pitch) * u64::from(ctx.surface_height),
        row_bytes,
        luma_rows: height as usize,
        chroma_rows,
        chroma_planes: chroma_planes(pixel),
        pts_us: disp.timestamp,
        width,
        height,
        pixel,
    };
    if row_bytes * total_rows(pixel, height as usize) > download.frame_bytes() {
        unsafe { (ctx.api.unmap_video_frame)(ctx.decoder, device) };
        return Err(Error::invalid_state("a frame is larger than the ring"));
    }
    if ctx.download.as_ref().is_some_and(Download::is_full) {
        ctx.land_oldest();
    }
    if let Some(download) = ctx.download.as_mut() {
        download.queue(request)?;
    }
    while ctx
        .download
        .as_ref()
        .is_some_and(|d| d.pending() > PIPELINE_DEPTH)
    {
        if !ctx.land_oldest() {
            break;
        }
    }
    Ok(None)
}

struct Pipeline {
    ctx: Box<Ctx>,
    parser: CUvideoparser,
}

impl Pipeline {
    fn new(
        api: &'static Api,
        context: &Arc<CudaContext>,
        codec: cudaVideoCodec,
        chroma: cudaVideoChromaFormat,
        output: OutputPreference,
        link: &Link<Chunk, VideoFrame>,
        color: ColorSpace,
    ) -> Result<Self, Error> {
        let mut ctx = Box::new(Ctx {
            api,
            context: context.clone(),
            native: output == OutputPreference::Native,
            output,
            handle: None,
            codec,
            chroma,
            link: link.clone(),
            generation: 0,
            decoder: std::ptr::null_mut(),
            frame: None,
            identity: super::identity::identity_of(context),
            download: None,
            surface_height: 0,
            color,
            emitted: 0,
            failed: false,
        });
        let mut params: CUVIDPARSERPARAMS = unsafe { std::mem::zeroed() };
        params.CodecType = codec;
        params.ulMaxNumDecodeSurfaces = 1;
        params.ulClockRate = CLOCK_RATE;
        params.ulMaxDisplayDelay = 0;
        params.pUserData = (&mut *ctx as *mut Ctx).cast();
        params.pfnSequenceCallback = Some(on_sequence);
        params.pfnDecodePicture = Some(on_decode);
        params.pfnDisplayPicture = Some(on_display);
        let mut parser = std::ptr::null_mut();
        let status = unsafe { (api.create_video_parser)(&mut parser, &mut params) };
        if status.0 != 0 {
            return Err(Error::platform(
                i64::from(status.0),
                "cuvidCreateVideoParser failed",
            ));
        }
        Ok(Self { ctx, parser })
    }

    fn feed(&mut self, data: &[u8], pts: i64, flags: u32) -> Result<(), Error> {
        let mut packet: CUVIDSOURCEDATAPACKET = unsafe { std::mem::zeroed() };
        packet.flags = u64::from(flags);
        packet.payload_size = data.len() as u64;
        packet.payload = if data.is_empty() {
            std::ptr::null()
        } else {
            data.as_ptr()
        };
        packet.timestamp = pts;
        let status = unsafe { (self.ctx.api.parse_video_data)(self.parser, &mut packet) };
        if self.ctx.failed {
            return Ok(());
        }
        if status.0 != 0 {
            return Err(Error::platform(
                i64::from(status.0),
                "cuvidParseVideoData failed",
            ));
        }
        Ok(())
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        unsafe { (self.ctx.api.destroy_video_parser)(self.parser) };
        self.ctx.destroy_decoder();
    }
}

fn start_code_prefixed(set: &[u8]) -> Vec<u8> {
    if set.starts_with(&[0, 0, 1]) || set.starts_with(&[0, 0, 0, 1]) {
        set.to_vec()
    } else {
        let mut out = vec![0, 0, 0, 1];
        out.extend_from_slice(set);
        out
    }
}

fn config_headers(config: &VideoDecoderConfig) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for side in &config.side_data {
        match side {
            SideData::ParameterSets(sets) => {
                out.push(sets.iter().flat_map(|s| start_code_prefixed(s)).collect())
            }
            SideData::SequenceHeader(header) => out.push(header.clone()),
            _ => {}
        }
    }
    out
}

fn odd_vp8_size(codec: cudaVideoCodec, frame: &[u8]) -> Option<Error> {
    let &[tag, _, _, 0x9d, 0x01, 0x2a, w0, w1, h0, h1, ..] = frame else {
        return None;
    };
    if codec != cudaVideoCodec::cudaVideoCodec_VP8 || tag & 1 != 0 {
        return None;
    }
    let width = u16::from_le_bytes([w0, w1]) & 0x3fff;
    let height = u16::from_le_bytes([h0, h1]) & 0x3fff;
    (width % 2 != 0 || height % 2 != 0).then(|| {
        Error::unsupported(
            Layer::Os,
            format!("NVDEC decodes VP8 in even sizes only, the stream is {width}x{height}"),
        )
    })
}

fn run(
    api: &'static Api,
    context: Arc<CudaContext>,
    codec: cudaVideoCodec,
    config: VideoDecoderConfig,
    link: Link<Chunk, VideoFrame>,
) {
    let chroma = cuvid_chroma(config.chroma);
    let headers = config_headers(&config);
    let mut pipeline: Option<Pipeline> = None;
    let mut submitted = 0u64;
    let mut failed = false;
    let mut active = false;
    while let Some(taken) = link.take(!active) {
        let Some(Taken {
            command,
            generation,
        }) = taken
        else {
            if active && !link.has_input() {
                active = false;
                let drained = pipeline.as_ref().is_none_or(|p| p.ctx.emitted >= submitted);
                if drained {
                    link.emit_now(Event::NeedMoreInput);
                }
            }
            continue;
        };
        match command {
            Command::Reset => {
                pipeline = None;
                submitted = 0;
                failed = false;
                active = false;
            }
            Command::Flush(id) => {
                if let Some(p) = pipeline.as_mut() {
                    p.ctx.generation = generation;
                    let _ = p.feed(&[], 0, CUvideopacketflags::CUVID_PKT_ENDOFSTREAM as u32);
                    p.ctx.land_all();
                }
                submitted = 0;
                active = false;
                link.emit(generation, Event::Flushed(id));
            }
            Command::Input(chunk) => {
                if failed {
                    continue;
                }
                active = true;
                if pipeline.is_none() {
                    match Pipeline::new(
                        api,
                        &context,
                        codec,
                        chroma,
                        config.output,
                        &link,
                        config.color,
                    ) {
                        Ok(mut p) => {
                            p.ctx.generation = generation;
                            for header in &headers {
                                let _ = p.feed(header, chunk.pts_us, 0);
                            }
                            pipeline = Some(p);
                        }
                        Err(e) => {
                            failed = true;
                            link.emit(generation, Event::Error(e));
                            continue;
                        }
                    }
                }
                let p = pipeline.as_mut().expect("pipeline was just made");
                p.ctx.generation = generation;
                if let Some(e) = odd_vp8_size(codec, &chunk.data) {
                    failed = true;
                    link.emit(generation, Event::Error(e));
                    continue;
                }
                submitted += 1;
                let flags = CUvideopacketflags::CUVID_PKT_TIMESTAMP as u32;
                if let Err(e) = p.feed(&chunk.data, chunk.pts_us, flags) {
                    failed = true;
                    link.emit(generation, Event::Error(e));
                }
                if p.ctx.failed {
                    failed = true;
                }
                if !link.has_input() {
                    p.ctx.land_all();
                }
            }
        }
    }
    drop(pipeline);
    drop(context);
}

#[cfg(test)]
mod refusal_tests {
    use super::*;

    #[test]
    fn a_full_decoder_is_a_resource_limit() {
        let kind = |status: CUresult| create_refusal(status as u32).kind;
        assert_eq!(
            kind(CUresult::CUDA_ERROR_OUT_OF_MEMORY),
            crate::ErrorKind::ResourceLimit
        );
        assert_eq!(
            kind(CUresult::CUDA_ERROR_NOT_SUPPORTED),
            crate::ErrorKind::Unsupported
        );
    }
}
