use crate::Error;
use windows::Win32::Media::MediaFoundation::{
    IMFSample, MFCreateMemoryBuffer, MFCreateSample, MFSampleExtension_CleanPoint,
};

use crate::windows::com::os;

pub(crate) fn make_sample(
    data: &[u8],
    time_100ns: i64,
    duration_100ns: i64,
) -> Result<IMFSample, Error> {
    unsafe {
        let buffer =
            MFCreateMemoryBuffer(data.len() as u32).map_err(|e| os("MFCreateMemoryBuffer", e))?;
        let mut target = std::ptr::null_mut();
        buffer
            .Lock(&mut target, None, None)
            .map_err(|e| os("buffer Lock", e))?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
        buffer.Unlock().map_err(|e| os("buffer Unlock", e))?;
        buffer
            .SetCurrentLength(data.len() as u32)
            .map_err(|e| os("SetCurrentLength", e))?;
        let sample = MFCreateSample().map_err(|e| os("MFCreateSample", e))?;
        sample.AddBuffer(&buffer).map_err(|e| os("AddBuffer", e))?;
        sample
            .SetSampleTime(time_100ns)
            .map_err(|e| os("SetSampleTime", e))?;
        if duration_100ns > 0 {
            sample
                .SetSampleDuration(duration_100ns)
                .map_err(|e| os("SetSampleDuration", e))?;
        }
        Ok(sample)
    }
}

pub(crate) fn sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, Error> {
    unsafe {
        let buffer = sample
            .ConvertToContiguousBuffer()
            .map_err(|e| os("ConvertToContiguousBuffer", e))?;
        let mut data = std::ptr::null_mut();
        let mut len = 0u32;
        buffer
            .Lock(&mut data, None, Some(&mut len))
            .map_err(|e| os("buffer Lock", e))?;
        let bytes = std::slice::from_raw_parts(data, len as usize).to_vec();
        let _ = buffer.Unlock();
        Ok(bytes)
    }
}

pub(crate) fn is_clean_point(sample: &IMFSample) -> bool {
    unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0
}

pub(crate) fn sample_time_us(sample: &IMFSample) -> i64 {
    unsafe { sample.GetSampleTime() }
        .unwrap_or(0)
        .div_euclid(10)
}

pub(crate) fn sample_duration_us(sample: &IMFSample) -> Option<i64> {
    unsafe { sample.GetSampleDuration() }
        .ok()
        .filter(|d| *d > 0)
        .map(|d| d / 10)
}
