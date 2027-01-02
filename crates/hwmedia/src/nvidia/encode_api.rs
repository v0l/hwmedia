use std::ffi::c_void;
use std::sync::OnceLock;

use kodecs_nvenc::sys::nvEncodeAPI::{
    GUID, NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION, NVENCAPI_VERSION,
    NV_ENCODE_API_FUNCTION_LIST, NV_ENCODE_API_FUNCTION_LIST_VER, NV_ENC_BUFFER_FORMAT,
    NV_ENC_CAPS, NV_ENC_CAPS_PARAM, NV_ENC_CAPS_PARAM_VER, NV_ENC_CREATE_BITSTREAM_BUFFER,
    NV_ENC_CREATE_INPUT_BUFFER, NV_ENC_DEVICE_TYPE, NV_ENC_INITIALIZE_PARAMS,
    NV_ENC_LOCK_BITSTREAM, NV_ENC_LOCK_INPUT_BUFFER, NV_ENC_MAP_INPUT_RESOURCE,
    NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER,
    NV_ENC_PIC_PARAMS, NV_ENC_PRESET_CONFIG, NV_ENC_REGISTER_RESOURCE, NV_ENC_TUNING_INFO,
};

use crate::Error;
use kodecs_nvenc::sys::nvEncodeAPI::_NVENCSTATUS as NVENCSTATUS;

type Status = u32;

type OpenSessionEx =
    unsafe extern "C" fn(*mut NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, *mut *mut c_void) -> Status;
type GuidCount = unsafe extern "C" fn(*mut c_void, *mut u32) -> Status;
type GuidList = unsafe extern "C" fn(*mut c_void, *mut GUID, u32, *mut u32) -> Status;
type GuidCountFor = unsafe extern "C" fn(*mut c_void, GUID, *mut u32) -> Status;
type GuidListFor = unsafe extern "C" fn(*mut c_void, GUID, *mut GUID, u32, *mut u32) -> Status;
type InputFormats =
    unsafe extern "C" fn(*mut c_void, GUID, *mut NV_ENC_BUFFER_FORMAT, u32, *mut u32) -> Status;
type GetCaps = unsafe extern "C" fn(*mut c_void, GUID, *mut NV_ENC_CAPS_PARAM, *mut i32) -> Status;
type PresetEx = unsafe extern "C" fn(
    *mut c_void,
    GUID,
    GUID,
    NV_ENC_TUNING_INFO,
    *mut NV_ENC_PRESET_CONFIG,
) -> Status;
type Initialize = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_INITIALIZE_PARAMS) -> Status;
type CreateInput = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_CREATE_INPUT_BUFFER) -> Status;
type DestroyBuffer = unsafe extern "C" fn(*mut c_void, *mut c_void) -> Status;
type CreateBitstream =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_CREATE_BITSTREAM_BUFFER) -> Status;
type LockInput = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_LOCK_INPUT_BUFFER) -> Status;
type Encode = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_PIC_PARAMS) -> Status;
type LockBitstream = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_LOCK_BITSTREAM) -> Status;
type Destroy = unsafe extern "C" fn(*mut c_void) -> Status;
type Register = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_REGISTER_RESOURCE) -> Status;
type MapInput = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_MAP_INPUT_RESOURCE) -> Status;
type MaxVersion = unsafe extern "C" fn(*mut u32) -> Status;
type CreateInstance = unsafe extern "C" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> Status;

pub const NV_ENC_SUCCESS: u32 = 0;

pub const ENCODE_LIBRARIES: &[&str] = &["libnvidia-encode.so.1", "libnvidia-encode.so"];

pub fn library_loads(names: &[&str]) -> bool {
    names
        .iter()
        .any(|name| unsafe { libloading::Library::new(*name) }.is_ok())
}

const SDK13_API_VERSION: u32 = 13;
const STRUCT_MARK: u32 = 0x7 << 28;
const STRUCT_EXTENDED: u32 = 1 << 31;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Revision {
    Sdk12,
    Sdk13,
}

fn stamp(revision: Revision, sdk12: u32, sdk13_struct: u32) -> u32 {
    match revision {
        Revision::Sdk12 => sdk12,
        Revision::Sdk13 => {
            SDK13_API_VERSION | (sdk13_struct << 16) | STRUCT_MARK | (sdk12 & STRUCT_EXTENDED)
        }
    }
}

pub struct EncodeApi {
    pub revision: Revision,
    pub open_session_ex: OpenSessionEx,
    pub guid_count: GuidCount,
    pub guids: GuidList,
    pub profile_count: GuidCountFor,
    pub profiles: GuidListFor,
    pub input_format_count: GuidCountFor,
    pub input_formats: InputFormats,
    pub caps: GetCaps,
    pub preset_ex: PresetEx,
    pub initialize: Initialize,
    pub create_input: CreateInput,
    pub destroy_input: DestroyBuffer,
    pub create_bitstream: CreateBitstream,
    pub destroy_bitstream: DestroyBuffer,
    pub lock_input: LockInput,
    pub unlock_input: DestroyBuffer,
    pub encode: Encode,
    pub lock_bitstream: LockBitstream,
    pub unlock_bitstream: DestroyBuffer,
    pub destroy: Destroy,
    pub register_resource: Register,
    pub unregister_resource: DestroyBuffer,
    pub map_input: MapInput,
    pub unmap_input: DestroyBuffer,
}

