use crate::{DeviceIdentity, DeviceTarget, Error};
use windows::core::Interface;
use windows::Win32::Foundation::{HANDLE, HMODULE};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Device5, ID3D11DeviceContext, ID3D11DeviceContext4,
    ID3D11Fence, ID3D11Multithread, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_FENCE_FLAG_NONE, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
};
use windows::Win32::Media::MediaFoundation::{IMFDXGIDeviceManager, MFCreateDXGIDeviceManager};

use crate::windows::com::os;

const MICROSOFT_VENDOR: u32 = 0x1414;

pub(crate) struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub manager: IMFDXGIDeviceManager,
    pub name: String,
    pub luid: u64,
}

impl Gpu {
    pub fn identity(&self) -> Option<DeviceIdentity> {
        Some(DeviceIdentity {
            luid: Some(self.luid),
            ..DeviceIdentity::default()
        })
    }
}

fn luid_of(adapter: &IDXGIAdapter1) -> u64 {
    match unsafe { adapter.GetDesc1() } {
        Ok(desc) => {
            (u64::from(desc.AdapterLuid.HighPart as u32) << 32)
                | u64::from(desc.AdapterLuid.LowPart)
        }
        Err(_) => 0,
    }
}

unsafe impl Send for Gpu {}

impl Gpu {
    pub fn wait_for_copies(&self) -> Result<(), Error> {
        let device: ID3D11Device5 = self.device.cast().map_err(|e| os("ID3D11Device5", e))?;
        let context: ID3D11DeviceContext4 = self
            .context
            .cast()
            .map_err(|e| os("ID3D11DeviceContext4", e))?;
        let mut fence: Option<ID3D11Fence> = None;
        unsafe { device.CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence) }
            .map_err(|e| os("CreateFence", e))?;
        let fence = fence.ok_or_else(|| Error::platform(0, "no D3D11 fence"))?;
        unsafe {
            context.Signal(&fence, 1).map_err(|e| os("Signal", e))?;
            context.Flush();
            fence
                .SetEventOnCompletion(1, HANDLE::default())
                .map_err(|e| os("SetEventOnCompletion", e))
        }
    }
}

pub(crate) fn adapters() -> Vec<(IDXGIAdapter1, String)> {
    let mut out = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return out;
    };
    let mut index = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
        index += 1;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0
            || desc.VendorId == MICROSOFT_VENDOR
        {
            continue;
        }
        let len = desc
            .Description
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(desc.Description.len());
        out.push((adapter, String::from_utf16_lossy(&desc.Description[..len])));
    }
    out
}

pub(crate) fn open_gpu(target: Option<&DeviceTarget>) -> Result<Gpu, Error> {
    let wanted = std::env::var("HWMEDIA_WINDOWS_ADAPTER")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut list = adapters();
    if list.is_empty() {
        return Err(Error::no_hardware("no hardware display adapter"));
    }
    let index = match target.filter(|t| t.luid.is_some()) {
        Some(target) => list
            .iter()
            .position(|(a, _)| Some(luid_of(a)) == target.luid)
            .ok_or_else(|| {
                Error::unsupported(
                    crate::Layer::Backend,
                    format!("no hardware adapter matches {target}"),
                )
            })?,
        None => wanted.min(list.len() - 1),
    };
    let (adapter, name) = list.swap_remove(index);
    let luid = luid_of(&adapter);
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|e| os("D3D11CreateDevice", e))?;
    }
    let device = device.ok_or_else(|| Error::no_hardware("no D3D11 device"))?;
    let context = context.ok_or_else(|| Error::no_hardware("no D3D11 context"))?;
    if let Ok(mt) = device.cast::<ID3D11Multithread>() {
        unsafe {
            let _ = mt.SetMultithreadProtected(true);
        }
    }
    let mut token = 0u32;
    let mut manager = None;
    unsafe {
        MFCreateDXGIDeviceManager(&mut token, &mut manager)
            .map_err(|e| os("MFCreateDXGIDeviceManager", e))?;
    }
    let manager = manager.ok_or_else(|| Error::no_hardware("no DXGI device manager"))?;
    unsafe {
        manager
            .ResetDevice(&device, token)
            .map_err(|e| os("ResetDevice", e))?;
    }
    Ok(Gpu {
        device,
        context,
        manager,
        name,
        luid,
    })
}
