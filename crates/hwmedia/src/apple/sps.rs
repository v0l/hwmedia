struct Bits<'a> {
    data: Vec<u8>,
    pos: usize,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl<'a> Bits<'a> {
    fn new(rbsp: &[u8]) -> Self {
        let mut data = Vec::with_capacity(rbsp.len());
        let mut zeros = 0;
        for b in rbsp {
            if zeros >= 2 && *b == 3 {
                zeros = 0;
                continue;
            }
            zeros = if *b == 0 { zeros + 1 } else { 0 };
            data.push(*b);
        }
        Self {
            data,
            pos: 0,
            _marker: std::marker::PhantomData,
        }
    }

    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let bit = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(u32::from(bit))
    }

    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Some(v)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let rest = self.bits(zeros)?;
        Some((1u32 << zeros) - 1 + rest)
    }

    fn se(&mut self) -> Option<i32> {
        let k = self.ue()?;
        Some(if k % 2 == 1 {
            k.div_ceil(2) as i32
        } else {
            -((k / 2) as i32)
        })
    }

    fn skip(&mut self, n: u32) -> Option<()> {
        self.bits(n).map(|_| ())
    }
}

fn skip_scaling_list(bits: &mut Bits<'_>, size: u32) -> Option<()> {
    let mut last = 8i32;
    let mut next = 8i32;
    for _ in 0..size {
        if next != 0 {
            next = (last + bits.se()? + 256) % 256;
        }
        last = if next == 0 { last } else { next };
    }
    Some(())
}

fn skip_hrd(bits: &mut Bits<'_>) -> Option<()> {
    let count = bits.ue()? + 1;
    bits.skip(8)?;
    for _ in 0..count {
        bits.ue()?;
        bits.ue()?;
        bits.skip(1)?;
    }
    bits.skip(20)
}

