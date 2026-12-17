use crate::{FrameData, PixelFormat, Plane};

pub const SAND128_COLUMN_BYTES: usize = 128;

pub const DRM_FORMAT_NV12: u32 = u32::from_le_bytes(*b"NV12");
pub const DRM_FORMAT_P030: u32 = u32::from_le_bytes(*b"P030");
const DRM_VENDOR_BROADCOM: u64 = 7;
const BROADCOM_SAND128: u64 = 4;
const DRM_VENDOR_SHIFT: u32 = 56;
const DRM_MODIFIER_CODE_BITS: u32 = 8;
const BROADCOM_PARAM_BITS: u32 = 48;
const WORD_BYTES: usize = 4;
const WIDE_SAMPLE_BITS: u32 = 10;

pub fn drm_fourcc(bit_depth: u8) -> u32 {
    if bit_depth > 8 {
        DRM_FORMAT_P030
    } else {
        DRM_FORMAT_NV12
    }
}

pub fn drm_modifier(col_height: usize) -> u64 {
    (DRM_VENDOR_BROADCOM << DRM_VENDOR_SHIFT)
        | ((col_height as u64) << DRM_MODIFIER_CODE_BITS)
        | BROADCOM_SAND128
}

pub fn is_sand128(modifier: u64) -> bool {
    modifier >> DRM_VENDOR_SHIFT == DRM_VENDOR_BROADCOM
        && modifier & ((1 << DRM_MODIFIER_CODE_BITS) - 1) == BROADCOM_SAND128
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
    pub fn from_drm(fourcc: u32, modifier: u64) -> Option<Self> {
        if !is_sand128(modifier) {
            return None;
        }
        let bit_depth = match fourcc {
            DRM_FORMAT_NV12 => 8,
            DRM_FORMAT_P030 => 10,
            _ => return None,
        };
        let param = (modifier >> DRM_MODIFIER_CODE_BITS) & ((1 << BROADCOM_PARAM_BITS) - 1);
        let col_height = usize::try_from(param).ok().filter(|h| *h > 0)?;
        Some(Self {
            bit_depth,
            col_height,
        })
    }

    pub fn wide(&self) -> bool {
        self.bit_depth > 8
    }

    pub fn sample_bits(&self) -> u32 {
        if self.wide() {
            WIDE_SAMPLE_BITS
        } else {
            u8::BITS
        }
    }

    pub fn samples_per_word(&self) -> usize {
        if self.wide() {
            (u32::BITS / WIDE_SAMPLE_BITS) as usize
        } else {
            WORD_BYTES
        }
    }

    pub fn word_bytes(&self) -> usize {
        WORD_BYTES
    }

    pub fn column_samples(&self) -> usize {
        SAND128_COLUMN_BYTES / WORD_BYTES * self.samples_per_word()
    }

    pub fn lines(&self, chroma: bool) -> usize {
        if chroma {
            self.col_height / 2
        } else {
            self.col_height
        }
    }

    pub fn column_bytes(&self) -> usize {
        SAND128_COLUMN_BYTES
    }

    pub fn columns(&self, width: usize) -> usize {
        width.div_ceil(self.column_samples())
    }

    pub fn plane_bytes(&self, width: usize, chroma: bool) -> usize {
        self.columns(width) * self.lines(chroma) * SAND128_COLUMN_BYTES
    }

    pub fn col_height_from(plane0_bytes: usize, width: usize, bit_depth: u8) -> usize {
        let probe = SandLayout {
            bit_depth,
            col_height: 0,
        };
        plane0_bytes / (probe.columns(width) * SAND128_COLUMN_BYTES).max(1)
    }

    fn row(
        &self,
        plane: &[u8],
        lines: usize,
        y: usize,
        left: usize,
        width: usize,
        out: &mut Vec<u8>,
    ) {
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
            if self.wide() {
                let per_word = self.samples_per_word();
                let mask = (1u32 << self.sample_bits()) - 1;
                let msb = u16::BITS - self.sample_bits();
                let mut samples = [0u16; SAND128_COLUMN_BYTES];
                for (w, chunk) in line.as_chunks::<WORD_BYTES>().0.iter().enumerate() {
                    let word = u32::from_le_bytes(*chunk);
                    for s in 0..per_word {
                        let code = (word >> (s as u32 * self.sample_bits())) & mask;
                        samples[w * per_word + s] = (code as u16) << msb;
                    }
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

    fn put(&self, plane: &mut [u8], lines: usize, x: usize, y: usize, value: u16) {
        let per = self.column_samples();
        let base = (x / per) * lines * SAND128_COLUMN_BYTES + y * SAND128_COLUMN_BYTES;
        let xi = x % per;
        if self.wide() {
            let per_word = self.samples_per_word();
            let at = base + (xi / per_word) * WORD_BYTES;
            let mut word =
                u32::from_le_bytes([plane[at], plane[at + 1], plane[at + 2], plane[at + 3]]);
            let mask = (1u32 << self.sample_bits()) - 1;
            let shift = (xi % per_word) as u32 * self.sample_bits();
            word = (word & !(mask << shift)) | ((u32::from(value) & mask) << shift);
            plane[at..at + WORD_BYTES].copy_from_slice(&word.to_le_bytes());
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
            self.row(
                luma,
                self.col_height,
                crop.top + row,
                crop.left,
                crop.width,
                &mut out,
            );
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

    pub fn tile(&self, width: usize, source: &[u16], rows: usize, chroma: bool) -> Vec<u8> {
        let mut plane = vec![0u8; self.plane_bytes(width, chroma)];
        let lines = self.lines(chroma);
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
            (
                c.left & !1,
                c.top / 2,
                c.height.div_ceil(2),
                c.width.div_ceil(2) * 2,
            )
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
            (
                8u8,
                320usize,
                240usize,
                240usize,
                Crop {
                    left: 0,
                    top: 0,
                    width: 320,
                    height: 240,
                },
            ),
            (
                8,
                1920,
                1088,
                1088,
                Crop {
                    left: 0,
                    top: 0,
                    width: 1920,
                    height: 1080,
                },
            ),
            (
                8,
                130,
                66,
                80,
                Crop {
                    left: 2,
                    top: 4,
                    width: 100,
                    height: 50,
                },
            ),
            (
                8,
                128,
                32,
                32,
                Crop {
                    left: 0,
                    top: 0,
                    width: 128,
                    height: 32,
                },
            ),
            (
                10,
                320,
                240,
                256,
                Crop {
                    left: 0,
                    top: 0,
                    width: 320,
                    height: 240,
                },
            ),
            (
                10,
                200,
                70,
                96,
                Crop {
                    left: 4,
                    top: 2,
                    width: 150,
                    height: 61,
                },
            ),
            (
                10,
                96,
                16,
                16,
                Crop {
                    left: 0,
                    top: 0,
                    width: 96,
                    height: 16,
                },
            ),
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
            assert_eq!(
                format,
                if wide {
                    PixelFormat::P010
                } else {
                    PixelFormat::Nv12
                }
            );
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
    fn the_layout_is_read_back_from_the_drm_fourcc_and_modifier() {
        assert_eq!(drm_modifier(720), 0x0700_0000_0002_d004);
        assert_eq!(drm_modifier(1088), 0x0700_0000_0004_4004);
        for (depth, col_height) in [(8u8, 736usize), (10, 1088), (10, 1664), (8, 16)] {
            let got = SandLayout::from_drm(drm_fourcc(depth), drm_modifier(col_height));
            assert_eq!(
                got,
                Some(SandLayout {
                    bit_depth: depth,
                    col_height
                })
            );
        }
        assert_eq!(SandLayout::from_drm(DRM_FORMAT_NV12, 0), None);
        assert_eq!(SandLayout::from_drm(DRM_FORMAT_NV12, drm_modifier(0)), None);
        assert_eq!(
            SandLayout::from_drm(u32::from_le_bytes(*b"YU12"), drm_modifier(64)),
            None
        );
        assert_eq!(
            SandLayout::from_drm(DRM_FORMAT_NV12, (7 << 56) | (64 << 8) | 2),
            None
        );
    }

    #[test]
    fn ten_bit_columns_hold_ninety_six_samples() {
        let l = SandLayout {
            bit_depth: 10,
            col_height: 8,
        };
        assert_eq!(l.column_samples(), 96);
        assert_eq!(l.columns(97), 2);
        assert_eq!(
            SandLayout {
                bit_depth: 8,
                col_height: 8
            }
            .columns(129),
            2
        );
    }
}
