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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    H264,
    Hevc,
}

fn is_parameter_set(family: Family, nal: &[u8]) -> bool {
    let Some(first) = nal.first() else {
        return false;
    };
    match family {
        Family::H264 => matches!(first & 0x1f, 7 | 8),
        Family::Hevc => matches!((first >> 1) & 0x3f, 32..=34),
    }
}

pub fn parameter_sets(family: Family, data: &[u8]) -> Vec<Vec<u8>> {
    split_annex_b(data)
        .into_iter()
        .filter(|nal| is_parameter_set(family, nal))
        .map(|nal| nal.to_vec())
        .collect()
}

pub fn annex_b_to_length_prefixed(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for nal in split_annex_b(data) {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

pub fn length_prefixed_to_annex_b(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 16);
    let mut at = 0;
    while at + 4 <= data.len() {
        let len = u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
        at += 4;
        let end = (at + len).min(data.len());
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&data[at..end]);
        at = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h264_parameter_sets_are_found() {
        let stream = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 9, 9,
        ];
        let sets = parameter_sets(Family::H264, &stream);
        assert_eq!(sets, vec![vec![0x67, 1, 2], vec![0x68, 3]]);
    }

    #[test]
    fn hevc_parameter_sets_are_found() {
        let stream = [
            0, 0, 0, 1, 0x40, 1, 0, 0, 0, 1, 0x42, 1, 0, 0, 0, 1, 0x44, 1, 0, 0, 1, 0x26, 1,
        ];
        assert_eq!(parameter_sets(Family::Hevc, &stream).len(), 3);
    }

    #[test]
    fn length_prefix_round_trip() {
        let stream = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x65, 9];
        let prefixed = annex_b_to_length_prefixed(&stream);
        assert_eq!(prefixed, vec![0, 0, 0, 3, 0x67, 1, 2, 0, 0, 0, 2, 0x65, 9]);
        assert_eq!(length_prefixed_to_annex_b(&prefixed), stream.to_vec());
    }
}
