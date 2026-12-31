use yuv::{
    BufferStoreMut, YuvBiPlanarImage, YuvBiPlanarImageMut, YuvChromaSubsampling, YuvConversionMode,
    YuvRange, YuvStandardMatrix,
};

use crate::convert::{premultiply, rgba_color};
use crate::{
    ColorSpace, Error, FrameData, ImageData, Layer, Matrix, PixelFormat, Plane, Primaries, Range,
    Result,
};

pub(crate) fn jfif_color(primaries: Primaries) -> ColorSpace {
    ColorSpace {
        matrix: Matrix::Bt601,
        ..rgba_color(primaries)
    }
}

pub(crate) fn converted(result: std::result::Result<(), yuv::YuvError>) -> Result<()> {
    result.map_err(|e| Error::platform(-1, format!("colour conversion: {e}")))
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

pub(crate) fn jfif_nv12(image: &ImageData) -> Result<(Vec<u8>, Vec<u8>)> {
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

#[cfg(target_vendor = "apple")]
pub(crate) fn jfif_rgba(width: u32, height: u32, y: &Plane, uv: &Plane) -> Result<Plane> {
    let stride = width as usize * 4;
    let mut data = vec![0u8; stride * height as usize];
    let source = YuvBiPlanarImage {
        y_plane: &y.data,
        y_stride: y.stride as u32,
        uv_plane: &uv.data,
        uv_stride: uv.stride as u32,
        width,
        height,
    };
    converted(yuv::yuv_nv12_to_rgba(
        &source,
        &mut data,
        stride as u32,
        YuvRange::Full,
        YuvStandardMatrix::Bt601,
        YuvConversionMode::Balanced,
    ))?;
    Ok(Plane { data, stride })
}
