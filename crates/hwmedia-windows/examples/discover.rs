#[cfg(windows)]
fn main() {
    use windows::core::GUID;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        let cats: [(&str, GUID); 4] = [
            ("video decoder", MFT_CATEGORY_VIDEO_DECODER),
            ("video encoder", MFT_CATEGORY_VIDEO_ENCODER),
            ("audio decoder", MFT_CATEGORY_AUDIO_DECODER),
            ("audio encoder", MFT_CATEGORY_AUDIO_ENCODER),
        ];
        for (cname, cat) in cats {
            for (label, flags) in [
                ("hardware", MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER),
                (
                    "all",
                    MFT_ENUM_FLAG_SYNCMFT
                        | MFT_ENUM_FLAG_ASYNCMFT
                        | MFT_ENUM_FLAG_HARDWARE
                        | MFT_ENUM_FLAG_SORTANDFILTER,
                ),
            ] {
                let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
                let mut count = 0u32;
                MFTEnumEx(cat, flags, None, None, &mut ptr, &mut count).unwrap();
                println!("== {cname} {label}: {count}");
                for i in 0..count as usize {
                    let act = (*ptr.add(i)).take().unwrap();
                    let mut s = windows::core::PWSTR::null();
                    let mut n = 0u32;
                    let name = if act
                        .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut s, &mut n)
                        .is_ok()
                    {
                        let t = s.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(s.0 as _));
                        t
                    } else {
                        String::new()
                    };
                    let asyncf = act.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0);
                    let d3d = act.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0);
                    println!("  {name} async={asyncf} d3d11={d3d}");
                }
                CoTaskMemFree(Some(ptr as _));
            }
        }
    }
}

#[cfg(not(windows))]
fn main() {}
