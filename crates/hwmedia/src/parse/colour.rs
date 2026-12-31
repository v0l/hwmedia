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
