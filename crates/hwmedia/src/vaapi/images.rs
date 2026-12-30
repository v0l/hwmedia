use std::collections::VecDeque;
use std::sync::Arc;

use yuv::{
    BufferStoreMut, YuvBiPlanarImage, YuvBiPlanarImageMut, YuvChromaSubsampling, YuvConversionMode,
    YuvGrayImage, YuvPlanarImage, YuvRange, YuvStandardMatrix,
};

use crate::convert::premultiply;
use crate::parse::jpeg::{self, Picture, Sampling};
use crate::{
    Chunk, ColorSpace, Error, Event, FlushId, FrameData, ImageData, ImageDecoderConfig,
    ImageEncoderConfig, Instance, Layer, Matrix, OutputPreference, PixelFormat, Plane, Primaries,
    Range, Result, SubmitError, Transfer,
};

use super::caps::{
    ENTRYPOINT_ENC_PICTURE, ENTRYPOINT_VLD, PROFILE_JPEG_BASELINE, RT_YUV400, RT_YUV411, RT_YUV420,
    RT_YUV422, RT_YUV444,
};
use super::encoder::read_coded;
use super::ffi::*;
use super::probe::Device;
use super::structs::*;
use super::va::{check, Config, Context, MappedImage, Surface, SurfaceFormat, SurfacePool, NV12};

const OUTPUT_CAP: usize = 8;

type Work<I, O> = Box<dyn FnMut(&I) -> Result<O> + Send>;

pub struct ImageInstance<I, O> {
    work: Work<I, O>,
    events: VecDeque<Event<O>>,
    outputs: usize,
    next_flush: u64,
    failed: Option<Error>,
    closed: bool,
}

impl<I, O> ImageInstance<I, O> {
    fn new(work: Work<I, O>) -> Self {
        Self {
            work,
            events: VecDeque::new(),
            outputs: 0,
            next_flush: 0,
            failed: None,
            closed: false,
        }
    }

    fn open(&self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the image instance is closed"));
        }
        Ok(())
    }
}

impl<I: Send, O: Send> Instance for ImageInstance<I, O> {
    type Input = I;
    type Output = O;

