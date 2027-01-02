use crate::Plane;

use super::ffi::*;

pub fn row_bytes(fourcc: u32, width: usize) -> Option<usize> {
    match fourcc {
        FOURCC_YUY2 => Some(width.div_ceil(2) * 4),
        FOURCC_Y210 | FOURCC_Y212 => Some(width.div_ceil(2) * 8),
        FOURCC_XYUV | FOURCC_Y410 => Some(width * 4),
        FOURCC_Y412 => Some(width * 8),
        _ => None,
    }
}

pub fn unpack(fourcc: u32, rows: &[&[u8]], width: usize) -> Plane {
    match fourcc {
        FOURCC_YUY2 => packed_422(rows, width, 1),
        FOURCC_Y210 | FOURCC_Y212 => packed_422(rows, width, 2),
        FOURCC_XYUV => planar_444(rows, width, 1, |row, x| {
            [[row[x * 4 + 2], 0], [row[x * 4 + 1], 0], [row[x * 4], 0]]
        }),
        FOURCC_Y410 => planar_444(rows, width, 2, |row, x| {
            let at = x * 4;
            let word = u32::from_le_bytes([row[at], row[at + 1], row[at + 2], row[at + 3]]);
            let sample = |shift: u32| ((((word >> shift) & 0x3ff) as u16) << 6).to_le_bytes();
            [sample(10), sample(0), sample(20)]
        }),
        _ => planar_444(rows, width, 2, |row, x| {
            let sample = |n: usize| [row[x * 8 + n * 2], row[x * 8 + n * 2 + 1]];
            [sample(1), sample(0), sample(2)]
        }),
    }
}

fn packed_422(rows: &[&[u8]], width: usize, bps: usize) -> Plane {
    let cw = width.div_ceil(2);
    let mut luma = Vec::with_capacity(width * bps * rows.len());
    let mut chroma = Vec::with_capacity(cw * 2 * bps * rows.len());
    for row in rows {
        for x in 0..width {
            luma.extend_from_slice(&row[x * 2 * bps..][..bps]);
        }
        for x in 0..cw * 2 {
            chroma.extend_from_slice(&row[(x * 2 + 1) * bps..][..bps]);
        }
    }
    luma.extend_from_slice(&chroma);
    Plane {
        data: luma,
        stride: width * bps,
    }
}

fn planar_444(
    rows: &[&[u8]],
    width: usize,
    bps: usize,
    pixel: impl Fn(&[u8], usize) -> [[u8; 2]; 3],
) -> Plane {
    let mut data = Vec::with_capacity(width * bps * rows.len() * 3);
    for channel in 0..3 {
        for row in rows {
            for x in 0..width {
                data.extend_from_slice(&pixel(row, x)[channel][..bps]);
            }
        }
    }
    Plane {
        data,
        stride: width * bps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[u16]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn packed_422_gives_luma_rows_then_interleaved_chroma_rows() {
        assert_eq!(unpack(FOURCC_YUY2, &[&[1, 2, 3, 4]], 2).data, [1, 3, 2, 4]);
        assert_eq!(
            unpack(FOURCC_Y210, &[&words(&[64, 128, 192, 256])], 2).data,
            words(&[64, 192, 128, 256])
        );
    }

    #[test]
    fn packed_444_gives_y_then_u_then_v_rows() {
        assert_eq!(unpack(FOURCC_XYUV, &[&[3, 2, 1, 0]], 1).data, [1, 2, 3]);
        let y410 = (2u32 | (1 << 10) | (3 << 20)).to_le_bytes();
        assert_eq!(
            unpack(FOURCC_Y410, &[&y410], 1).data,
            words(&[64, 128, 192])
        );
        assert_eq!(
            unpack(FOURCC_Y412, &[&words(&[32, 16, 48, 0])], 1).data,
            words(&[16, 32, 48])
        );
    }
}
