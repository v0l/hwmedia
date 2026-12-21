use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::NonNull;

use objc2_core_audio::{
    kAudioDevicePropertyStreams, kAudioDevicePropertyTransportType,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyDevices,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyName, kAudioObjectPropertyScopeGlobal,
    kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
    kAudioStreamPropertyAvailablePhysicalFormats, AudioObjectGetPropertyData,
    AudioObjectGetPropertyDataSize, AudioObjectPropertyAddress, AudioStreamRangedDescription,
};
use objc2_core_foundation::CFString;

use super::apple::{CoreAudioApi, PhysicalFormat, Status};

pub struct HalApi;

fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

fn size_of_property(object: u32, mut addr: AudioObjectPropertyAddress) -> Result<u32, Status> {
    let mut size = 0u32;
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            object,
            NonNull::from(&mut addr),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
        )
    };
    if status == 0 {
        Ok(size)
    } else {
        Err(status)
    }
}

fn read_into<T>(
    object: u32,
    mut addr: AudioObjectPropertyAddress,
    out: &mut [T],
) -> Result<(), Status> {
    if out.is_empty() {
        return Ok(());
    }
    let mut size = std::mem::size_of_val(&*out) as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&mut addr),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(out.as_mut_ptr().cast::<c_void>()),
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(status)
    }
}

fn read_array<T: Default + Clone>(
    object: u32,
    addr: AudioObjectPropertyAddress,
) -> Result<Vec<T>, Status> {
    let bytes = size_of_property(object, address(addr.mSelector, addr.mScope))? as usize;
    let mut out = vec![T::default(); bytes / size_of::<T>()];
    read_into(object, addr, &mut out)?;
    Ok(out)
}

fn read_scalar(object: u32, addr: AudioObjectPropertyAddress) -> Result<u32, Status> {
    let mut value = [0u32];
    read_into(object, addr, &mut value)?;
    Ok(value[0])
}

impl CoreAudioApi for HalApi {
    fn default_output(&self) -> Result<u32, Status> {
        read_scalar(
            kAudioObjectSystemObject as u32,
            address(
                kAudioHardwarePropertyDefaultOutputDevice,
                kAudioObjectPropertyScopeGlobal,
            ),
        )
    }

    fn devices(&self) -> Result<Vec<u32>, Status> {
        read_array(
            kAudioObjectSystemObject as u32,
            address(
                kAudioHardwarePropertyDevices,
                kAudioObjectPropertyScopeGlobal,
            ),
        )
    }

    fn name(&self, device: u32) -> Result<String, Status> {
        let mut raw = [std::ptr::null::<CFString>()];
        read_into(
            device,
            address(kAudioObjectPropertyName, kAudioObjectPropertyScopeGlobal),
            &mut raw,
        )?;
        let ptr = NonNull::new(raw[0].cast_mut()).ok_or(-1)?;
        let string = unsafe { objc2_core_foundation::CFRetained::from_raw(ptr) };
        Ok(string.to_string())
    }

    fn transport(&self, device: u32) -> Result<u32, Status> {
        read_scalar(
            device,
            address(
                kAudioDevicePropertyTransportType,
                kAudioObjectPropertyScopeGlobal,
            ),
        )
    }

    fn output_streams(&self, device: u32) -> Result<Vec<u32>, Status> {
        read_array(
            device,
            address(kAudioDevicePropertyStreams, kAudioObjectPropertyScopeOutput),
        )
    }

    fn physical_formats(&self, stream: u32) -> Result<Vec<PhysicalFormat>, Status> {
        let addr = address(
            kAudioStreamPropertyAvailablePhysicalFormats,
            kAudioObjectPropertyScopeGlobal,
        );
        let bytes = size_of_property(stream, address(addr.mSelector, addr.mScope))? as usize;
        let count = bytes / size_of::<AudioStreamRangedDescription>();
        let mut raw: Vec<AudioStreamRangedDescription> = Vec::with_capacity(count);
        let mut size = bytes as u32;
        let mut a = addr;
        let status = unsafe {
            AudioObjectGetPropertyData(
                stream,
                NonNull::from(&mut a),
                0,
                std::ptr::null(),
                NonNull::from(&mut size),
                NonNull::new_unchecked(raw.as_mut_ptr().cast::<c_void>()),
            )
        };
        if status != 0 {
            return Err(status);
        }
        unsafe { raw.set_len(size as usize / size_of::<AudioStreamRangedDescription>()) };
        Ok(raw
            .iter()
            .map(|r| PhysicalFormat {
                format_id: r.mFormat.mFormatID,
                sample_rate: r.mFormat.mSampleRate,
                rate_min: r.mSampleRateRange.mMinimum,
                rate_max: r.mSampleRateRange.mMaximum,
                channels: r.mFormat.mChannelsPerFrame,
                bits: r.mFormat.mBitsPerChannel,
            })
            .collect())
    }
}
