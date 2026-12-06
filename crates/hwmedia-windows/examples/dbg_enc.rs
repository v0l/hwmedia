#[cfg(windows)]
fn main() {
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        for sub in [MFVideoFormat_H264, MFVideoFormat_HEVC] {
            let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                None,
                Some(&MFT_REGISTER_TYPE_INFO {
                    guidMajorType: MFMediaType_Video,
                    guidSubtype: sub,
                }),
                &mut ptr,
                &mut count,
            )
            .unwrap();
            println!("enum {count}");
            for i in 0..count as usize {
                let act = (*ptr.add(i)).take().unwrap();
                match act.ActivateObject::<IMFTransform>() {
                    Ok(t) => {
                        if let Ok(a) = t.GetAttributes() {
                            let _ = a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                        }
                        for (w, h) in [(1280u32, 720u32), (4096, 2304), (8192, 8192)] {
                            let m = MFCreateMediaType().unwrap();
                            m.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
                            m.SetGUID(&MF_MT_SUBTYPE, &sub).unwrap();
                            m.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)
                                .unwrap();
                            m.SetUINT64(&MF_MT_FRAME_RATE, (30u64 << 32) | 1).unwrap();
                            m.SetUINT32(&MF_MT_AVG_BITRATE, 4_000_000).unwrap();
                            m.SetUINT32(&MF_MT_INTERLACE_MODE, 2).unwrap();
                            println!("  {w}x{h}: {:?}", t.SetOutputType(0, &m, 0));
                        }
                    }
                    Err(e) => println!("  activate failed {e}"),
                }
            }
        }
    }
}
#[cfg(not(windows))]
fn main() {}
