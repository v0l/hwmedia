use hwmedia_core::{Error, Result};

pub fn header_for(config: &[u8], payload_len: usize) -> Result<[u8; 7]> {
    if config.len() < 2 {
        return Err(Error::invalid_config(
            "the AAC audio specific config is shorter than two bytes",
        ));
    }
    let bits = (u16::from(config[0]) << 8) | u16::from(config[1]);
    let object = (bits >> 11) as u8;
    let frequency = ((bits >> 7) & 0xF) as u8;
    let channels = ((bits >> 3) & 0xF) as u8;
    if object == 0 || object > 4 || frequency > 12 || channels == 0 || channels > 7 {
        return Err(Error::invalid_config(
            "the AAC audio specific config cannot be written as ADTS",
        ));
    }
    let total = payload_len + 7;
    Ok([
        0xFF,
        0xF1,
        ((object - 1) << 6) | (frequency << 2) | (channels >> 2),
        ((channels & 3) << 6) | ((total >> 11) & 3) as u8,
        ((total >> 3) & 0xFF) as u8,
        (((total & 7) << 5) as u8) | 0x1F,
        0xFC,
    ])
}

pub fn is_adts(data: &[u8]) -> bool {
    data.len() >= 7 && data[0] == 0xFF && data[1] & 0xF0 == 0xF0
}

pub fn wrap(config: &[u8], payload: &[u8]) -> Result<Vec<u8>> {
    let header = header_for(config, payload.len())?;
    let mut out = Vec::with_capacity(payload.len() + 7);
    out.extend_from_slice(&header);
    out.extend_from_slice(payload);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lc_stereo_48k_header() {
        let header = header_for(&[0x11, 0x90], 100).unwrap();
        assert_eq!(header, [0xFF, 0xF1, 0x4C, 0x80, 0x0D, 0x7F, 0xFC]);
    }

    #[test]
    fn a_short_config_is_refused() {
        assert!(header_for(&[0x11], 1).is_err());
    }

    #[test]
    fn wrap_prefixes_the_payload() {
        let out = wrap(&[0x11, 0x90], &[1, 2, 3]).unwrap();
        assert_eq!(out.len(), 10);
        assert_eq!(&out[7..], &[1, 2, 3]);
    }
}
