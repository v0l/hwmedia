#[cfg(target_os = "linux")]
#[path = "support/dmabuf.rs"]
mod dmabuf;

#[cfg(target_os = "linux")]
mod run {
    use super::dmabuf::with_dmabuf;
    use std::io::Write;
    use std::time::{Duration, Instant};

    use hwmedia::v4l2::V4l2Backend;
    use hwmedia::{
        Backend, Chunk, Codec, Event, FrameData, OutputPreference, PixelFormat, SubmitError,
        VideoDecoderConfig,
    };

    fn split_annex_b(data: &[u8]) -> Vec<(Vec<u8>, bool)> {
        let mut starts = Vec::new();
        let mut i = 0;
        while i + 3 < data.len() {
            if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
                starts.push(i);
                i += 3;
            } else {
                i += 1;
            }
        }
        let mut units: Vec<(Vec<u8>, bool)> = Vec::new();
        let mut pending: Vec<u8> = Vec::new();
        let mut key = false;
        let mut has_slice = false;
        for (n, &s) in starts.iter().enumerate() {
            let mut end = starts.get(n + 1).copied().unwrap_or(data.len());
            while end > s + 3 && data[end - 1] == 0 {
                end -= 1;
            }
            let nal = &data[s + 3..end];
            if nal.is_empty() {
                continue;
            }
            let kind = nal[0] & 0x1F;
            let first_slice = (kind == 1 || kind == 5) && nal.len() > 1 && nal[1] & 0x80 != 0;
            if has_slice && (first_slice || matches!(kind, 6..=9)) {
                units.push((std::mem::take(&mut pending), key));
                key = false;
                has_slice = false;
            }
            pending.extend_from_slice(&[0, 0, 0, 1]);
            pending.extend_from_slice(nal);
            if kind == 5 {
                key = true;
            }
            if kind == 1 || kind == 5 {
                has_slice = true;
            }
        }
        if !pending.is_empty() {
            units.push((pending, key));
        }
        units
    }

    pub fn main() -> i32 {
        let args: Vec<String> = std::env::args().collect();
        let Some(sample) = args.get(1) else {
            eprintln!("usage: v4l2_decode SAMPLE.h264 OUT.nv12 WIDTH HEIGHT [DEVICE]");
            return 2;
        };
        let out_path = args.get(2).cloned().unwrap_or_else(|| "out.nv12".into());
        let width: u32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(640);
        let height: u32 = args.get(4).and_then(|v| v.parse().ok()).unwrap_or(360);
        let native = args.get(5).map(String::as_str) == Some("native");
        let backend = match args.get(if native { 6 } else { 5 }) {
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
        println!("probe ok: device {}", backend.device());
        print!("{}", backend.capabilities().table());
        for e in backend.capabilities().entries {
            println!(
                "entry {} depths {:?} profiles {:?} media {:?}",
                e.codec,
                e.bit_depths,
                e.profiles,
                backend.media_device()
            );
        }
        let Ok(data) = std::fs::read(sample) else {
            println!("cannot read {sample}");
            return 1;
        };
        let units = split_annex_b(&data);
        println!("sample: {} access units", units.len());
        let config = VideoDecoderConfig {
            codec: Codec::H264,
            width,
            height,
            output: if native {
                OutputPreference::Native
            } else {
                OutputPreference::Cpu(PixelFormat::Nv12)
            },
            allow_not_hardware: true,
            ..Default::default()
        };
        let mut decoder = match backend.open_video_decoder(config) {
            Ok(d) => {
                println!("decoder open ok");
                d
            }
            Err(e) => {
                println!("decoder open failed: {e}");
                return 1;
            }
        };
        let Ok(mut out) = std::fs::File::create(&out_path) else {
            println!("cannot create {out_path}");
            return 1;
        };
        let start = Instant::now();
        let deadline = start + Duration::from_secs(20);
        let mut frames = 0usize;
        let mut bytes = 0usize;
        let mut first_ms = None;
        let mut pts_list: Vec<i64> = Vec::new();
        let mut ok = true;
        let mut handle = |event: Event<hwmedia::VideoFrame>,
                          frames: &mut usize,
                          bytes: &mut usize,
                          ok: &mut bool,
                          flushed: &mut bool| match event {
            Event::Output(f) => {
                match &f.data {
                    FrameData::Cpu { planes, .. } => {
                        for p in planes {
                            let _ = out.write_all(&p.data);
                            *bytes += p.data.len();
                        }
                    }
                    FrameData::Native(nf) => {
                        let (width, height) = (f.width as usize, f.height as usize);
                        for (p, rows) in nf.dma_planes.iter().zip([height, height.div_ceil(2)]) {
                            let read = with_dmabuf(p.fd, |buffer| {
                                for row in 0..rows {
                                    let start = p.offset as usize + row * p.stride as usize;
                                    let _ = out.write_all(&buffer[start..start + width]);
                                }
                            });
                            match read {
                                Ok(()) => *bytes += width * rows,
                                Err(e) => {
                                    println!("error event: {e}");
                                    *ok = false;
                                }
                            }
                        }
                    }
                }
                if first_ms.is_none() {
                    first_ms = Some(start.elapsed().as_millis());
                    println!(
                        "first frame {}x{} after {} ms",
                        f.width,
                        f.height,
                        first_ms.unwrap()
                    );
                }
                pts_list.push(f.pts_us);
                *frames += 1;
            }
            Event::FormatChanged(fmt) => println!("format changed {fmt:?}"),
            Event::Flushed(id) => {
                println!("flushed {id:?}");
                *flushed = true;
            }
            Event::Error(e) => {
                println!("error event: {e}");
                *ok = false;
            }
            Event::NeedMoreInput => {}
        };
        let mut flushed = false;
        let mut waited = false;
        for (n, (unit, key)) in units.into_iter().enumerate() {
            let mut input = Chunk::new(unit, n as i64 * 33_333, key);
            loop {
                match decoder.submit(input) {
                    Ok(()) => break,
                    Err(SubmitError::Full(back)) => {
                        input = back;
                        if !waited {
                            println!(
                                "output buffers full at unit {n} after {frames} frames, {} ms",
                                start.elapsed().as_millis()
                            );
                            waited = true;
                        }
                        while let Some(ev) = decoder.poll() {
                            handle(ev, &mut frames, &mut bytes, &mut ok, &mut flushed);
                        }
                        if Instant::now() > deadline {
                            println!("timed out feeding unit {n} with {frames} frames out");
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
                handle(ev, &mut frames, &mut bytes, &mut ok, &mut flushed);
            }
            if !ok {
                break;
            }
        }
        println!("submitted all units");
        match decoder.flush() {
            Ok(id) => println!("flush requested {id:?}"),
            Err(e) => {
                println!("flush failed: {e}");
                return 1;
            }
        }
        while !flushed && ok && Instant::now() < deadline {
            while let Some(ev) = decoder.poll() {
                handle(ev, &mut frames, &mut bytes, &mut ok, &mut flushed);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let inputs: Vec<i64> = pts_list.iter().take(16).map(|p| p / 33_333).collect();
        println!("first outputs came from access units {inputs:?}");
        let sorted = pts_list.windows(2).all(|w| w[0] <= w[1]);
        println!(
            "summary: frames {frames} bytes {bytes} flushed {flushed} clean {ok} pts_ascending {sorted} total {} ms",
            start.elapsed().as_millis()
        );
        if ok && flushed && frames > 0 {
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
