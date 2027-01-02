use crate::{ChromaFormat, PixelFormat};

pub(crate) fn pixel_for(chroma: ChromaFormat, deep: bool) -> Option<PixelFormat> {
    match (chroma, deep) {
        (ChromaFormat::Yuv420, false) => Some(PixelFormat::Nv12),
        (ChromaFormat::Yuv420, true) => Some(PixelFormat::P010),
        (ChromaFormat::Yuv422, false) => Some(PixelFormat::Nv16),
        (ChromaFormat::Yuv422, true) => Some(PixelFormat::P210),
        (ChromaFormat::Yuv444, false) => Some(PixelFormat::I444),
        (ChromaFormat::Yuv444, true) => Some(PixelFormat::I444P16),
        _ => None,
    }
}

pub(crate) fn bytes_per_sample(pixel: PixelFormat) -> usize {
    match pixel {
        PixelFormat::P010 | PixelFormat::P210 | PixelFormat::I444P16 => 2,
        _ => 1,
    }
}

pub(crate) fn row_bytes(pixel: PixelFormat, width: u32) -> usize {
    let width = match pixel {
        PixelFormat::I444 | PixelFormat::I444P16 => width as usize,
        _ => (width as usize).next_multiple_of(2),
    };
    width * bytes_per_sample(pixel)
}

pub(crate) fn chroma_planes(pixel: PixelFormat) -> usize {
    match pixel {
        PixelFormat::I444 | PixelFormat::I444P16 => 2,
        _ => 1,
    }
}

pub(crate) fn chroma_plane_rows(pixel: PixelFormat, height: usize) -> usize {
    match pixel {
        PixelFormat::I444 | PixelFormat::I444P16 | PixelFormat::Nv16 | PixelFormat::P210 => height,
        _ => height.div_ceil(2),
    }
}

pub(crate) fn total_rows(pixel: PixelFormat, height: usize) -> usize {
    height + chroma_plane_rows(pixel, height) * chroma_planes(pixel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_offered_pixel_format_has_a_layout() {
        for (chroma, deep, pixel, bytes, planes) in [
            (ChromaFormat::Yuv420, false, PixelFormat::Nv12, 1, 1),
            (ChromaFormat::Yuv420, true, PixelFormat::P010, 2, 1),
            (ChromaFormat::Yuv422, false, PixelFormat::Nv16, 1, 1),
            (ChromaFormat::Yuv422, true, PixelFormat::P210, 2, 1),
            (ChromaFormat::Yuv444, false, PixelFormat::I444, 1, 2),
            (ChromaFormat::Yuv444, true, PixelFormat::I444P16, 2, 2),
        ] {
            assert_eq!(pixel_for(chroma, deep), Some(pixel));
            assert_eq!(bytes_per_sample(pixel), bytes);
            assert_eq!(chroma_planes(pixel), planes);
        }
        assert_eq!(pixel_for(ChromaFormat::Mono, true), None);
    }

    #[test]
    fn rows_cover_luma_and_every_chroma_plane() {
        assert_eq!(total_rows(PixelFormat::Nv12, 240), 360);
        assert_eq!(total_rows(PixelFormat::Nv12, 7), 11);
        assert_eq!(total_rows(PixelFormat::I444, 240), 720);
        assert_eq!(total_rows(PixelFormat::I444P16, 7), 21);
        assert_eq!(total_rows(PixelFormat::Nv16, 7), 14);
        assert_eq!(total_rows(PixelFormat::P210, 240), 480);
        assert_eq!(row_bytes(PixelFormat::P210, 7), 16);
    }
}