    fn submit(&mut self, input: I) -> std::result::Result<(), SubmitError<I>> {
        if let Err(e) = self.open() {
            return Err(SubmitError::Failed(e, input));
        }
        if let Some(e) = &self.failed {
            return Err(SubmitError::Failed(e.clone(), input));
        }
        if self.outputs >= OUTPUT_CAP {
            return Err(SubmitError::Full(input));
        }
        match (self.work)(&input) {
            Ok(output) => {
                self.outputs += 1;
                self.events.push_back(Event::Output(output));
            }
            Err(e) => {
                self.failed = Some(e.clone());
                self.events.push_back(Event::Error(e));
            }
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<O>> {
        let event = self.events.pop_front()?;
        if matches!(event, Event::Output(_)) {
            self.outputs -= 1;
        }
        Some(event)
    }

    fn flush(&mut self) -> Result<FlushId> {
        self.open()?;
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        self.events.push_back(Event::Flushed(id));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        self.open()?;
        self.events.clear();
        self.outputs = 0;
        self.failed = None;
        Ok(())
    }

    fn close(&mut self) {
        self.closed = true;
        self.events.clear();
        self.outputs = 0;
    }
}

const fn surface(rt: u32, fourcc: u32, bits_per_pixel: u32) -> SurfaceFormat {
    SurfaceFormat {
        rt,
        fourcc,
        bits_per_pixel,
        bytes_per_sample: 1,
        pixel: PixelFormat::Nv12,
    }
}

fn decode_surfaces(sampling: Sampling) -> Vec<SurfaceFormat> {
    match sampling {
        Sampling::Gray => vec![surface(RT_YUV400, FOURCC_Y800, 8)],
        Sampling::Yuv420 => vec![
            NV12,
            surface(RT_YUV420, FOURCC_IMC3, 12),
            surface(RT_YUV420, FOURCC_I420, 12),
        ],
        Sampling::Yuv422 => vec![
            surface(RT_YUV422, FOURCC_422H, 16),
            surface(RT_YUV422, FOURCC_YUY2, 16),
        ],
        Sampling::Yuv440 => vec![surface(RT_YUV422, FOURCC_422V, 16)],
        Sampling::Yuv444 => vec![surface(RT_YUV444, FOURCC_444P, 24)],
        Sampling::Yuv411 => vec![surface(RT_YUV411, FOURCC_411P, 12)],
    }
}

struct Planes {
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    chroma: (usize, usize),
}

fn copy_plane(
    bytes: &[u8],
    offset: usize,
    pitch: usize,
    (width, height): (usize, usize),
    step: usize,
) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(width * height);
    for row in 0..height {
        let start = offset + row * pitch;
        let line = bytes
            .get(start..start + (width - 1) * step + 1)
            .ok_or_else(|| Error::platform(-1, "the VA image is smaller than its picture"))?;
        out.extend(line.iter().step_by(step));
    }
    Ok(out)
}

fn planes_of(
    image: &MappedImage,
    sampling: Sampling,
    width: usize,
    height: usize,
) -> Result<Planes> {
    let (sx, sy) = sampling.chroma_step();
    let chroma = (width.div_ceil(sx), height.div_ceil(sy));
    let bytes = image.bytes();
    let pitch = image.image.pitches.map(|p| p as usize);
    let at = image.image.offsets.map(|o| o as usize);
    let size = (width, height);
    if image.image.format.fourcc == FOURCC_YUY2 {
        return Ok(Planes {
            y: copy_plane(bytes, at[0], pitch[0], size, 2)?,
            u: copy_plane(bytes, at[0] + 1, pitch[0], chroma, 4)?,
            v: copy_plane(bytes, at[0] + 3, pitch[0], chroma, 4)?,
            chroma,
        });
    }
    let y = copy_plane(bytes, at[0], pitch[0], size, 1)?;
    let (u, v) = match image.image.format.fourcc {
        FOURCC_Y800 | FOURCC_400P => {
            let neutral = vec![128; chroma.0 * chroma.1];
            (neutral.clone(), neutral)
        }
        FOURCC_NV12 => (
            copy_plane(bytes, at[1], pitch[1], chroma, 2)?,
            copy_plane(bytes, at[1] + 1, pitch[1], chroma, 2)?,
        ),
        FOURCC_IMC3 | FOURCC_I420 | FOURCC_422H | FOURCC_422V | FOURCC_444P | FOURCC_411P => (
            copy_plane(bytes, at[1], pitch[1], chroma, 1)?,
            copy_plane(bytes, at[2], pitch[2], chroma, 1)?,
        ),
        other => {
            return Err(Error::platform(
                -1,
                format!("the driver decoded to the unknown layout {other:#010x}"),
            ))
        }
    };
    Ok(Planes { y, u, v, chroma })
}

fn resample(
    plane: &[u8],
    width: usize,
    from: (usize, usize),
    to: (usize, usize),
    size: (usize, usize),
) -> Vec<u8> {
    let (out_w, out_h) = (size.0.div_ceil(to.0), size.1.div_ceil(to.1));
    let count = (to.0 * to.1) as u32;
    let mut out = Vec::with_capacity(out_w * out_h);
    for row in 0..out_h {
        for col in 0..out_w {
            let mut sum = 0u32;
            for y in row * to.1..(row + 1) * to.1 {
                for x in col * to.0..(col + 1) * to.0 {
                    let at = y.min(size.1 - 1) / from.1 * width + x.min(size.0 - 1) / from.0;
                    sum += u32::from(plane[at]);
                }
            }
            out.push(((sum + count / 2) / count) as u8);
        }
    }
    out
}

fn rgba_color() -> ColorSpace {
    ColorSpace {
        primaries: Primaries::Bt709,
        transfer: Transfer::Srgb,
        matrix: Matrix::Identity,
        range: Range::Full,
    }
}

fn jfif_color() -> ColorSpace {
    ColorSpace {
        matrix: Matrix::Bt601,
        ..rgba_color()
    }
}

fn converted(result: std::result::Result<(), yuv::YuvError>) -> Result<()> {
    result.map_err(|e| Error::platform(-1, format!("colour conversion: {e}")))
}

fn to_output(
    planes: Planes,
    sampling: Sampling,
    width: u32,
    height: u32,
    format: PixelFormat,
) -> Result<ImageData> {
    let size = (width as usize, height as usize);
    let half = (size.0.div_ceil(2), size.1.div_ceil(2));
    if format == PixelFormat::Nv12 {
        let step = sampling.chroma_step();
        let u = resample(&planes.u, planes.chroma.0, step, (2, 2), size);
        let v = resample(&planes.v, planes.chroma.0, step, (2, 2), size);
        let uv = u.iter().zip(&v).flat_map(|(&u, &v)| [u, v]).collect();
        return Ok(ImageData {
            width,
            height,
            color: jfif_color(),
            data: FrameData::Cpu {
                format,
                planes: vec![
                    Plane {
                        data: planes.y,
                        stride: size.0,
                    },
                    Plane {
                        data: uv,
                        stride: half.0 * 2,
                    },
                ],
            },
        });
    }
    let stride = size.0 * 4;
    let mut rgba = vec![0u8; stride * size.1];
    let (range, matrix) = (YuvRange::Full, YuvStandardMatrix::Bt601);
    if sampling == Sampling::Gray {
        let gray = YuvGrayImage {
            y_plane: &planes.y,
            y_stride: width,
            width,
            height,
        };
        converted(yuv::yuv400_to_rgba(
            &gray,
            &mut rgba,
            stride as u32,
            range,
            matrix,
        ))?;
    } else {
        let step = sampling.chroma_step();
        let (sx, sy) = match step {
            (2, 2) | (2, 1) => step,
            _ => (1, 1),
        };
        let chroma_width = size.0.div_ceil(sx) as u32;
        let u = resample(&planes.u, planes.chroma.0, step, (sx, sy), size);
        let v = resample(&planes.v, planes.chroma.0, step, (sx, sy), size);
        let image = YuvPlanarImage {
            y_plane: &planes.y,
            y_stride: width,
            u_plane: &u,
            u_stride: chroma_width,
            v_plane: &v,
            v_stride: chroma_width,
            width,
            height,
        };
        let convert = match (sx, sy) {
            (2, 2) => yuv::yuv420_to_rgba,
            (2, 1) => yuv::yuv422_to_rgba,
            _ => yuv::yuv444_to_rgba,
        };
        converted(convert(&image, &mut rgba, stride as u32, range, matrix))?;
    }
    Ok(ImageData {
        width,
        height,
        color: rgba_color(),
        data: FrameData::Cpu {
            format,
            planes: vec![Plane { data: rgba, stride }],
        },
    })
}

fn picture_parameter(p: &Picture) -> PictureParameterJpeg {
    let mut out: PictureParameterJpeg = unsafe { std::mem::zeroed() };
    out.picture_width = p.width as u16;
    out.picture_height = p.height as u16;
    out.num_components = p.components.len() as u8;
    for (to, c) in out.components.iter_mut().zip(&p.components) {
        *to = [c.id, c.h, c.v, c.quant];
    }
    out
}

fn iq_matrix(p: &Picture) -> IqMatrixJpeg {
    let mut out: IqMatrixJpeg = unsafe { std::mem::zeroed() };
    for (i, table) in p.quant.iter().enumerate() {
        if let Some(table) = table {
            out.load_quantiser_table[i] = 1;
            out.quantiser_table[i] = *table;
        }
    }
    out
}

fn huffman_tables(
    dc: &[Option<jpeg::HuffmanTable>; 2],
    ac: &[Option<jpeg::HuffmanTable>; 2],
) -> HuffmanTableJpeg {
    let mut out: HuffmanTableJpeg = unsafe { std::mem::zeroed() };
    for (i, to) in out.huffman_table.iter_mut().enumerate() {
        if let (Some(dc), Some(ac)) = (&dc[i], &ac[i]) {
            out.load_huffman_table[i] = 1;
            to.num_dc_codes = dc.lengths;
            to.dc_values[..dc.values.len()].copy_from_slice(&dc.values);
            to.num_ac_codes = ac.lengths;
            to.ac_values[..ac.values.len()].copy_from_slice(&ac.values);
        }
    }
    out
}

fn slice_parameter(p: &Picture) -> SliceParameterJpeg {
    let mut out: SliceParameterJpeg = unsafe { std::mem::zeroed() };
    out.slice_data_size = p.scan.len() as u32;
    out.num_components = p.components.len() as u8;
    for (to, c) in out.components.iter_mut().zip(&p.components) {
        *to = [c.id, c.dc, c.ac];
    }
    out.restart_interval = p.restart_interval;
    out.num_mcus = p.mcus();
    out
}

fn submit_picture(
    ctx: &Context,
    target: &Surface,
    make: impl FnOnce(&mut Vec<VaBufferId>) -> Result<()>,
) -> Result<()> {
    let mut buffers = Vec::new();
    let result = make(&mut buffers)
        .and_then(|_| ctx.picture(target.id, &mut buffers))
        .and_then(|_| ctx.sync(target.id));
    for id in buffers {
        ctx.destroy_buffer(id);
    }
    result
}

struct Decoder {
    dev: Arc<Device>,
    max: (u32, u32),
    format: PixelFormat,
}

impl Decoder {
    fn decode(&self, chunk: &Chunk) -> Result<ImageData> {
        let picture = jpeg::parse(&chunk.data)?;
        if picture.width > self.max.0 || picture.height > self.max.1 {
            return Err(Error::unsupported(
                Layer::Capability,
                format!(
                    "a {}x{} JPEG is over the driver limit of {}x{}",
                    picture.width, picture.height, self.max.0, self.max.1
                ),
            ));
        }
        let supported =
            self.dev
                .config_attribute(PROFILE_JPEG_BASELINE, ENTRYPOINT_VLD, ATTRIB_RT_FORMAT);
        let mut refusal = Error::unsupported(
            Layer::Capability,
            format!("the driver decodes no {:?} JPEG", picture.sampling),
        );
        for format in decode_surfaces(picture.sampling) {
            if supported & format.rt == 0 {
                continue;
            }
            let mut attribs = [ConfigAttrib {
                kind: ATTRIB_RT_FORMAT,
                value: format.rt,
            }];
            let config = Config::new(
                &self.dev,
                PROFILE_JPEG_BASELINE,
                ENTRYPOINT_VLD,
                &mut attribs,
            )?;
            let offered = self.dev.pixel_formats(&config);
            if !offered.is_empty() && !offered.contains(&format.fourcc) {
                continue;
            }
            match self.decode_into(&picture, &config, format) {
                Ok(planes) => {
                    return to_output(
                        planes,
                        picture.sampling,
                        picture.width,
                        picture.height,
                        self.format,
                    )
                }
                Err(e) => refusal = e,
            }
        }
        Err(refusal)
    }

