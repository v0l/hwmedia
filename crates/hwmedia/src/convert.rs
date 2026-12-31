use crate::{ColorSpace, Matrix, Plane, Primaries, Range, Transfer};

pub const NV12_MATRIX: Matrix = Matrix::Bt709;

const KR: f32 = 0.2126;
const KB: f32 = 0.0722;
const KG: f32 = 1.0 - KR - KB;

pub fn rgba_color(primaries: Primaries) -> ColorSpace {
    ColorSpace {
        primaries,
        transfer: Transfer::Srgb,
        matrix: Matrix::Identity,
        range: Range::Full,
    }
}

pub fn nv12_color(primaries: Primaries) -> ColorSpace {
    ColorSpace {
        primaries,
        transfer: Transfer::Srgb,
        matrix: NV12_MATRIX,
        range: Range::Limited,
    }
}

fn luma(r: f32, g: f32, b: f32) -> f32 {
    KR * r + KG * g + KB * b
}

pub fn rgba_to_nv12(width: usize, height: usize, rgba: &[u8], stride: usize) -> (Plane, Plane) {
    let chroma_w = width.div_ceil(2);
    let chroma_h = height.div_ceil(2);
    let mut y_plane = vec![0u8; width * height];
    let mut uv_plane = vec![0u8; chroma_w * 2 * chroma_h];
    for row in 0..height {
        for col in 0..width {
            let p = &rgba[row * stride + col * 4..];
            let y = luma(p[0] as f32, p[1] as f32, p[2] as f32) / 255.0;
            y_plane[row * width + col] = (16.0 + 219.0 * y).round().clamp(16.0, 235.0) as u8;
        }
    }
    for crow in 0..chroma_h {
        for ccol in 0..chroma_w {
            let mut sum = [0.0f32; 3];
            let mut count = 0.0;
            for dy in 0..2 {
                for dx in 0..2 {
                    let row = (crow * 2 + dy).min(height - 1);
                    let col = (ccol * 2 + dx).min(width - 1);
                    let p = &rgba[row * stride + col * 4..];
                    sum[0] += p[0] as f32;
                    sum[1] += p[1] as f32;
                    sum[2] += p[2] as f32;
                    count += 1.0;
                }
            }
            let (r, g, b) = (sum[0] / count, sum[1] / count, sum[2] / count);
            let y = luma(r, g, b);
            let cb = (b - y) / (2.0 * (1.0 - KB));
            let cr = (r - y) / (2.0 * (1.0 - KR));
            let at = crow * chroma_w * 2 + ccol * 2;
            uv_plane[at] = (128.0 + 224.0 * cb / 255.0).round().clamp(16.0, 240.0) as u8;
            uv_plane[at + 1] = (128.0 + 224.0 * cr / 255.0).round().clamp(16.0, 240.0) as u8;
        }
    }
    (
        Plane {
            data: y_plane,
            stride: width,
        },
        Plane {
            data: uv_plane,
            stride: chroma_w * 2,
        },
    )
}

pub fn nv12_to_rgba(width: usize, height: usize, y: &Plane, uv: &Plane) -> Vec<u8> {
    nv12_to_rgba_in(nv12_color(Primaries::Bt709), width, height, y, uv)
}

