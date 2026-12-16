use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::{Codec, Direction};
use cudarc::driver::CudaContext;
use kodecs_nvenc::cuvid::Api as CuvidApi;

use super::decoder::ContextScope;
use super::encode_api::{EncodeApi, Session};
use super::probe::cuvid_codec;

pub const INSTANCE_BOUND: u32 = 32;
const PROBE_WIDTH: u32 = 640;
const PROBE_HEIGHT: u32 = 360;
const PROBE_SURFACES: u64 = 4;

type Key = (Direction, Codec);

#[derive(Default)]
pub(crate) struct Limits {
    map: Mutex<HashMap<Key, u32>>,
}

impl Limits {
    pub(crate) fn get(&self, key: &Key) -> Option<u32> {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .copied()
    }

    pub(crate) fn insert(&self, key: Key, limit: u32) {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, limit);
    }
}

pub(crate) fn global() -> &'static Arc<Limits> {
    static LIMITS: OnceLock<Arc<Limits>> = OnceLock::new();
    LIMITS.get_or_init(|| Arc::new(Limits::default()))
}

pub(crate) enum AnyApi {
    Cuvid(&'static CuvidApi),
    Encode(&'static EncodeApi),
}

pub(crate) fn measure(
    direction: Direction,
    codec: &Codec,
    api: Option<&AnyApi>,
    context: &Arc<CudaContext>,
) -> u32 {
    match (direction, api) {
        (Direction::Decode, Some(AnyApi::Cuvid(cuvid))) => decode_limit(cuvid, context, codec),
        (Direction::Encode, Some(AnyApi::Encode(encode))) => encode_limit(encode, context),
        _ => 0,
    }
}

fn decode_limit(api: &CuvidApi, context: &CudaContext, codec: &Codec) -> u32 {
    let Some(cu_codec) = cuvid_codec(codec) else {
        return 0;
    };
    let _scope = ContextScope::enter(context);
    let mut held: Vec<kodecs_nvenc::sys::cuviddec::CUvideodecoder> = Vec::new();
    while (held.len() as u32) < INSTANCE_BOUND {
        let mut info: kodecs_nvenc::sys::cuviddec::CUVIDDECODECREATEINFO =
            unsafe { std::mem::zeroed() };
        info.ulWidth = u64::from(PROBE_WIDTH);
        info.ulHeight = u64::from(PROBE_HEIGHT);
        info.ulMaxWidth = info.ulWidth;
        info.ulMaxHeight = info.ulHeight;
        info.ulTargetWidth = info.ulWidth;
        info.ulTargetHeight = info.ulHeight;
        info.ulNumDecodeSurfaces = PROBE_SURFACES;
        info.ulNumOutputSurfaces = 1;
        info.CodecType = cu_codec;
        info.ChromaFormat =
            kodecs_nvenc::sys::cuviddec::cudaVideoChromaFormat::cudaVideoChromaFormat_420;
        info.OutputFormat =
            kodecs_nvenc::sys::cuviddec::cudaVideoSurfaceFormat::cudaVideoSurfaceFormat_NV12;
        info.DeinterlaceMode =
            kodecs_nvenc::sys::cuviddec::cudaVideoDeinterlaceMode::cudaVideoDeinterlaceMode_Weave;
        info.ulCreationFlags =
            kodecs_nvenc::sys::cuviddec::cudaVideoCreateFlags::cudaVideoCreate_PreferCUVID as u64;
        info.display_area.right = PROBE_WIDTH as i16;
        info.display_area.bottom = PROBE_HEIGHT as i16;
        let mut decoder: kodecs_nvenc::sys::cuviddec::CUvideodecoder = std::ptr::null_mut();
        if unsafe { (api.create_decoder)(&mut decoder, &mut info) }.0 != 0 {
            break;
        }
        held.push(decoder);
    }
    let count = held.len() as u32;
    for decoder in held {
        unsafe { (api.destroy_decoder)(decoder) };
    }
    from_count(count)
}

fn encode_limit(api: &'static EncodeApi, context: &Arc<CudaContext>) -> u32 {
    let mut held = Vec::new();
    while (held.len() as u32) < INSTANCE_BOUND {
        match Session::open(api, context.clone()) {
            Ok(session) => held.push(session),
            Err(_) => break,
        }
    }
    from_count(held.len() as u32)
}

fn from_count(count: u32) -> u32 {
    if count >= INSTANCE_BOUND {
        0
    } else {
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_at_the_bound_is_an_open_limit() {
        assert_eq!(from_count(INSTANCE_BOUND), 0);
        assert_eq!(from_count(3), 3);
    }

    #[test]
    fn a_measured_limit_is_stored_once_and_read_back() {
        let limits = Limits::default();
        let key = (Direction::Encode, Codec::H264);
        assert_eq!(limits.get(&key), None);
        limits.insert((Direction::Encode, Codec::H264), 7);
        assert_eq!(limits.get(&key), Some(7));
    }
}