    fn decode_into(&self, p: &Picture, config: &Config, format: SurfaceFormat) -> Result<Planes> {
        let (mw, mh) = p.mcu_size();
        let coded = (p.width.next_multiple_of(mw), p.height.next_multiple_of(mh));
        let pool = SurfacePool::new(&self.dev, format, coded.0, coded.1, 1)?;
        let target = pool
            .take()
            .ok_or_else(|| Error::resource_limit("no free JPEG surface"))?;
        let mut ids = pool.ids();
        let ctx = Context::new(&self.dev, config, coded.0, coded.1, &mut ids)?;
        submit_picture(&ctx, &target, |buffers| {
            buffers.push(ctx.buffer(BUFFER_PICTURE_PARAMETER, &picture_parameter(p))?);
            buffers.push(ctx.buffer(BUFFER_IQ_MATRIX, &iq_matrix(p))?);
            buffers.push(ctx.buffer(BUFFER_HUFFMAN_TABLE, &huffman_tables(&p.dc, &p.ac))?);
            buffers.push(ctx.buffer(BUFFER_SLICE_PARAMETER, &slice_parameter(p))?);
            buffers.push(ctx.buffer_slice(BUFFER_SLICE_DATA, p.scan)?);
            Ok(())
        })?;
        let image = MappedImage::of_surface(&self.dev, format, &target)?;
        planes_of(&image, p.sampling, p.width as usize, p.height as usize)
    }
}

fn plane_rows(plane: &Plane, width: usize, height: usize) -> Result<&[u8]> {
    if plane.stride < width || plane.data.len() < plane.stride * (height - 1) + width {
        return Err(Error::invalid_config("image plane is too small"));
    }
    Ok(&plane.data)
}

fn input_matrix(matrix: Matrix) -> YuvStandardMatrix {
    match matrix {
        Matrix::Bt601 => YuvStandardMatrix::Bt601,
        Matrix::Bt2020 => YuvStandardMatrix::Bt2020,
        _ => YuvStandardMatrix::Bt709,
    }
}

fn jfif_nv12(image: &ImageData) -> Result<(Vec<u8>, Vec<u8>)> {
    let FrameData::Cpu { format, planes } = &image.data else {
        return Err(Error::unsupported(
            Layer::Backend,
            "the image encoder takes CPU images",
        ));
    };
    let (width, height) = (image.width, image.height);
    let (w, h) = (width as usize, height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let rgba = match (format, planes.as_slice()) {
        (PixelFormat::Rgba8, [p]) => {
            plane_rows(p, w * 4, h)?;
            let mut rgba: Vec<u8> = p
                .data
                .chunks(p.stride)
                .take(h)
                .flat_map(|row| &row[..w * 4])
                .copied()
                .collect();
            premultiply(&mut rgba);
            rgba
        }
        (PixelFormat::Nv12, [y, uv]) => {
            let y_data = plane_rows(y, w, h)?;
            let uv_data = plane_rows(uv, cw * 2, ch)?;
            if image.color.matrix == Matrix::Bt601 && image.color.range == Range::Full {
                let rows = |data: &[u8], stride: usize, width: usize, height: usize| {
                    data.chunks(stride)
                        .take(height)
                        .flat_map(|row| &row[..width])
                        .copied()
                        .collect()
                };
                return Ok((
                    rows(y_data, y.stride, w, h),
                    rows(uv_data, uv.stride, cw * 2, ch),
                ));
            }
            let source = YuvBiPlanarImage {
                y_plane: y_data,
                y_stride: y.stride as u32,
                uv_plane: uv_data,
                uv_stride: uv.stride as u32,
                width,
                height,
            };
            let range = match image.color.range {
                Range::Full => YuvRange::Full,
                _ => YuvRange::Limited,
            };
            let mut rgba = vec![0u8; w * h * 4];
            converted(yuv::yuv_nv12_to_rgba(
                &source,
                &mut rgba,
                width * 4,
                range,
                input_matrix(image.color.matrix),
                YuvConversionMode::Balanced,
            ))?;
            rgba
        }
        _ => {
            return Err(Error::unsupported(
                Layer::Backend,
                "the image encoder takes Rgba8 or Nv12",
            ))
        }
    };
    let mut y = vec![0u8; w * h];
    let mut uv = vec![0u8; cw * 2 * ch];
    let mut target = YuvBiPlanarImageMut {
        y_plane: BufferStoreMut::Borrowed(&mut y),
        y_stride: width,
        uv_plane: BufferStoreMut::Borrowed(&mut uv),
        uv_stride: cw as u32 * 2,
        width,
        height,
    };
    target
        .check_constraints(YuvChromaSubsampling::Yuv420)
        .map_err(|e| Error::invalid_config(e.to_string()))?;
    converted(yuv::rgba_to_yuv_nv12(
        &mut target,
        &rgba,
        width * 4,
        YuvRange::Full,
        YuvStandardMatrix::Bt601,
        YuvConversionMode::Balanced,
    ))?;
    Ok((y, uv))
}

fn padded(src: &[u8], src_width: usize, step: usize, out: &mut [u8]) {
    out[..src_width].copy_from_slice(src);
    for at in src_width..out.len() {
        out[at] = out[at - step];
    }
}

struct Encoder {
    dev: Arc<Device>,
    width: u32,
    height: u32,
    quality: u8,
    packed_header: bool,
}

impl Encoder {
    fn upload(&self, target: &Surface, image: &ImageData, coded: (u32, u32)) -> Result<()> {
        let (y, uv) = jfif_nv12(image)?;
        let (w, h) = (self.width as usize, self.height as usize);
        let cw = w.div_ceil(2) * 2;
        let (coded_w, coded_h) = (coded.0 as usize, coded.1 as usize);
        let mut mapped = MappedImage::create(&self.dev, NV12, coded.0, coded.1)?;
        let pitches = mapped.image.pitches.map(|p| p as usize);
        let offsets = mapped.image.offsets.map(|o| o as usize);
        let image_id = mapped.image.image_id;
        let out = mapped.bytes_mut();
        for row in 0..coded_h {
            let from = row.min(h - 1) * w;
            let to = offsets[0] + row * pitches[0];
            padded(&y[from..from + w], w, 1, &mut out[to..to + coded_w]);
        }
        for row in 0..coded_h / 2 {
            let from = row.min(h.div_ceil(2) - 1) * cw;
            let to = offsets[1] + row * pitches[1];
            padded(&uv[from..from + cw], cw, 2, &mut out[to..to + coded_w]);
        }
        let status = unsafe {
            (self.dev.va.put_image)(
                self.dev.display,
                target.id,
                image_id,
                0,
                0,
                coded.0,
                coded.1,
                0,
                0,
                coded.0,
                coded.1,
            )
        };
        check(&self.dev, status, "vaPutImage")
    }

    fn encode(&self, image: &ImageData) -> Result<Chunk> {
        if image.width != self.width || image.height != self.height {
            return Err(Error::invalid_config(
                "the image size differs from the encoder size",
            ));
        }
        let coded = (
            self.width.next_multiple_of(16),
            self.height.next_multiple_of(16),
        );
        let mut attribs = [ConfigAttrib {
            kind: ATTRIB_RT_FORMAT,
            value: RT_YUV420,
        }];
        let config = Config::new(
            &self.dev,
            PROFILE_JPEG_BASELINE,
            ENTRYPOINT_ENC_PICTURE,
            &mut attribs,
        )?;
        let pool = SurfacePool::new(&self.dev, NV12, coded.0, coded.1, 1)?;
        let target = pool
            .take()
            .ok_or_else(|| Error::resource_limit("no free JPEG surface"))?;
        let mut ids = pool.ids();
        let ctx = Context::new(&self.dev, &config, coded.0, coded.1, &mut ids)?;
        self.upload(&target, image, coded)?;
        let header = jpeg::baseline_420_header(self.width as u16, self.height as u16, self.quality);
        let uncompressed = coded.0 as usize * coded.1 as usize * 3;
        let output = ctx.empty_buffer(BUFFER_ENC_CODED, uncompressed + header.len())?;
        let mut data = Vec::new();
        let result = submit_picture(&ctx, &target, |buffers| {
            self.buffers(&ctx, &target, output, &header, buffers)
        })
        .and_then(|_| read_coded(&self.dev, output, &mut data));
        ctx.destroy_buffer(output);
        result?;
        Ok(Chunk::new(data, 0, true))
    }

    fn buffers(
        &self,
        ctx: &Context,
        target: &Surface,
        output: VaBufferId,
        header: &[u8],
        buffers: &mut Vec<VaBufferId>,
    ) -> Result<()> {
        let mut picture: EncPictureJpeg = unsafe { std::mem::zeroed() };
        picture.reconstructed_picture = target.id;
        picture.picture_width = self.width as u16;
        picture.picture_height = self.height as u16;
        picture.coded_buf = output;
        picture.pic_flags = ENC_JPEG_HUFFMAN;
        picture.sample_bit_depth = 8;
        picture.num_scan = 1;
        picture.num_components = 3;
        picture.component_id = [1, 2, 3, 0];
        picture.quantiser_table_selector = [0, 1, 1, 0];
        picture.quality = self.quality;
        buffers.push(ctx.buffer(BUFFER_ENC_PICTURE, &picture)?);
        let mut matrix: QMatrixJpeg = unsafe { std::mem::zeroed() };
        matrix.load_lum_quantiser_matrix = 1;
        matrix.load_chroma_quantiser_matrix = 1;
        matrix.lum_quantiser_matrix = jpeg::zigzag(&jpeg::BASE_LUMA_QUANT);
        matrix.chroma_quantiser_matrix = jpeg::zigzag(&jpeg::BASE_CHROMA_QUANT);
        buffers.push(ctx.buffer(BUFFER_Q_MATRIX, &matrix)?);
        let tables = huffman_tables(
            &[Some(jpeg::standard_dc(0)), Some(jpeg::standard_dc(1))],
            &[Some(jpeg::standard_ac(0)), Some(jpeg::standard_ac(1))],
        );
        buffers.push(ctx.buffer(BUFFER_HUFFMAN_TABLE, &tables)?);
        let mut slice: EncSliceJpeg = unsafe { std::mem::zeroed() };
        slice.num_components = 3;
        slice.components = [[1, 0, 0], [2, 1, 1], [3, 1, 1], [0; 3]];
        buffers.push(ctx.buffer(BUFFER_ENC_SLICE, &slice)?);
        if self.packed_header {
            let parameter = PackedHeaderParameter {
                kind: PACKED_RAW_DATA,
                bit_length: header.len() as u32 * 8,
                has_emulation_bytes: 0,
                reserved: [0; PADDING_LOW],
            };
            buffers.push(ctx.buffer(BUFFER_ENC_PACKED_HEADER_PARAMETER, &parameter)?);
            buffers.push(ctx.buffer_slice(BUFFER_ENC_PACKED_HEADER_DATA, header)?);
        }
        Ok(())
    }
}

pub fn open_decoder(
    dev: &Arc<Device>,
    config: &ImageDecoderConfig,
    max: (u32, u32),
) -> Result<ImageInstance<Chunk, ImageData>> {
    let format = match config.output {
        OutputPreference::Any => PixelFormat::Rgba8,
        OutputPreference::Cpu(format @ (PixelFormat::Rgba8 | PixelFormat::Nv12)) => format,
        other => {
            return Err(Error::unsupported(
                Layer::Backend,
                format!("the VA-API image decoder gives Rgba8 or Nv12, not {other:?}"),
            ))
        }
    };
    let decoder = Decoder {
        dev: dev.clone(),
        max,
        format,
    };
    Ok(ImageInstance::new(Box::new(move |chunk| {
        decoder.decode(chunk)
    })))
}

pub fn open_encoder(
    dev: &Arc<Device>,
    config: &ImageEncoderConfig,
) -> Result<ImageInstance<ImageData, Chunk>> {
    let largest = u32::from(u16::MAX);
    if config.width > largest || config.height > largest {
        return Err(Error::invalid_config(
            "JPEG holds sizes up to 65535 on a side",
        ));
    }
    let packed = dev.config_attribute(
        PROFILE_JPEG_BASELINE,
        ENTRYPOINT_ENC_PICTURE,
        ATTRIB_ENC_PACKED_HEADERS,
    );
    let encoder = Encoder {
        dev: dev.clone(),
        width: config.width,
        height: config.height,
        quality: config.quality.clamp(1, 100),
        packed_header: packed & PACKED_RAW_DATA_ATTRIB != 0,
    };
    Ok(ImageInstance::new(Box::new(move |image| {
        encoder.encode(image)
    })))
}