unsafe fn erase<T: Copy, U>(f: Option<T>) -> Option<U> {
    f.map(|f| unsafe { std::mem::transmute_copy::<T, U>(&f) })
}

impl EncodeApi {
    pub fn get() -> Result<&'static EncodeApi, String> {
        static API: OnceLock<Result<EncodeApi, String>> = OnceLock::new();
        API.get_or_init(|| Self::load(ENCODE_LIBRARIES))
            .as_ref()
            .map_err(Clone::clone)
    }

    pub fn get_from(names: &[&str]) -> Result<&'static EncodeApi, String> {
        if names == ENCODE_LIBRARIES {
            return Self::get();
        }
        Self::load(names).map(|api| &*Box::leak(Box::new(api)))
    }

    fn load(names: &[&str]) -> Result<EncodeApi, String> {
        let library = names
            .iter()
            .find_map(|name| unsafe { libloading::Library::new(*name) }.ok())
            .ok_or_else(|| "libnvidia-encode is not installed".to_string())?;
        let library: &'static libloading::Library = Box::leak(Box::new(library));
        let (max_version, create_instance): (MaxVersion, CreateInstance) = unsafe {
            (
                *library
                    .get::<MaxVersion>(b"NvEncodeAPIGetMaxSupportedVersion")
                    .map_err(|e| e.to_string())?,
                *library
                    .get::<CreateInstance>(b"NvEncodeAPICreateInstance")
                    .map_err(|e| e.to_string())?,
            )
        };
        let mut version = 0u32;
        let status = unsafe { max_version(&mut version) };
        if status != NV_ENC_SUCCESS {
            return Err(format!(
                "NvEncodeAPIGetMaxSupportedVersion returned {status}"
            ));
        }
        if (version >> 4, version & 0xf) < (NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION) {
            return Err(format!(
                "driver supports NVENC {}.{}, need {}.{}",
                version >> 4,
                version & 0xf,
                NVENCAPI_MAJOR_VERSION,
                NVENCAPI_MINOR_VERSION
            ));
        }
        let revision = if (version >> 4) >= SDK13_API_VERSION {
            Revision::Sdk13
        } else {
            Revision::Sdk12
        };
        let mut list = NV_ENCODE_API_FUNCTION_LIST {
            version: stamp(revision, NV_ENCODE_API_FUNCTION_LIST_VER, 2),
            ..Default::default()
        };
        let status = unsafe { create_instance(&mut list) };
        if status != NV_ENC_SUCCESS {
            return Err(format!("NvEncodeAPICreateInstance returned {status}"));
        }
        macro_rules! pick {
            ($field:ident) => {
                unsafe { erase(list.$field) }
                    .ok_or_else(|| format!("driver table lacks {}", stringify!($field)))?
            };
        }
        Ok(EncodeApi {
            revision,
            open_session_ex: pick!(nvEncOpenEncodeSessionEx),
            guid_count: pick!(nvEncGetEncodeGUIDCount),
            guids: pick!(nvEncGetEncodeGUIDs),
            profile_count: pick!(nvEncGetEncodeProfileGUIDCount),
            profiles: pick!(nvEncGetEncodeProfileGUIDs),
            input_format_count: pick!(nvEncGetInputFormatCount),
            input_formats: pick!(nvEncGetInputFormats),
            caps: pick!(nvEncGetEncodeCaps),
            preset_ex: pick!(nvEncGetEncodePresetConfigEx),
            initialize: pick!(nvEncInitializeEncoder),
            create_input: pick!(nvEncCreateInputBuffer),
            destroy_input: pick!(nvEncDestroyInputBuffer),
            create_bitstream: pick!(nvEncCreateBitstreamBuffer),
            destroy_bitstream: pick!(nvEncDestroyBitstreamBuffer),
            lock_input: pick!(nvEncLockInputBuffer),
            unlock_input: pick!(nvEncUnlockInputBuffer),
            encode: pick!(nvEncEncodePicture),
            lock_bitstream: pick!(nvEncLockBitstream),
            unlock_bitstream: pick!(nvEncUnlockBitstream),
            destroy: pick!(nvEncDestroyEncoder),
            register_resource: pick!(nvEncRegisterResource),
            unregister_resource: pick!(nvEncUnregisterResource),
            map_input: pick!(nvEncMapInputResource),
            unmap_input: pick!(nvEncUnmapInputResource),
        })
    }
}

fn session_refusal(status: Status) -> Error {
    let message = format!("nvEncOpenEncodeSessionEx returned {status}");
    if status == NVENCSTATUS::NV_ENC_ERR_OUT_OF_MEMORY as Status
        || status == NVENCSTATUS::NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY as Status
    {
        Error::resource_limit(message)
    } else {
        Error::platform(i64::from(status), message)
    }
}

