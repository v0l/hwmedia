use std::ffi::c_char;

use crate::{normalize_pci_bus_id, DeviceIdentity};
use cudarc::driver::sys::{cuDeviceGetPCIBusId, cuDeviceGetUuid, CUresult, CUuuid};
use cudarc::driver::CudaContext;

pub(crate) fn visible_buses() -> Vec<Option<String>> {
    use cudarc::driver::sys::{cuDeviceGet, cuDeviceGetCount, cuInit};
    let started = {
        let _starting = crate::gpu_guard::driver_start_lock();
        unsafe { cuInit(0) }
    };
    if started != CUresult::CUDA_SUCCESS {
        return Vec::new();
    }
    let mut count = 0;
    if unsafe { cuDeviceGetCount(&mut count) } != CUresult::CUDA_SUCCESS {
        return Vec::new();
    }
    (0..count)
        .map(|ordinal| {
            let mut device = 0;
            if unsafe { cuDeviceGet(&mut device, ordinal) } != CUresult::CUDA_SUCCESS {
                return None;
            }
            let mut text = [0 as c_char; 32];
            (unsafe { cuDeviceGetPCIBusId(text.as_mut_ptr(), text.len() as i32, device) }
                == CUresult::CUDA_SUCCESS)
                .then(|| {
                    let bytes: Vec<u8> = text
                        .iter()
                        .take_while(|c| **c != 0)
                        .map(|c| *c as u8)
                        .collect();
                    normalize_pci_bus_id(&String::from_utf8_lossy(&bytes))
                })
        })
        .collect()
}

pub(crate) fn identity_of(context: &CudaContext) -> DeviceIdentity {
    let device = context.cu_device();
    let mut uuid = CUuuid { bytes: [0; 16] };
    let uuid = (unsafe { cuDeviceGetUuid(&mut uuid, device) } == CUresult::CUDA_SUCCESS)
        .then(|| uuid.bytes.map(|b| b as u8));
    let mut text = [0 as c_char; 32];
    let pci = (unsafe { cuDeviceGetPCIBusId(text.as_mut_ptr(), text.len() as i32, device) }
        == CUresult::CUDA_SUCCESS)
        .then(|| {
            let bytes: Vec<u8> = text
                .iter()
                .take_while(|c| **c != 0)
                .map(|c| *c as u8)
                .collect();
            normalize_pci_bus_id(&String::from_utf8_lossy(&bytes))
        });
    DeviceIdentity {
        uuid,
        pci_bus_id: pci,
        luid: None,
        registry_id: None,
    }
}