pub fn h264_reorder_depth(sps: &[u8]) -> Option<u32> {
    let rbsp = sps.get(1..)?;
    let mut bits = Bits::new(rbsp);
    let profile = bits.bits(8)?;
    bits.skip(16)?;
    bits.ue()?;
    let mut chroma_format = 1;
    if matches!(
        profile,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format = bits.ue()?;
        if chroma_format == 3 {
            bits.skip(1)?;
        }
        bits.ue()?;
        bits.ue()?;
        bits.skip(1)?;
        if bits.bit()? == 1 {
            let lists = if chroma_format == 3 { 12 } else { 8 };
            for i in 0..lists {
                if bits.bit()? == 1 {
                    skip_scaling_list(&mut bits, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    let _ = chroma_format;
    bits.ue()?;
    let poc_type = bits.ue()?;
    if poc_type == 0 {
        bits.ue()?;
    } else if poc_type == 1 {
        bits.skip(1)?;
        bits.se()?;
        bits.se()?;
        let n = bits.ue()?;
        for _ in 0..n {
            bits.se()?;
        }
    }
    bits.ue()?;
    bits.skip(1)?;
    bits.ue()?;
    bits.ue()?;
    if bits.bit()? == 0 {
        bits.skip(1)?;
    }
    bits.skip(1)?;
    if bits.bit()? == 1 {
        for _ in 0..4 {
            bits.ue()?;
        }
    }
    if bits.bit()? == 0 {
        return None;
    }
    if bits.bit()? == 1 && bits.bits(8)? == 255 {
        bits.skip(32)?;
    }
    if bits.bit()? == 1 {
        bits.skip(1)?;
    }
    if bits.bit()? == 1 {
        bits.skip(4)?;
        if bits.bit()? == 1 {
            bits.skip(24)?;
        }
    }
    if bits.bit()? == 1 {
        bits.ue()?;
        bits.ue()?;
    }
    if bits.bit()? == 1 {
        bits.skip(65)?;
    }
    let nal_hrd = bits.bit()? == 1;
    if nal_hrd {
        skip_hrd(&mut bits)?;
    }
    let vcl_hrd = bits.bit()? == 1;
    if vcl_hrd {
        skip_hrd(&mut bits)?;
    }
    if nal_hrd || vcl_hrd {
        bits.skip(1)?;
    }
    bits.skip(1)?;
    if bits.bit()? == 0 {
        return None;
    }
    bits.skip(1)?;
    bits.ue()?;
    bits.ue()?;
    bits.ue()?;
    bits.ue()?;
    bits.ue()
}

fn skip_profile_tier_level(bits: &mut Bits<'_>, max_sub_layers_minus1: u32) -> Option<()> {
    bits.skip(88)?;
    bits.skip(8)?;
    let mut profile_present = Vec::new();
    let mut level_present = Vec::new();
    for _ in 0..max_sub_layers_minus1 {
        profile_present.push(bits.bit()? == 1);
        level_present.push(bits.bit()? == 1);
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            bits.skip(2)?;
        }
    }
    for i in 0..max_sub_layers_minus1 as usize {
        if profile_present[i] {
            bits.skip(88)?;
        }
        if level_present[i] {
            bits.skip(8)?;
        }
    }
    Some(())
}

pub fn hevc_reorder_depth(sps: &[u8]) -> Option<u32> {
    let rbsp = sps.get(2..)?;
    let mut bits = Bits::new(rbsp);
    bits.skip(4)?;
    let max_sub_layers_minus1 = bits.bits(3)?;
    bits.skip(1)?;
    skip_profile_tier_level(&mut bits, max_sub_layers_minus1)?;
    bits.ue()?;
    let chroma = bits.ue()?;
    if chroma == 3 {
        bits.skip(1)?;
    }
    bits.ue()?;
    bits.ue()?;
    if bits.bit()? == 1 {
        for _ in 0..4 {
            bits.ue()?;
        }
    }
    bits.ue()?;
    bits.ue()?;
    bits.ue()?;
    let ordering_info_present = bits.bit()? == 1;
    let start = if ordering_info_present {
        0
    } else {
        max_sub_layers_minus1
    };
    let mut reorder = 0;
    for _ in start..=max_sub_layers_minus1 {
        bits.ue()?;
        reorder = bits.ue()?;
        bits.ue()?;
    }
    Some(reorder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_golomb_reads() {
        let mut bits = Bits::new(&[0b1010_0110, 0b0100_0000]);
        assert_eq!(bits.ue(), Some(0));
        assert_eq!(bits.ue(), Some(1));
        assert_eq!(bits.ue(), Some(2));
        assert_eq!(bits.ue(), Some(3));
    }

    #[test]
    fn real_x264_sps_with_two_b_frames_declares_depth_two() {
        let sps = [
            0x67, 0x64, 0x00, 0x0b, 0xac, 0xd9, 0x42, 0x8d, 0xb0, 0x11, 0x00, 0x00, 0x03, 0x00,
            0x01, 0x00, 0x00, 0x03, 0x00, 0x3c, 0x0f, 0x14, 0x29, 0x96,
        ];
        assert_eq!(h264_reorder_depth(&sps), Some(2));
    }

    #[test]
    fn real_x265_sps_with_b_frames_declares_depth_two() {
        let sps = [
            0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00,
            0x00, 0x03, 0x00, 0x1e, 0xa0, 0x14, 0x20, 0x61, 0x65, 0x95, 0x96, 0x49, 0x32, 0xbc,
            0x05, 0xa0, 0x20, 0x00, 0x00, 0x03, 0x00, 0x20, 0x00, 0x00, 0x03, 0x03, 0xc1,
        ];
        assert_eq!(hevc_reorder_depth(&sps), Some(2));
    }

    #[test]
    fn short_sps_gives_none() {
        assert_eq!(h264_reorder_depth(&[0x67, 0x42]), None);
        assert_eq!(hevc_reorder_depth(&[0x42, 0x01, 0x01]), None);
    }
}
