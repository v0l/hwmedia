use std::sync::Arc;

use crate::Codec;
use cudarc::driver::CudaContext;
use kodecs_nvenc::cuvid::Api as CuvidApi;
use kodecs_nvenc::sys::cuviddec::{
    cudaVideoChromaFormat, cudaVideoCreateFlags, cudaVideoDeinterlaceMode, cudaVideoSurfaceFormat,
    CUvideodecoder, CUVIDDECODECREATEINFO,
};

use super::decoder::ContextScope;
use super::encode_api::{EncodeApi, Session};
use super::probe::cuvid_codec;

pub const INSTANCE_BOUND: u32 = 32;
const PROBE_WIDTH: u32 = 640;
const PROBE_HEIGHT: u32 = 360;
const PROBE_SURFACES: u64 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeasuredLimit {
    Refused(u32),
    NoneWithin(u32),
}

impl MeasuredLimit {
    pub fn from_count(count: u32) -> Self {
        if count >= INSTANCE_BOUND {
            MeasuredLimit::NoneWithin(INSTANCE_BOUND)
        } else {
            MeasuredLimit::Refused(count)
        }
    }

    pub fn max_instances(self) -> u32 {
        match self {
            MeasuredLimit::Refused(n) => n,
            MeasuredLimit::NoneWithin(_) => 0,
        }
    }
}

pub(crate) fn decode_limit(api: &CuvidApi, context: &CudaContext, codec: &Codec) -> MeasuredLimit {
    let Some(cu_codec) = cuvid_codec(codec) else {
        return MeasuredLimit::Refused(0);
    };
    let _scope = ContextScope::enter(context);
    let mut held: Vec<CUvideodecoder> = Vec::new();
    while (held.len() as u32) < INSTANCE_BOUND {
        let mut info: CUVIDDECODECREATEINFO = unsafe { std::mem::zeroed() };
        info.ulWidth = u64::from(PROBE_WIDTH);
        info.ulHeight = u64::from(PROBE_HEIGHT);
        info.ulMaxWidth = info.ulWidth;
        info.ulMaxHeight = info.ulHeight;
        info.ulTargetWidth = info.ulWidth;
        info.ulTargetHeight = info.ulHeight;
        info.ulNumDecodeSurfaces = PROBE_SURFACES;
        info.ulNumOutputSurfaces = 1;
        info.CodecType = cu_codec;
        info.ChromaFormat = cudaVideoChromaFormat::cudaVideoChromaFormat_420;
        info.OutputFormat = cudaVideoSurfaceFormat::cudaVideoSurfaceFormat_NV12;
        info.DeinterlaceMode = cudaVideoDeinterlaceMode::cudaVideoDeinterlaceMode_Weave;
        info.ulCreationFlags = cudaVideoCreateFlags::cudaVideoCreate_PreferCUVID as u64;
        info.display_area.right = PROBE_WIDTH as i16;
        info.display_area.bottom = PROBE_HEIGHT as i16;
        let mut decoder: CUvideodecoder = std::ptr::null_mut();
        if unsafe { (api.create_decoder)(&mut decoder, &mut info) }.0 != 0 {
            break;
        }
        held.push(decoder);
    }
    let count = held.len() as u32;
    for decoder in held {
        unsafe { (api.destroy_decoder)(decoder) };
    }
    MeasuredLimit::from_count(count)
}

pub(crate) fn encode_limit(api: &'static EncodeApi, context: &Arc<CudaContext>) -> MeasuredLimit {
    let mut held = Vec::new();
    while (held.len() as u32) < INSTANCE_BOUND {
        match Session::open(api, context.clone()) {
            Ok(session) => held.push(session),
            Err(_) => break,
        }
    }
    MeasuredLimit::from_count(held.len() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_below_the_bound_is_a_refusal_and_the_bound_is_no_limit() {
        assert_eq!(MeasuredLimit::from_count(3), MeasuredLimit::Refused(3));
        assert_eq!(MeasuredLimit::from_count(3).max_instances(), 3);
        assert_eq!(
            MeasuredLimit::from_count(INSTANCE_BOUND),
            MeasuredLimit::NoneWithin(INSTANCE_BOUND)
        );
        assert_eq!(MeasuredLimit::from_count(INSTANCE_BOUND).max_instances(), 0);
    }
}
