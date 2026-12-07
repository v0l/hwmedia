use crate::{Error, RateControl};
use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_PeakConstrainedVBR,
    eAVEncCommonRateControlMode_Quality, ICodecAPI,
};

use crate::windows::com::{os, variant_u32};

pub(crate) fn rate_control_value(mode: RateControl) -> u32 {
    match mode {
        RateControl::Cbr => eAVEncCommonRateControlMode_CBR.0 as u32,
        RateControl::Vbr => eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32,
        RateControl::ConstantQuality => eAVEncCommonRateControlMode_Quality.0 as u32,
    }
}

pub(crate) fn set_u32(api: &ICodecAPI, key: &GUID, value: u32) -> Result<(), Error> {
    let v = variant_u32(value);
    unsafe { api.SetValue(key, &v) }.map_err(|e| os("ICodecAPI::SetValue", e))
}

pub(crate) fn try_u32(api: &ICodecAPI, key: &GUID, value: u32) -> bool {
    set_u32(api, key, value).is_ok()
}