pub fn nv12_to_rgba_in(
    color: ColorSpace,
    width: usize,
    height: usize,
    y: &Plane,
    uv: &Plane,
) -> Vec<u8> {
    let (kr, kb) = match color.matrix {
        Matrix::Bt601 => (0.299, 0.114),
        Matrix::Bt2020 => (0.2627, 0.0593),
        _ => (KR, KB),
    };
    let kg = 1.0 - kr - kb;
    let (black, luma_span, chroma_span) = match color.range {
        Range::Full => (0.0, 255.0, 255.0),
        _ => (16.0, 219.0, 224.0),
    };
    let mut out = vec![255u8; width * height * 4];
    for row in 0..height {
        for col in 0..width {
            let yy = (y.data[row * y.stride + col] as f32 - black) / luma_span;
            let at = (row / 2) * uv.stride + (col / 2) * 2;
            let cb = (uv.data[at] as f32 - 128.0) / chroma_span;
            let cr = (uv.data[at + 1] as f32 - 128.0) / chroma_span;
            let r = yy + 2.0 * (1.0 - kr) * cr;
            let b = yy + 2.0 * (1.0 - kb) * cb;
            let g = (yy - kr * r - kb * b) / kg;
            let o = (row * width + col) * 4;
            out[o] = (r * 255.0).round().clamp(0.0, 255.0) as u8;
            out[o + 1] = (g * 255.0).round().clamp(0.0, 255.0) as u8;
            out[o + 2] = (b * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

pub fn premultiply(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = p[3] as u32;
        if a != 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
    }
}

pub fn unpremultiply(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = p[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, rgb: [u8; 3]) -> Vec<u8> {
        (0..w * h)
            .flat_map(|_| [rgb[0], rgb[1], rgb[2], 255])
            .collect()
    }

    #[test]
    fn nv12_plane_sizes_follow_odd_dimensions() {
        let (y, uv) = rgba_to_nv12(5, 3, &solid(5, 3, [10, 20, 30]), 20);
        assert_eq!(y.data.len(), 15);
        assert_eq!(uv.stride, 6);
        assert_eq!(uv.data.len(), 12);
    }

    #[test]
    fn black_and_white_hit_limited_range_ends() {
        let (y, _) = rgba_to_nv12(2, 2, &solid(2, 2, [0, 0, 0]), 8);
        assert!(y.data.iter().all(|v| *v == 16));
        let (y, uv) = rgba_to_nv12(2, 2, &solid(2, 2, [255, 255, 255]), 8);
        assert!(y.data.iter().all(|v| *v == 235));
        assert_eq!(uv.data, vec![128, 128]);
    }

    #[test]
    fn nv12_round_trip_stays_close() {
        for rgb in [[200, 30, 40], [20, 180, 60], [30, 40, 220], [128, 128, 128]] {
            let src = solid(4, 4, rgb);
            let (y, uv) = rgba_to_nv12(4, 4, &src, 16);
            let back = nv12_to_rgba(4, 4, &y, &uv);
            for i in 0..3 {
                let diff = (back[i] as i32 - src[i] as i32).abs();
                assert!(diff <= 3, "channel {i} of {rgb:?} off by {diff}");
            }
        }
    }

    #[test]
    fn nv12_is_read_in_the_colour_space_it_names() {
        let plane = |data: &[u8]| Plane {
            data: data.to_vec(),
            stride: data.len(),
        };
        let color = |matrix, range| ColorSpace {
            matrix,
            range,
            ..nv12_color(Primaries::Bt709)
        };
        let red = |matrix, range, y: u8, uv: [u8; 2]| {
            nv12_to_rgba_in(color(matrix, range), 1, 1, &plane(&[y]), &plane(&uv))
        };
        let cases = [
            red(Matrix::Bt601, Range::Full, 76, [85, 255]),
            red(Matrix::Bt601, Range::Limited, 81, [90, 240]),
            red(Matrix::Bt709, Range::Limited, 63, [102, 240]),
            red(Matrix::Bt2020, Range::Full, 67, [92, 255]),
        ];
        for got in cases {
            assert!(got[0] >= 253 && got[1] <= 2 && got[2] <= 2, "{got:?}");
        }
    }

    #[test]
    fn premultiply_then_unpremultiply_is_close() {
        let mut px = vec![200, 100, 40, 128];
        premultiply(&mut px);
        assert_eq!(px, vec![100, 50, 20, 128]);
        unpremultiply(&mut px);
        assert_eq!(px, vec![199, 100, 40, 128]);
    }

    #[test]
    fn unpremultiply_restores_color() {
        let mut px = vec![50, 25, 0, 100];
        unpremultiply(&mut px);
        assert_eq!(px, vec![128, 64, 0, 100]);
    }
}
