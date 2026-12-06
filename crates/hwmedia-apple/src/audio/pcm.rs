use hwmedia_core::{AudioData, SampleFormat, Samples};

pub(crate) fn is_planar(format: SampleFormat) -> bool {
    matches!(format, SampleFormat::F32Planar | SampleFormat::I16Planar)
}

pub(crate) fn is_float(format: SampleFormat) -> bool {
    matches!(
        format,
        SampleFormat::F32Interleaved | SampleFormat::F32Planar
    )
}

pub(crate) fn planar_to_interleaved<T: Copy>(planar: &[T], channels: usize) -> Vec<T> {
    let frames = planar.len() / channels.max(1);
    let mut out = Vec::with_capacity(planar.len());
    for frame in 0..frames {
        for channel in 0..channels {
            out.push(planar[channel * frames + frame]);
        }
    }
    out
}

pub(crate) fn interleaved_to_planar<T: Copy>(interleaved: &[T], channels: usize) -> Vec<T> {
    let frames = interleaved.len() / channels.max(1);
    let mut out = Vec::with_capacity(interleaved.len());
    for channel in 0..channels {
        for frame in 0..frames {
            out.push(interleaved[frame * channels + channel]);
        }
    }
    out
}

pub(crate) fn i16_to_f32(sample: i16) -> f32 {
    f32::from(sample) / 32768.0
}

pub(crate) fn f32_to_i16(sample: f32) -> i16 {
    (sample * 32768.0).round().clamp(-32768.0, 32767.0) as i16
}

pub(crate) fn interleaved_f32(data: &AudioData) -> Vec<f32> {
    let channels = usize::from(data.channels);
    let planar = is_planar(data.format);
    match &data.samples {
        Samples::F32(v) if planar => planar_to_interleaved(v, channels),
        Samples::F32(v) => v.clone(),
        Samples::I16(v) if planar => planar_to_interleaved(v, channels)
            .into_iter()
            .map(i16_to_f32)
            .collect(),
        Samples::I16(v) => v.iter().copied().map(i16_to_f32).collect(),
    }
}

pub(crate) fn samples_from_bytes(bytes: &[u8], format: SampleFormat, channels: usize) -> Samples {
    if is_float(format) {
        let v: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_ne_bytes(*b))
            .collect();
        Samples::F32(if is_planar(format) {
            interleaved_to_planar(&v, channels)
        } else {
            v
        })
    } else {
        let v: Vec<i16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_ne_bytes(*b))
            .collect();
        Samples::I16(if is_planar(format) {
            interleaved_to_planar(&v, channels)
        } else {
            v
        })
    }
}

pub(crate) fn bytes_of_i16(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_ne_bytes()).collect()
}

pub(crate) fn bytes_of_f32(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_ne_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planar_and_interleaved_invert_each_other() {
        let interleaved = vec![1i16, 10, 2, 20, 3, 30];
        let planar = interleaved_to_planar(&interleaved, 2);
        assert_eq!(planar, vec![1, 2, 3, 10, 20, 30]);
        assert_eq!(planar_to_interleaved(&planar, 2), interleaved);
    }

    #[test]
    fn i16_survives_a_trip_through_f32() {
        for s in [i16::MIN, -1, 0, 1, 12345, i16::MAX] {
            assert_eq!(f32_to_i16(i16_to_f32(s)), s);
        }
    }

    #[test]
    fn float_bytes_round_trip() {
        let v = vec![0.5f32, -0.25, 1.0, 0.0];
        let back = samples_from_bytes(&bytes_of_f32(&v), SampleFormat::F32Interleaved, 2);
        assert_eq!(back, Samples::F32(v));
    }
}
