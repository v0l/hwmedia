#[cfg(target_os = "linux")]
mod run {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use hwmedia::v4l2::V4l2Backend;
    use hwmedia::{
        Backend, Chunk, Codec, Event, FrameData, NativeKind, OutputPreference, PixelFormat,
        SubmitError, VideoDecoderConfig,
    };

    extern "C" {
        fn mmap(
            addr: *mut std::ffi::c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut std::ffi::c_void;
        fn munmap(addr: *mut std::ffi::c_void, len: usize) -> i32;
        fn lseek(fd: i32, offset: i64, whence: i32) -> i64;
    }

    fn access_units(data: &[u8]) -> Vec<(Vec<u8>, bool)> {
        let mut starts = Vec::new();
        let mut i = 0;
        while i + 3 <= data.len() {
            if data[i..i + 3] == [0, 0, 1] {
                starts.push(i);
                i += 3;
            } else {
                i += 1;
            }
        }
        let mut out = Vec::new();
        let mut cur: Vec<u8> = Vec::new();
        let (mut key, mut has) = (false, false);
        for (n, &s) in starts.iter().enumerate() {
            let mut end = starts.get(n + 1).copied().unwrap_or(data.len());
            while end > s + 3 && data[end - 1] == 0 {
                end -= 1;
            }
            let nal = &data[s + 3..end];
            if nal.len() < 3 {
                continue;
            }
            let kind = (nal[0] >> 1) & 0x3f;
            let slice = kind <= 21;
            if has && ((slice && nal[2] & 0x80 != 0) || (32..=40).contains(&kind)) {
                out.push((std::mem::take(&mut cur), key));
                has = false;
                key = false;
            }
            if slice {
                has = true;
                key |= (16..=21).contains(&kind);
            }
            cur.extend_from_slice(&[0, 0, 0, 1]);
            cur.extend_from_slice(nal);
        }
        if !cur.is_empty() {
            out.push((cur, key));
        }
        out
    }

    fn fnv(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        })
    }

    fn describe_native(f: &hwmedia::VideoFrame, n: usize) {
        let FrameData::Native(nf) = &f.data else {
            return;
        };
        println!(
            "native frame {n}: kind {:?} fourcc {:?} modifier {:#018x} planes {:?}",
            nf.kind,
            nf.drm_fourcc.to_le_bytes().map(|b| b as char),
            nf.drm_modifier,
            nf.dma_planes
        );
        if nf.kind != NativeKind::DmaBuf {
            return;
        }
        for (i, p) in nf.dma_planes.iter().enumerate() {
            let len = unsafe { lseek(p.fd, 0, 2) };
            if len <= 0 {
                println!("  plane {i}: dma buf size unknown");
                continue;
            }
            let ptr = unsafe { mmap(std::ptr::null_mut(), len as usize, 1, 1, p.fd, 0) };
            if ptr as isize == -1 {
                println!("  plane {i}: mmap of the dma buf failed");
                continue;
            }
            let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), len as usize) };
            println!("  plane {i}: {len} bytes fnv {:016x}", fnv(bytes));
            unsafe { munmap(ptr, len as usize) };
        }
    }

    pub fn main() -> i32 {
        let args: Vec<String> = std::env::args().collect();
        if args.len() < 5 {
            eprintln!("usage: v4l2_hevc STREAM.h265 OUT.yuv|- WIDTH HEIGHT [native] [DEVICE]");
            return 2;
        }
        let width: u32 = args[3].parse().expect("width");
        let height: u32 = args[4].parse().expect("height");
        let native = args.get(5).map(String::as_str) == Some("native");
        let device = args.get(if native { 6 } else { 5 });
        let backend = match device {
            Some(path) => V4l2Backend::with_device(path),
            None => V4l2Backend::probe(),
        };
        let backend = match backend {
            Ok(b) => b,
            Err(e) => {
                println!("probe failed: {e}");
                return 1;
            }
        };
        println!(
            "device {} media {:?}",
            backend.device(),
            backend.media_device()
        );
        print!("{}", backend.capabilities().table());
        for e in backend.capabilities().entries {
            println!(
                "entry {} depths {:?} profiles {:?}",
                e.codec, e.bit_depths, e.profiles
            );
        }
        let data = std::fs::read(&args[1]).expect("read stream");
        let units = access_units(&data);
        println!("stream: {} access units", units.len());
        let config = VideoDecoderConfig {
            codec: Codec::Hevc,
            width,
            height,
            output: if native {
                OutputPreference::Native
            } else {
                OutputPreference::Any
            },
            allow_not_hardware: true,
            ..Default::default()
        };
        let mut decoder = match backend.open_video_decoder(config) {
            Ok(d) => d,
            Err(e) => {
                println!("decoder open failed: {e}");
                return 1;
            }
        };
        let mut out =
            (args[2] != "-").then(|| std::fs::File::create(&args[2]).expect("create output"));
        let start = Instant::now();
        let deadline = start + Duration::from_secs(600);
        let (mut frames, mut bytes) = (0usize, 0usize);
        let ok = std::cell::Cell::new(true);
        let flushed = std::cell::Cell::new(false);
        let mut format = None;
        let mut handle = |ev: Event<hwmedia::VideoFrame>, frames: &mut usize| match ev {
            Event::Output(f) => {
                match &f.data {
                    FrameData::Cpu { format: pf, planes } => {
                        format = Some(*pf);
                        for p in planes {
                            if let Some(file) = out.as_mut() {
                                let _ = file.write_all(&p.data);
                            }
                            bytes += p.data.len();
                        }
                    }
                    FrameData::Native(_) => {
                        if *frames < 2 {
                            describe_native(&f, *frames);
                        }
                    }
                }
                *frames += 1;
            }
            Event::FormatChanged(fmt) => println!("format changed {fmt:?}"),
            Event::Flushed(_) => flushed.set(true),
            Event::Error(e) => {
                println!("error event: {e}");
                ok.set(false);
            }
            Event::NeedMoreInput => {}
        };
        for (n, (unit, key)) in units.into_iter().enumerate() {
            let mut input = Chunk::new(unit, n as i64 * 33_333, key);
            loop {
                match decoder.submit(input) {
                    Ok(()) => break,
                    Err(SubmitError::Full(back)) => {
                        input = back;
                        while let Some(ev) = decoder.poll() {
                            handle(ev, &mut frames);
                        }
                        if Instant::now() > deadline {
                            println!("timed out at unit {n}");
                            return 1;
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(SubmitError::Failed(e, _)) => {
                        println!("submit {n} failed: {e}");
                        return 1;
                    }
                }
            }
            while let Some(ev) = decoder.poll() {
                handle(ev, &mut frames);
            }
        }
        if let Err(e) = decoder.flush() {
            println!("flush failed: {e}");
            return 1;
        }
        while !flushed.get() && Instant::now() < deadline {
            while let Some(ev) = decoder.poll() {
                handle(ev, &mut frames);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let ms = start.elapsed().as_millis();
        println!(
            "summary: frames {frames} bytes {bytes} format {format:?} clean {} total {ms} ms fps {:.2}",
            ok.get(),
            frames as f64 * 1000.0 / ms.max(1) as f64
        );
        let _ = PixelFormat::Nv12;
        if ok.get() && frames > 0 {
            0
        } else {
            1
        }
    }
}

#[cfg(target_os = "linux")]
fn main() {
    std::process::exit(run::main());
}

#[cfg(not(target_os = "linux"))]
fn main() {}
