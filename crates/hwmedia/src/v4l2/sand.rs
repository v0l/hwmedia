use crate::{FrameData, PixelFormat, Plane};

pub const SAND128_COLUMN_BYTES: usize = 128;

pub const DRM_FORMAT_NV12: u32 = u32::from_le_bytes(*b"NV12");
pub const DRM_FORMAT_P030: u32 = u32::from_le_bytes(*b"P030");
const DRM_VENDOR_BROADCOM: u64 = 7;
const BROADCOM_SAND128: u64 = 4;

pub fn drm_fourcc(bit_depth: u8) -> u32 {
    if bit_depth > 8 {
        DRM_FORMAT_P030
    } else {
        DRM_FORMAT_NV12
    }
}

pub fn drm_modifier(col_height: usize) -> u64 {
    (DRM_VENDOR_BROADCOM << 56) | ((col_height as u64) << 8) | BROADCOM_SAND128
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandLayout {
    pub bit_depth: u8,
    pub col_height: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    pub left: usize,
    pub top: usize,
    pub width: usize,
    pub height: usize,
}

impl SandLayout {
    pub fn column_samples(&self) -> usize {
        if self.bit_depth > 8 {
            SAND128_COLUMN_BYTES * 3 / 4
        } else {
            SAND128_COLUMN_BYTES
        }
    }

    pub fn columns(&self, width: usize) -> usize {
        width.div_ceil(self.column_samples())
    }

    #[cfg(test)]
    pub fn plane_bytes(&self, width: usize, chroma: bool) -> usize {
        let lines = if chroma {
            self.col_height / 2
        } else {
            self.col_height
        };
        self.columns(width) * lines * SAND128_COLUMN_BYTES
    }

    pub fn col_height_from(plane0_bytes: usize, width: usize, bit_depth: u8) -> usize {
        let probe = SandLayout {
            bit_depth,
            col_height: 0,
        };
        plane0_bytes / (probe.columns(width) * SAND128_COLUMN_BYTES).max(1)
    }

    fn row(&self, plane: &[u8], lines: usize, y: usize, left: usize, width: usize, out: &mut Vec<u8>) {
        let per = self.column_samples();
        let mut x = left;
        let end = left + width;
        let mut line = [0u8; SAND128_COLUMN_BYTES];
        while x < end {
            let column = x / per;
            let within = x % per;
            let take = (per - within).min(end - x);
            let base = column * lines * SAND128_COLUMN_BYTES + y * SAND128_COLUMN_BYTES;
            line.copy_from_slice(&plane[base..base + SAND128_COLUMN_BYTES]);
            if self.bit_depth > 8 {
                let mut samples = [0u16; SAND128_COLUMN_BYTES * 3 / 4];
                for (w, chunk) in line.chunks_exact(4).enumerate() {
                    let word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    samples[w * 3] = ((word & 0x3ff) as u16) << 6;
                    samples[w * 3 + 1] = (((word >> 10) & 0x3ff) as u16) << 6;
                    samples[w * 3 + 2] = (((word >> 20) & 0x3ff) as u16) << 6;
                }
                for v in &samples[within..within + take] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            } else {
                out.extend_from_slice(&line[within..within + take]);
            }
            x += take;
        }
    }

    #[cfg(test)]
    fn put(&self, plane: &mut [u8], lines: usize, x: usize, y: usize, value: u16) {
        let per = self.column_samples();
        let base = (x / per) * lines * SAND128_COLUMN_BYTES + y * SAND128_COLUMN_BYTES;
        let xi = x % per;
        if self.bit_depth > 8 {
            let at = base + (xi / 3) * 4;
            let mut word = u32::from_le_bytes([plane[at], plane[at + 1], plane[at + 2], plane[at + 3]]);
            let shift = (xi % 3) * 10;
            word = (word & !(0x3ff << shift)) | (u32::from(value & 0x3ff) << shift);
            plane[at..at + 4].copy_from_slice(&word.to_le_bytes());
        } else {
            plane[base + xi] = value as u8;
        }
    }

    pub fn detile(&self, luma: &[u8], chroma: &[u8], crop: Crop) -> FrameData {
        let wide = self.bit_depth > 8;
        let bytes = if wide { 2 } else { 1 };
        let chroma_rows = crop.height.div_ceil(2);
        let chroma_width = crop.width.div_ceil(2) * 2;
        let mut out =
            Vec::with_capacity((crop.width * crop.height + chroma_width * chroma_rows) * bytes);
        for row in 0..crop.height {
            self.row(luma, self.col_height, crop.top + row, crop.left, crop.width, &mut out);
        }
        for row in 0..chroma_rows {
            self.row(
                chroma,
                self.col_height / 2,
                crop.top / 2 + row,
                crop.left & !1,
                chroma_width,
                &mut out,
            );
        }
        FrameData::Cpu {
            format: if wide {
                PixelFormat::P010
            } else {
                PixelFormat::Nv12
            },
            planes: vec![Plane {
                data: out,
                stride: crop.width * bytes,
            }],
        }
    }

    #[cfg(test)]
    pub fn tile(&self, width: usize, source: &[u16], rows: usize, chroma: bool) -> Vec<u8> {
        let mut plane = vec![0u8; self.plane_bytes(width, chroma)];
        let lines = if chroma {
            self.col_height / 2
        } else {
            self.col_height
        };
        for y in 0..rows {
            for x in 0..width {
                self.put(&mut plane, lines, x, y, source[y * width + x]);
            }
        }
        plane
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: usize, rows: usize, depth: u8, salt: u16) -> Vec<u16> {
        let max = 1u32 << depth;
        (0..width * rows)
            .map(|i| {
                let v = ((i as u32).wrapping_mul(2654435761u32).rotate_left(7) % max) as u16;
                v ^ (salt % max as u16)
            })
            .collect()
    }

    fn expect(src: &[u16], width: usize, c: Crop, wide: bool, chroma: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let (left, top, rows, w) = if chroma {
            (c.left & !1, c.top / 2, c.height.div_ceil(2), c.width.div_ceil(2) * 2)
        } else {
            (c.left, c.top, c.height, c.width)
        };
        for y in 0..rows {
            for x in 0..w {
                let v = src[(top + y) * width + left + x];
                if wide {
                    out.extend_from_slice(&(v << 6).to_le_bytes());
                } else {
                    out.push(v as u8);
                }
            }
        }
        out
    }

    #[test]
    fn detile_inverts_the_column_layout_over_depths_sizes_and_crops() {
        let cases = [
            (8u8, 320usize, 240usize, 240usize, Crop { left: 0, top: 0, width: 320, height: 240 }),
            (8, 1920, 1088, 1088, Crop { left: 0, top: 0, width: 1920, height: 1080 }),
            (8, 130, 66, 80, Crop { left: 2, top: 4, width: 100, height: 50 }),
            (8, 128, 32, 32, Crop { left: 0, top: 0, width: 128, height: 32 }),
            (10, 320, 240, 256, Crop { left: 0, top: 0, width: 320, height: 240 }),
            (10, 200, 70, 96, Crop { left: 4, top: 2, width: 150, height: 61 }),
            (10, 96, 16, 16, Crop { left: 0, top: 0, width: 96, height: 16 }),
        ];
        for (depth, width, rows, col_height, crop) in cases {
            let layout = SandLayout {
                bit_depth: depth,
                col_height,
            };
            let luma_src = picture(width, rows, depth, 3);
            let chroma_src = picture(width, rows / 2, depth, 9);
            let luma = layout.tile(width, &luma_src, rows, false);
            let chroma = layout.tile(width, &chroma_src, rows / 2, true);
            let FrameData::Cpu { format, planes } = layout.detile(&luma, &chroma, crop) else {
                panic!("cpu frame expected");
            };
            let wide = depth > 8;
            assert_eq!(format, if wide { PixelFormat::P010 } else { PixelFormat::Nv12 });
            let mut want = expect(&luma_src, width, crop, wide, false);
            want.extend(expect(&chroma_src, width, crop, wide, true));
            assert_eq!(planes[0].data, want, "{depth} bit {width}x{rows} {crop:?}");
            assert_eq!(planes[0].stride, crop.width * if wide { 2 } else { 1 });
        }
    }

    #[test]
    fn the_column_height_is_read_back_from_the_plane_size() {
        assert_eq!(SandLayout::col_height_from(2_088_960, 1920, 8), 1088);
        assert_eq!(SandLayout::col_height_from(20 * 1088 * 128, 1920, 10), 1088);
    }

    #[test]
    fn ten_bit_columns_hold_ninety_six_samples() {
        let l = SandLayout {
            bit_depth: 10,
            col_height: 8,
        };
        assert_eq!(l.column_samples(), 96);
        assert_eq!(l.columns(97), 2);
        assert_eq!(SandLayout { bit_depth: 8, col_height: 8 }.columns(129), 2);
    }
}
