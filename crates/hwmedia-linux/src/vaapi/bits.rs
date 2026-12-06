pub struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn bits_left(&self) -> usize {
        self.data.len() * 8 - self.pos.min(self.data.len() * 8)
    }

    pub fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let value = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(u32::from(value))
    }

    pub fn flag(&mut self) -> Option<bool> {
        self.bit().map(|b| b == 1)
    }

    pub fn bits(&mut self, count: u32) -> Option<u32> {
        let mut out = 0u32;
        for _ in 0..count {
            out = (out << 1) | self.bit()?;
        }
        Some(out)
    }

    pub fn skip(&mut self, count: usize) -> Option<()> {
        if self.bits_left() < count {
            return None;
        }
        self.pos += count;
        Some(())
    }

    pub fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 32 {
                return None;
            }
        }
        if zeros == 0 {
            return Some(0);
        }
        let rest = u64::from(self.bits(zeros)?);
        Some(((1u64 << zeros) - 1 + rest) as u32)
    }

    pub fn se(&mut self) -> Option<i32> {
        let k = i64::from(self.ue()?);
        let value = if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) };
        Some(value as i32)
    }

    pub fn more_rbsp_data(&self) -> bool {
        let total = self.data.len() * 8;
        let mut last = total;
        while last > 0 {
            let byte = self.data[(last - 1) / 8];
            if (byte >> (7 - (last - 1) % 8)) & 1 == 1 {
                break;
            }
            last -= 1;
        }
        last > 0 && self.pos < last - 1
    }
}

pub fn unescape(nal_payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal_payload.len());
    let mut zeros = 0;
    for &byte in nal_payload {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

#[derive(Default)]
pub struct BitWriter {
    bytes: Vec<u8>,
    used: u32,
}

impl BitWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bit(&mut self, value: bool) {
        if self.used.is_multiple_of(8) {
            self.bytes.push(0);
        }
        if value {
            let last = self.bytes.len() - 1;
            self.bytes[last] |= 0x80 >> (self.used % 8);
        }
        self.used += 1;
    }

    pub fn bits(&mut self, value: u32, count: u32) {
        for i in (0..count).rev() {
            self.bit((value >> i) & 1 == 1);
        }
    }

    pub fn ue(&mut self, value: u32) {
        let v = u64::from(value) + 1;
        let len = 64 - v.leading_zeros();
        for _ in 0..len - 1 {
            self.bit(false);
        }
        for i in (0..len).rev() {
            self.bit((v >> i) & 1 == 1);
        }
    }

    pub fn se(&mut self, value: i32) {
        let mapped = if value > 0 {
            (value as u32) * 2 - 1
        } else {
            (-(value as i64) as u32) * 2
        };
        self.ue(mapped);
    }

    pub fn bit_length(&self) -> u32 {
        self.used
    }

    pub fn trailing(&mut self) {
        self.bit(true);
        while !self.used.is_multiple_of(8) {
            self.bit(false);
        }
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

pub fn escape(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len() + 4);
    let mut zeros = 0;
    for &byte in rbsp {
        if zeros >= 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

pub fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (n, &start) in starts.iter().enumerate() {
        let mut end = starts.get(n + 1).map(|s| s - 3).unwrap_or(data.len());
        while end > start && data[end - 1] == 0 {
            end -= 1;
        }
        if end > start {
            out.push(&data[start..end]);
        }
    }
    out
}

pub fn split_length_prefixed(data: &[u8], size: usize) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + size <= data.len() {
        let mut len = 0usize;
        for &b in &data[i..i + size] {
            len = (len << 8) | usize::from(b);
        }
        i += size;
        if len == 0 || i + len > data.len() {
            break;
        }
        out.push(&data[i..i + len]);
        i += len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_golomb_round_trip() {
        let mut w = BitWriter::new();
        for v in [0u32, 1, 2, 7, 255, 70000] {
            w.ue(v);
        }
        for v in [0i32, 1, -1, 5, -300] {
            w.se(v);
        }
        w.trailing();
        let bytes = w.into_bytes();
        let mut r = BitReader::new(&bytes);
        for v in [0u32, 1, 2, 7, 255, 70000] {
            assert_eq!(r.ue(), Some(v));
        }
        for v in [0i32, 1, -1, 5, -300] {
            assert_eq!(r.se(), Some(v));
        }
        assert!(!r.more_rbsp_data());
    }

    #[test]
    fn rbsp_trailing_bit_is_found() {
        let r = BitReader::new(&[0b1100_1000, 0x80]);
        assert!(r.more_rbsp_data());
        let mut r = BitReader::new(&[0b1100_1000]);
        r.skip(4).unwrap();
        assert!(!r.more_rbsp_data());
    }

    #[test]
    fn emulation_prevention_round_trip() {
        let raw = vec![0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 3, 9];
        assert_eq!(unescape(&escape(&raw)), raw);
    }

    #[test]
    fn annex_b_split() {
        let data = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3];
        let nals = split_annex_b(&data);
        assert_eq!(nals, vec![&[0x67, 1, 2][..], &[0x68, 3][..]]);
    }
}
