use hwmedia::{Codec, Direction, Implementation, Media};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Discrete,
    Integrated,
    Virtual,
    Software,
    Other,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub name: String,
    pub kind: Kind,
    pub nv12: bool,
    pub luid: Option<u64>,
}

fn hex(luid: Option<u64>) -> String {
    luid.map_or("unknown".into(), |l| format!("{l:#x}"))
}

pub fn choose(candidates: &[Candidate], want_luid: Option<u64>) -> Result<usize, String> {
    let mut rejected = Vec::new();
    for (index, c) in candidates.iter().enumerate() {
        let reason = if c.kind == Kind::Software {
            "a software adapter".to_string()
        } else if !c.nv12 {
            "no TEXTURE_FORMAT_NV12".to_string()
        } else if want_luid.is_some() && c.luid != want_luid {
            format!(
                "luid {} is not the decoder's {}",
                hex(c.luid),
                hex(want_luid)
            )
        } else {
            return Ok(index);
        };
        rejected.push(format!("{} ({:?}): {reason}", c.name, c.kind));
    }
    if rejected.is_empty() {
        return Err("no Direct3D 12 adapter".into());
    }
    Err(format!(
        "no hardware Direct3D 12 adapter can import NV12: {}",
        rejected.join("; ")
    ))
}

pub fn media_foundation(codec: &Codec) -> Result<Option<u64>, String> {
    let caps = hwmedia::windows::backend().capabilities();
    let mut luid = None;
    for direction in [Direction::Encode, Direction::Decode] {
        let entry = caps
            .find(Media::Video, direction, codec)
            .into_iter()
            .find(|e| e.implementation == Implementation::Hardware)
            .ok_or_else(|| format!("Media Foundation has no hardware {codec} {direction:?}"))?;
        if direction == Direction::Decode {
            luid = entry.device.as_ref().and_then(|d| d.luid);
        }
    }
    Ok(luid)
}

pub fn report_skip(test: &str, reason: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr().lock(), "skipped {test}: {reason}");
}

#[cfg(all(windows, feature = "wgpu"))]
pub fn candidate(adapter: &wgpu::Adapter) -> Candidate {
    let info = adapter.get_info();
    let kind = match info.device_type {
        wgpu::DeviceType::DiscreteGpu => Kind::Discrete,
        wgpu::DeviceType::IntegratedGpu => Kind::Integrated,
        wgpu::DeviceType::VirtualGpu => Kind::Virtual,
        wgpu::DeviceType::Cpu => Kind::Software,
        wgpu::DeviceType::Other => Kind::Other,
    };
    let luid = unsafe { adapter.as_hal::<wgpu::hal::api::Dx12>() }
        .and_then(|hal| unsafe { hal.raw_adapter().GetDesc1() }.ok())
        .map(|desc| {
            (u64::from(desc.AdapterLuid.HighPart as u32) << 32)
                | u64::from(desc.AdapterLuid.LowPart)
        });
    Candidate {
        name: info.name,
        kind,
        nv12: adapter
            .features()
            .contains(wgpu::Features::TEXTURE_FORMAT_NV12),
        luid,
    }
}

#[cfg(all(windows, feature = "wgpu"))]
pub fn dx12_adapters() -> Vec<wgpu::Adapter> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    pollster::block_on(instance.enumerate_adapters(wgpu::Backends::DX12))
}

#[cfg(all(windows, feature = "wgpu"))]
pub fn hardware_dx12(want_luid: Option<u64>) -> Result<(wgpu::Adapter, u64), String> {
    let mut adapters = dx12_adapters();
    let candidates: Vec<Candidate> = adapters.iter().map(candidate).collect();
    let index = choose(&candidates, want_luid)?;
    let luid = candidates[index]
        .luid
        .ok_or_else(|| format!("{} reports no luid", candidates[index].name))?;
    Ok((adapters.swap_remove(index), luid))
}
