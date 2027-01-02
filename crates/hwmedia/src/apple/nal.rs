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
    for (n, start) in starts.iter().enumerate() {
        let mut end = match starts.get(n + 1) {
            Some(next) => next - 3,
            None => data.len(),
        };
        while end > *start && data[end - 1] == 0 {
            end -= 1;
        }
        if end > *start {
            out.push(&data[*start..end]);
        }
    }
    out
}

pub fn split_length_prefixed(data: &[u8], length_size: usize) -> Option<Vec<&[u8]>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        if i + length_size > data.len() {
            return None;
        }
        let mut len = 0usize;
        for b in &data[i..i + length_size] {
            len = (len << 8) | usize::from(*b);
        }
        i += length_size;
        if i + len > data.len() {
            return None;
        }
        out.push(&data[i..i + len]);
        i += len;
    }
    Some(out)
}

pub fn to_length_prefixed(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

pub fn to_annex_b(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
    }
    out
}

pub fn h264_nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |b| b & 0x1f)
}

pub fn hevc_nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |b| (b >> 1) & 0x3f)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    H264,
    Hevc,
    ProRes,
}

impl Family {
    pub fn nal_type(self, nal: &[u8]) -> u8 {
        match self {
            Family::H264 => h264_nal_type(nal),
            Family::Hevc => hevc_nal_type(nal),
            Family::ProRes => 0,
        }
    }

    pub fn is_parameter_set(self, nal: &[u8]) -> bool {
        let t = self.nal_type(nal);
        match self {
            Family::H264 => t == 7 || t == 8 || t == 13,
            Family::Hevc => (32..=34).contains(&t),
            Family::ProRes => false,
        }
    }

    pub fn is_dropped_from_samples(self, nal: &[u8]) -> bool {
        let t = self.nal_type(nal);
        match self {
            Family::H264 => matches!(t, 7 | 8 | 9 | 13),
            Family::Hevc => matches!(t, 32..=35),
            Family::ProRes => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annex_b_round_trips_through_length_prefix() {
        let stream = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9, 9, 9,
        ];
        let nals = split_annex_b(&stream);
        assert_eq!(
            nals,
            vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 9, 9, 9][..]]
        );
        let prefixed = to_length_prefixed(&nals);
        let back = split_length_prefixed(&prefixed, 4).unwrap();
        assert_eq!(back, nals);
        assert_eq!(split_annex_b(&to_annex_b(&back)), nals);
    }

    #[test]
    fn truncated_length_prefix_is_rejected() {
        assert!(split_length_prefixed(&[0, 0, 0, 9, 1, 2], 4).is_none());
    }

    #[test]
    fn nal_types() {
        assert_eq!(h264_nal_type(&[0x67]), 7);
        assert_eq!(hevc_nal_type(&[0x40, 1]), 32);
        assert!(Family::H264.is_parameter_set(&[0x68]));
        assert!(Family::Hevc.is_dropped_from_samples(&[0x42, 1]));
    }
}