pub struct Session {
    pub api: &'static EncodeApi,
    pub handle: *mut c_void,
    pub context: std::sync::Arc<cudarc::driver::CudaContext>,
}

unsafe impl Send for Session {}

impl Session {
    pub fn open(
        api: &'static EncodeApi,
        context: std::sync::Arc<cudarc::driver::CudaContext>,
    ) -> Result<Self, Error> {
        let revision = api.revision;
        let mut params = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
            version: stamp(revision, NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER, 1),
            deviceType: NV_ENC_DEVICE_TYPE::NV_ENC_DEVICE_TYPE_CUDA,
            device: context.cu_ctx().cast(),
            apiVersion: match revision {
                Revision::Sdk12 => NVENCAPI_VERSION,
                Revision::Sdk13 => SDK13_API_VERSION,
            },
            ..unsafe { std::mem::zeroed() }
        };
        let mut handle = std::ptr::null_mut();
        let status = unsafe { (api.open_session_ex)(&mut params, &mut handle) };
        if status != NV_ENC_SUCCESS {
            if !handle.is_null() {
                unsafe { (api.destroy)(handle) };
            }
            return Err(session_refusal(status));
        }
        Ok(Self {
            api,
            handle,
            context,
        })
    }

    pub fn stamp(&self, sdk12: u32, sdk13_struct: u32) -> u32 {
        stamp(self.api.revision, sdk12, sdk13_struct)
    }

    pub fn encode_guids(&self) -> Vec<GUID> {
        let mut count = 0u32;
        if unsafe { (self.api.guid_count)(self.handle, &mut count) } != NV_ENC_SUCCESS || count == 0
        {
            return Vec::new();
        }
        let mut list = vec![GUID::default(); count as usize];
        let mut got = 0u32;
        if unsafe { (self.api.guids)(self.handle, list.as_mut_ptr(), count, &mut got) }
            != NV_ENC_SUCCESS
        {
            return Vec::new();
        }
        list.truncate(got as usize);
        list
    }

    pub fn profile_guids(&self, codec: GUID) -> Vec<GUID> {
        let mut count = 0u32;
        if unsafe { (self.api.profile_count)(self.handle, codec, &mut count) } != NV_ENC_SUCCESS
            || count == 0
        {
            return Vec::new();
        }
        let mut list = vec![GUID::default(); count as usize];
        let mut got = 0u32;
        if unsafe { (self.api.profiles)(self.handle, codec, list.as_mut_ptr(), count, &mut got) }
            != NV_ENC_SUCCESS
        {
            return Vec::new();
        }
        list.truncate(got as usize);
        list
    }

    pub fn input_formats(&self, codec: GUID) -> Vec<u32> {
        let mut count = 0u32;
        if unsafe { (self.api.input_format_count)(self.handle, codec, &mut count) }
            != NV_ENC_SUCCESS
            || count == 0
        {
            return Vec::new();
        }
        let mut list = vec![0u32; count as usize];
        let mut got = 0u32;
        let status = unsafe {
            (self.api.input_formats)(
                self.handle,
                codec,
                list.as_mut_ptr().cast(),
                count,
                &mut got,
            )
        };
        if status != NV_ENC_SUCCESS {
            return Vec::new();
        }
        list.truncate(got as usize);
        list
    }

    pub fn cap(&self, codec: GUID, cap: NV_ENC_CAPS) -> Option<i32> {
        self.cap_raw(codec, cap as u32)
    }

    pub fn cap_raw(&self, codec: GUID, cap: u32) -> Option<i32> {
        let mut param = std::mem::MaybeUninit::new(NV_ENC_CAPS_PARAM {
            version: self.stamp(NV_ENC_CAPS_PARAM_VER, 1),
            capsToQuery: NV_ENC_CAPS::NV_ENC_CAPS_NUM_MAX_BFRAMES,
            reserved: [0; 62],
        });
        unsafe {
            std::ptr::addr_of_mut!((*param.as_mut_ptr()).capsToQuery)
                .cast::<u32>()
                .write(cap);
        }
        let mut value = 0i32;
        let status = unsafe { (self.api.caps)(self.handle, codec, param.as_mut_ptr(), &mut value) };
        (status == NV_ENC_SUCCESS).then_some(value)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.context.bind_to_thread();
        unsafe { (self.api.destroy)(self.handle) };
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;

    #[test]
    fn a_refused_session_past_the_driver_limit_is_a_resource_limit() {
        let kind = |status: NVENCSTATUS| session_refusal(status as Status).kind;
        assert_eq!(
            kind(NVENCSTATUS::NV_ENC_ERR_OUT_OF_MEMORY),
            crate::ErrorKind::ResourceLimit
        );
        assert_eq!(
            kind(NVENCSTATUS::NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY),
            crate::ErrorKind::ResourceLimit
        );
        assert_eq!(
            kind(NVENCSTATUS::NV_ENC_ERR_GENERIC),
            crate::ErrorKind::Platform(NVENCSTATUS::NV_ENC_ERR_GENERIC as i64)
        );
    }
}
