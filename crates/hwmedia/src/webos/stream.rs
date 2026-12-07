pub fn split_h264(data: &[u8]) -> Vec<(Vec<u8>, bool)> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units: Vec<(Vec<u8>, bool)> = Vec::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut pending_key = false;
    let mut has_slice = false;
    for (n, &s) in starts.iter().enumerate() {
        let mut end = starts.get(n + 1).copied().unwrap_or(data.len());
        while end > s + 3 && data[end - 1] == 0 {
            end -= 1;
        }
        let nal = &data[s + 3..end];
        if nal.is_empty() {
            continue;
        }
        let kind = nal[0] & 0x1F;
        let first_slice = (kind == 1 || kind == 5) && nal.len() > 1 && nal[1] & 0x80 != 0;
        if has_slice && (first_slice || matches!(kind, 6..=9)) {
            units.push((std::mem::take(&mut pending), pending_key));
            pending_key = false;
            has_slice = false;
        }
        pending.extend_from_slice(&[0, 0, 0, 1]);
        pending.extend_from_slice(nal);
        if kind == 5 {
            pending_key = true;
        }
        if kind == 1 || kind == 5 {
            has_slice = true;
        }
    }
    if !pending.is_empty() {
        units.push((pending, pending_key));
    }
    units
}

pub fn split_adts(data: &[u8]) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut i = 0;
    while i + 7 <= data.len() {
        if data[i] != 0xFF || data[i + 1] & 0xF0 != 0xF0 {
            i += 1;
            continue;
        }
        let len = (usize::from(data[i + 3] & 3) << 11)
            | (usize::from(data[i + 4]) << 3)
            | usize::from(data[i + 5] >> 5);
        if len < 7 || i + len > data.len() {
            break;
        }
        frames.push(data[i..i + len].to_vec());
        i += len;
    }
    frames
}

pub fn split_ogg_opus(data: &[u8]) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    let mut partial: Vec<u8> = Vec::new();
    let mut i = 0;
    while i + 27 <= data.len() {
        if &data[i..i + 4] != b"OggS" {
            i += 1;
            continue;
        }
        let segments = usize::from(data[i + 26]);
        let table_end = i + 27 + segments;
        if table_end > data.len() {
            break;
        }
        let mut at = table_end;
        for &lace in &data[i + 27..table_end] {
            let end = at + usize::from(lace);
            if end > data.len() {
                return packets;
            }
            partial.extend_from_slice(&data[at..end]);
            at = end;
            if lace < 255 {
                packets.push(std::mem::take(&mut partial));
            }
        }
        i = at;
    }
    packets
        .into_iter()
        .filter(|p| !p.starts_with(b"OpusHead") && !p.starts_with(b"OpusTags"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(packets: &[&[u8]]) -> Vec<u8> {
        let mut table = Vec::new();
        let mut body = Vec::new();
        for p in packets {
            let mut left = p.len();
            while left >= 255 {
                table.push(255);
                left -= 255;
            }
            table.push(left as u8);
            body.extend_from_slice(p);
        }
        let mut out = b"OggS".to_vec();
        out.extend_from_slice(&[0; 22]);
        out.push(table.len() as u8);
        out.extend(table);
        out.extend(body);
        out
    }

    #[test]
    fn ogg_opus_packets_skip_the_headers_and_join_laced_packets() {
        let long = vec![5u8; 300];
        let mut data = page(&[b"OpusHead12345678"]);
        data.extend(page(&[b"OpusTags"]));
        data.extend(page(&[&[1, 2, 3], &long]));
        let packets = split_ogg_opus(&data);
        assert_eq!(packets, vec![vec![1, 2, 3], long]);
    }

    #[test]
    fn h264_units_group_parameter_sets_with_the_key_slice() {
        let mut data = Vec::new();
        for nal in [
            &[0x67u8, 1][..],
            &[0x68, 1],
            &[0x65, 0x88, 1],
            &[0x41, 0x9A, 1],
            &[0x41, 0x9A, 2],
        ] {
            data.extend_from_slice(&[0, 0, 0, 1]);
            data.extend_from_slice(nal);
        }
        let units = split_h264(&data);
        assert_eq!(units.len(), 3);
        assert!(units[0].1);
        assert!(!units[1].1);
        assert_eq!(&units[0].0[..5], &[0, 0, 0, 1, 0x67]);
    }

    #[test]
    fn adts_frames_are_cut_by_their_length_field() {
        let mut data = Vec::new();
        for _ in 0..3 {
            let mut frame = crate::webos::adts::header_for(&[0x11, 0x90], 5)
                .unwrap()
                .to_vec();
            frame.extend_from_slice(&[7; 5]);
            data.extend(frame);
        }
        let frames = split_adts(&data);
        assert_eq!(frames.len(), 3);
        assert!(frames.iter().all(|f| f.len() == 12));
    }
}
