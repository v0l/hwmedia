use std::mem::size_of;

use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName,
};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    AUDCLNT_E_UNSUPPORTED_FORMAT, AUDCLNT_SHAREMODE_EXCLUSIVE, DEVICE_STATE_ACTIVE, IAudioClient,
    IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, PKEY_AudioEndpoint_FormFactor,
    PKEY_AudioEngine_DeviceFormat, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
    eConsole, eRender,
};
use windows::Win32::Media::KernelStreaming::{
    KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL, KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS,
    KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS_ATMOS,
    KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_MLP, KSDATAFORMAT_SUBTYPE_IEC61937_DTS,
    KSDATAFORMAT_SUBTYPE_IEC61937_DTS_HD, WAVE_FORMAT_EXTENSIBLE,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{BSTR, GUID, PWSTR};

use super::wasapi::{
    DeviceFormat, Hresult, Iec61937, Probe, WasapiApi, channel_mask, container_bits,
};

impl Iec61937 {
    pub fn guid(self) -> GUID {
        match self {
            Iec61937::DolbyDigital => KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL,
            Iec61937::DolbyDigitalPlus => KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS,
            Iec61937::DolbyDigitalPlusAtmos => {
                KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS_ATMOS
            }
            Iec61937::Dts => KSDATAFORMAT_SUBTYPE_IEC61937_DTS,
            Iec61937::DtsHd => KSDATAFORMAT_SUBTYPE_IEC61937_DTS_HD,
            Iec61937::DolbyMlp => KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_MLP,
        }
    }
}

pub struct SystemWasapi;

fn code(e: windows::core::Error) -> Hresult {
    e.code().0
}

fn enumerator() -> Result<IMMDeviceEnumerator, Hresult> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(code)
    }
}

fn take_id(id: PWSTR) -> Result<String, Hresult> {
    let text = unsafe { id.to_string() };
    unsafe { CoTaskMemFree(Some(id.0 as *const _)) };
    text.map_err(|_| windows::Win32::Foundation::E_FAIL.0)
}

fn device(id: &str) -> Result<IMMDevice, Hresult> {
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        enumerator()?
            .GetDevice(windows::core::PCWSTR(wide.as_ptr()))
            .map_err(code)
    }
}

fn property(id: &str, key: &PROPERTYKEY) -> Result<PROPVARIANT, Hresult> {
    unsafe {
        let store = device(id)?.OpenPropertyStore(STGM_READ).map_err(code)?;
        store.GetValue(key).map_err(code)
    }
}

impl WasapiApi for SystemWasapi {
    fn default_endpoint(&self) -> Result<Option<String>, Hresult> {
        unsafe {
            match enumerator()?.GetDefaultAudioEndpoint(eRender, eConsole) {
                Ok(device) => take_id(device.GetId().map_err(code)?).map(Some),
                Err(e) if e.code() == windows::Win32::Foundation::ERROR_NOT_FOUND.to_hresult() => {
                    Ok(None)
                }
                Err(e) => Err(code(e)),
            }
        }
    }

    fn endpoints(&self) -> Result<Vec<String>, Hresult> {
        unsafe {
            let list = enumerator()?
                .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
                .map_err(code)?;
            let count = list.GetCount().map_err(code)?;
            (0..count)
                .map(|i| take_id(list.Item(i).map_err(code)?.GetId().map_err(code)?))
                .collect()
        }
    }

    fn name(&self, id: &str) -> Result<String, Hresult> {
        let value = property(id, &PKEY_Device_FriendlyName)?;
        BSTR::try_from(&value).map(|s| s.to_string()).map_err(code)
    }

    fn form_factor(&self, id: &str) -> Result<u32, Hresult> {
        let value = property(id, &PKEY_AudioEndpoint_FormFactor)?;
        u32::try_from(&value).map_err(code)
    }

    fn enumerator(&self, id: &str) -> Result<String, Hresult> {
        let value = property(id, &PKEY_Device_EnumeratorName)?;
        BSTR::try_from(&value).map(|s| s.to_string()).map_err(code)
    }

    fn device_format(&self, id: &str) -> Result<DeviceFormat, Hresult> {
        let value = property(id, &PKEY_AudioEngine_DeviceFormat)?;
        let blob = unsafe {
            let inner = &value.Anonymous.Anonymous;
            if inner.vt != VT_BLOB {
                return Err(windows::Win32::Foundation::E_UNEXPECTED.0);
            }
            let blob = &inner.Anonymous.blob;
            std::slice::from_raw_parts(blob.pBlobData, blob.cbSize as usize).to_vec()
        };
        DeviceFormat::parse_waveformatex(&blob).ok_or(windows::Win32::Foundation::E_UNEXPECTED.0)
    }

    fn exclusive_supports(&self, id: &str, probe: Probe) -> Result<bool, Hresult> {
        let mask =
            channel_mask(probe.channels).ok_or(windows::Win32::Foundation::E_INVALIDARG.0)?;
        let bits = container_bits();
        let block = probe.channels * bits / 8;
        let format = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
                nChannels: probe.channels,
                nSamplesPerSec: probe.rate,
                nAvgBytesPerSec: probe.rate * u32::from(block),
                nBlockAlign: block,
                wBitsPerSample: bits,
                cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: bits,
            },
            dwChannelMask: mask,
            SubFormat: probe.subtype.guid(),
        };
        unsafe {
            let client: IAudioClient = device(id)?.Activate(CLSCTX_ALL, None).map_err(code)?;
            let result = client.IsFormatSupported(
                AUDCLNT_SHAREMODE_EXCLUSIVE,
                &format as *const WAVEFORMATEXTENSIBLE as *const WAVEFORMATEX,
                None,
            );
            if result.is_ok() {
                Ok(result.0 == 0)
            } else if result == AUDCLNT_E_UNSUPPORTED_FORMAT {
                Ok(false)
            } else {
                Err(result.0)
            }
        }
    }
}
