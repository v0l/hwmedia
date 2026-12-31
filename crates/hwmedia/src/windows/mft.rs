use std::sync::mpsc::{channel, SendError, Sender};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::Error;
use windows::core::{Interface, GUID};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaType, IMFShutdown, IMFTransform, MFCreateMediaType,
    MFMediaType_Video, MFTEnumEx, MFVideoInterlace_Progressive, MFT_ENUM_FLAG,
    MFT_REGISTER_TYPE_INFO, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
};
use windows::Win32::System::Com::CoTaskMemFree;

use crate::windows::com::{os, set_size};

pub(crate) fn enumerate(
    category: GUID,
    flags: MFT_ENUM_FLAG,
    input: Option<(GUID, GUID)>,
    output: Option<(GUID, GUID)>,
) -> Result<Vec<IMFActivate>, Error> {
    let input = input.map(|(major, sub)| MFT_REGISTER_TYPE_INFO {
        guidMajorType: major,
        guidSubtype: sub,
    });
    let output = output.map(|(major, sub)| MFT_REGISTER_TYPE_INFO {
        guidMajorType: major,
        guidSubtype: sub,
    });
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        MFTEnumEx(
            category,
            flags,
            input.as_ref().map(|v| v as *const _),
            output.as_ref().map(|v| v as *const _),
            &mut list,
            &mut count,
        )
        .map_err(|e| os("MFTEnumEx", e))?;
    }
    let mut out = Vec::new();
    for i in 0..count as usize {
        if let Some(activate) = unsafe { (*list.add(i)).take() } {
            out.push(activate);
        }
    }
    if !list.is_null() {
        unsafe { CoTaskMemFree(Some(list as *const _)) };
    }
    Ok(out)
}

pub(crate) fn friendly_name(activate: &IMFActivate) -> String {
    use windows::core::PWSTR;
    use windows::Win32::Media::MediaFoundation::MFT_FRIENDLY_NAME_Attribute;
    let mut text = PWSTR::null();
    let mut len = 0u32;
    unsafe {
        if activate
            .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut text, &mut len)
            .is_err()
        {
            return String::new();
        }
        let name = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0 as *const _));
        name
    }
}

pub(crate) fn video_type(
    subtype: GUID,
    width: u32,
    height: u32,
    fps: (u32, u32),
    bitrate: u32,
) -> Result<IMFMediaType, Error> {
    unsafe {
        let t = MFCreateMediaType().map_err(|e| os("MFCreateMediaType", e))?;
        let ok = |r: windows::core::Result<()>| r.map_err(|e| os("media type", e));
        ok(t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video))?;
        ok(t.SetGUID(&MF_MT_SUBTYPE, &subtype))?;
        ok(t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32))?;
        set_size(
            &t.cast::<IMFAttributes>().map_err(|e| os("cast", e))?,
            &MF_MT_FRAME_SIZE,
            width,
            height,
        )?;
        if fps.0 != 0 {
            set_size(
                &t.cast::<IMFAttributes>().map_err(|e| os("cast", e))?,
                &MF_MT_FRAME_RATE,
                fps.0,
                fps.1.max(1),
            )?;
        }
        set_size(
            &t.cast::<IMFAttributes>().map_err(|e| os("cast", e))?,
            &MF_MT_PIXEL_ASPECT_RATIO,
            1,
            1,
        )?;
        if bitrate != 0 {
            ok(t.SetUINT32(&MF_MT_AVG_BITRATE, bitrate))?;
        }
        Ok(t)
    }
}

pub(crate) fn audio_type(
    subtype: &GUID,
    sample_rate: u32,
    channels: u16,
    bitrate_bps: u32,
) -> Result<IMFMediaType, Error> {
    use windows::Win32::Media::MediaFoundation::{
        MFAudioFormat_AAC, MFAudioFormat_Float, MFAudioFormat_PCM, MFMediaType_Audio,
        MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
        MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    };
    unsafe {
        let t = MFCreateMediaType().map_err(|e| os("MFCreateMediaType", e))?;
        let ok = |r: windows::core::Result<()>| r.map_err(|e| os("audio type", e));
        ok(t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio))?;
        ok(t.SetGUID(&MF_MT_SUBTYPE, subtype))?;
        ok(t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate))?;
        ok(t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(channels)))?;
        let bits = if *subtype == MFAudioFormat_Float {
            32
        } else {
            16
        };
        ok(t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, bits))?;
        if *subtype == MFAudioFormat_Float || *subtype == MFAudioFormat_PCM {
            let align = u32::from(channels) * bits / 8;
            ok(t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, align))?;
            ok(t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, align * sample_rate))?;
        }
        if *subtype == MFAudioFormat_AAC {
            ok(t.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0))?;
            if bitrate_bps != 0 {
                ok(t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bitrate_bps / 8))?;
            }
        }
        Ok(t)
    }
}

pub(crate) struct Activated(Option<(IMFTransform, IMFActivate)>, IMFTransform);

impl std::ops::Deref for Activated {
    type Target = IMFTransform;

    fn deref(&self) -> &IMFTransform {
        &self.1
    }
}

const LATE_WORK_GRACE: Duration = Duration::from_millis(500);

static RETIRED: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

fn count_retired(change: impl FnOnce(&mut usize)) {
    let mut count = RETIRED
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    change(&mut count);
    RETIRED.1.notify_all();
}

pub(crate) fn wait_for_retired() -> bool {
    let mut count = RETIRED
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let waited = *count > 0;
    let deadline = Instant::now() + LATE_WORK_GRACE * 4;
    while *count > 0 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        count = RETIRED
            .1
            .wait_timeout(count, left)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
    waited
}

struct Retired(Instant, IMFTransform, IMFActivate);

impl Drop for Retired {
    fn drop(&mut self) {
        unsafe {
            if let Ok(shutdown) = self.1.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
            let _ = self.2.ShutdownObject();
        }
    }
}

unsafe impl Send for Retired {}

fn retire(transform: IMFTransform, activate: IMFActivate) {
    static REAPER: OnceLock<Option<Sender<Retired>>> = OnceLock::new();
    let reaper = REAPER.get_or_init(|| {
        let (tx, rx) = channel::<Retired>();
        std::thread::Builder::new()
            .name("hwmedia-mft-reaper".into())
            .spawn(move || {
                let _ = crate::windows::com::init();
                for retired in rx {
                    std::thread::sleep(
                        (retired.0 + LATE_WORK_GRACE).saturating_duration_since(Instant::now()),
                    );
                    drop(retired);
                    count_retired(|n| *n -= 1);
                }
            })
            .ok()
            .map(|_| tx)
    });
    let retired = Retired(Instant::now(), transform, activate);
    match reaper {
        Some(tx) => {
            count_retired(|n| *n += 1);
            if let Err(SendError(unsent)) = tx.send(retired) {
                count_retired(|n| *n -= 1);
                std::mem::forget(unsent);
            }
        }
        None => std::mem::forget(retired),
    }
}

impl Drop for Activated {
    fn drop(&mut self) {
        let Some((transform, activate)) = self.0.take() else {
            return;
        };
        retire(transform, activate);
    }
}

pub(crate) fn activate(activate: &IMFActivate) -> Result<Activated, Error> {
    unsafe {
        activate
            .ActivateObject::<IMFTransform>()
            .map(|t| Activated(Some((t.clone(), activate.clone())), t))
            .map_err(|e| os("ActivateObject", e))
    }
}
