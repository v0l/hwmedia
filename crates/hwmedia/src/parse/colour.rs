use super::bits::BitReader;
use crate::{ColorSpace, Matrix, Primaries, Range, Transfer};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Colour {
    pub full_range: Option<bool>,
    pub primaries: Option<u8>,
    pub transfer: Option<u8>,
    pub matrix: Option<u8>,
}

impl Colour {
    pub fn color_over(&self, base: ColorSpace) -> ColorSpace {
        let mut color = base;
        if let Some(full) = self.full_range {
            color.range = if full { Range::Full } else { Range::Limited };
        }
        color.matrix = match self.matrix {
            Some(1) => Matrix::Bt709,
            Some(5 | 6) => Matrix::Bt601,
            Some(9) => Matrix::Bt2020,
            _ => color.matrix,
        };
        color.primaries = match self.primaries {
            Some(1) => Primaries::Bt709,
            Some(9) => Primaries::Bt2020,
            _ => color.primaries,
        };
        color.transfer = match self.transfer {
            Some(1) => Transfer::Bt709,
            Some(13) => Transfer::Srgb,
            Some(16) => Transfer::Pq,
            Some(18) => Transfer::Hlg,
            _ => color.transfer,
        };
        color
    }
}

pub fn parse_vui_colour(r: &mut BitReader, colour: &mut Colour) -> Option<()> {
    if r.flag()? && r.bits(8)? == 255 {
        r.skip(32)?;
    }
    if r.flag()? {
        r.skip(1)?;
    }
    if r.flag()? {
        r.skip(3)?;
        colour.full_range = Some(r.flag()?);
        if r.flag()? {
            colour.primaries = Some(r.bits(8)? as u8);
            colour.transfer = Some(r.bits(8)? as u8);
            colour.matrix = Some(r.bits(8)? as u8);
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::{h264, hevc};

    const H264_PQ: &[u8] = &[
        0x67, 0x64, 0x00, 0x0a, 0xac, 0xd9, 0x44, 0x26, 0xc0, 0x5a, 0x84, 0x88, 0x04, 0xa0, 0x00,
        0x00, 0x03, 0x00, 0x20, 0x00, 0x00, 0x07, 0x81, 0xe2, 0x44, 0xb2, 0xc0,
    ];
    const HEVC_PQ: &[u8] = &[
        0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x03, 0x00, 0x1e, 0xa0, 0x20, 0x81, 0x05, 0x96, 0x56, 0x69, 0x24, 0xca, 0xf0, 0x16, 0xa1,
        0x22, 0x01, 0x20, 0x80, 0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x0f, 0x04,
    ];

    #[test]
    fn h264_and_hevc_parsers_keep_primaries_transfer_matrix_and_range() {
        let wanted = ColorSpace {
            primaries: Primaries::Bt2020,
            transfer: Transfer::Pq,
            matrix: Matrix::Bt2020,
            range: Range::Limited,
        };
        for colour in [
            h264::parse_sps(H264_PQ).unwrap().colour,
            hevc::parse_sps(HEVC_PQ).unwrap().colour,
        ] {
            assert_eq!(colour.color_over(ColorSpace::default()), wanted);
        }
    }
}
