fn put_length(out: &mut Vec<u8>, length: usize) {
    let mut groups = vec![(length & 0x7f) as u8];
    let mut rest = length >> 7;
    while rest > 0 {
        groups.push(((rest & 0x7f) as u8) | 0x80);
        rest >>= 7;
    }
    groups.reverse();
    out.extend(groups);
}

fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    put_length(&mut out, body.len());
    out.extend_from_slice(body);
    out
}

pub(crate) fn esds_from_asc(asc: &[u8]) -> Vec<u8> {
    let mut config = vec![0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    config.extend(descriptor(0x05, asc));
    let mut es = vec![0, 0, 0];
    es.extend(descriptor(0x04, &config));
    es.extend(descriptor(0x06, &[0x02]));
    descriptor(0x03, &es)
}

fn read_length(data: &[u8]) -> Option<(usize, usize)> {
    let mut length = 0usize;
    for (i, byte) in data.iter().take(4).enumerate() {
        length = (length << 7) | usize::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Some((length, i + 1));
        }
    }
    None
}

fn find_asc(mut data: &[u8]) -> Option<Vec<u8>> {
    while data.len() > 1 {
        let tag = data[0];
        let (length, used) = read_length(&data[1..])?;
        let start = 1 + used;
        let body = data.get(start..start + length)?;
        match tag {
            0x03 => {
                let flags = *body.get(2)?;
                let mut skip = 3;
                if flags & 0x80 != 0 {
                    skip += 2;
                }
                if flags & 0x40 != 0 {
                    skip += 1 + usize::from(*body.get(skip)?);
                }
                if flags & 0x20 != 0 {
                    skip += 2;
                }
                if let Some(found) = find_asc(body.get(skip..)?) {
                    return Some(found);
                }
            }
            0x04 => {
                if let Some(found) = find_asc(body.get(13..)?) {
                    return Some(found);
                }
            }
            0x05 => return Some(body.to_vec()),
            _ => {}
        }
        data = &data[start + length..];
    }
    None
}

pub(crate) fn asc_from_esds(cookie: &[u8]) -> Option<Vec<u8>> {
    find_asc(cookie)
}

pub(crate) const ALAC_CONFIG_LEN: usize = 24;

pub(crate) fn alac_config_from_cookie(cookie: &[u8]) -> Option<Vec<u8>> {
    if cookie.len() == ALAC_CONFIG_LEN {
        return Some(cookie.to_vec());
    }
    let mut rest = cookie;
    while rest.len() >= 8 {
        let size = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        if size < 8 || size > rest.len() {
            return None;
        }
        if &rest[4..8] == b"alac" && size >= 8 + 4 + ALAC_CONFIG_LEN {
            return Some(rest[12..12 + ALAC_CONFIG_LEN].to_vec());
        }
        rest = &rest[size..];
    }
    None
}

pub(crate) fn alac_cookie_from_config(config: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&12u32.to_be_bytes());
    out.extend_from_slice(b"frma");
    out.extend_from_slice(b"alac");
    out.extend_from_slice(&((8 + 4 + config.len()) as u32).to_be_bytes());
    out.extend_from_slice(b"alac");
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(config);
    out.extend_from_slice(&8u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esds_wraps_and_unwraps_an_asc() {
        for asc in [vec![0x12, 0x10], vec![0x2b, 0x92, 0x08, 0x00]] {
            assert_eq!(asc_from_esds(&esds_from_asc(&asc)), Some(asc));
        }
    }

    #[test]
    fn long_descriptor_lengths_round_trip() {
        let asc = vec![7u8; 300];
        assert_eq!(asc_from_esds(&esds_from_asc(&asc)), Some(asc));
    }

    #[test]
    fn alac_config_is_found_in_a_cookie_chain() {
        let mut config = vec![0u8; ALAC_CONFIG_LEN];
        config[..4].copy_from_slice(&4096u32.to_be_bytes());
        config[5] = 16;
        let cookie = alac_cookie_from_config(&config);
        assert_eq!(alac_config_from_cookie(&cookie), Some(config.clone()));
        assert_eq!(alac_config_from_cookie(&config), Some(config.clone()));
    }

    #[test]
    fn garbage_has_no_asc() {
        assert_eq!(asc_from_esds(&[1, 2, 3]), None);
        assert_eq!(alac_config_from_cookie(&[1, 2, 3, 4, 5, 6, 7, 8, 9]), None);
    }
}
