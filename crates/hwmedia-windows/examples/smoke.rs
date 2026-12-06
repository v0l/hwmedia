#[cfg(windows)]
fn main() {
    use hwmedia::*;
    use std::time::{Duration, Instant};
    let backend = hwmedia_windows::backend();
    let (w, h) = (640u32, 360u32);
    let frame = |pts: i64| {
        let mut data = vec![128u8; (w * h * 3 / 2) as usize];
        for y in 0..h {
            for x in 0..w {
                data[(y * w + x) as usize] = (20 + x * 120 / w + y * 60 / h) as u8;
            }
        }
        VideoFrame {
            width: w,
            height: h,
            pts_us: pts,
            duration_us: None,
            color: Default::default(),
            hdr: None,
            data: FrameData::Cpu {
                format: PixelFormat::Nv12,
                planes: vec![Plane { data, stride: w as usize }],
            },
        }
    };
    let codec = match std::env::args().nth(1).as_deref() {
        Some("hevc") => Codec::Hevc,
        _ => Codec::H264,
    };
    println!("opening encoder");
    let mut enc = backend
        .open_video_encoder(VideoEncoderConfig {
            codec: codec.clone(),
            width: w,
            height: h,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bitrate_bps: 2_000_000,
            rate_control: RateControl::Cbr,
            ..Default::default()
        })
        .unwrap();
    println!("encoder open");
    let mut chunks = Vec::new();
    for i in 0..5 {
        let r = enc.submit(VideoEncoderInput { frame: frame(i * 33333), key_frame: i == 0 });
        println!("submit {i}: {}", r.is_ok());
    }
    let id = enc.flush().unwrap();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(10) {
        match enc.poll() {
            Some(Event::Output(c)) => {
                println!("chunk {} bytes key {} pts {}", c.data.len(), c.key, c.pts_us);
                chunks.push(c);
            }
            Some(Event::Flushed(g)) if g == id => break,
            Some(e) => println!("event {e:?}"),
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    enc.close();
    println!("encoded {}", chunks.len());
    println!("opening decoder");
    let mut dec = backend
        .open_video_decoder(VideoDecoderConfig {
            codec,
            width: w,
            height: h,
            ..Default::default()
        })
        .unwrap();
    println!("decoder open");
    let first = chunks[0].clone();
    for round in 0..3 {
        for n in 0..7 {
            let mut c = first.clone();
            c.pts_us = round * 1_000_000 + [0, 3, 1, 2, 6, 4, 5][n as usize] * 1000;
            c.key = n == 0 && round == 0;
            let r = dec.submit(c);
            println!("rep submit {round} {n} {}", r.is_ok());
        }
        let id = dec.flush().unwrap();
        let t = Instant::now();
        let mut got = 0;
        while t.elapsed() < Duration::from_secs(10) {
            match dec.poll() {
                Some(Event::Output(f)) => {
                    got += 1;
                    print!("{} ", f.pts_us);
                }
                Some(Event::Flushed(g)) if g == id => break,
                Some(e) => println!("event {e:?}"),
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        println!("round {round}: {got} frames in {:?}", t.elapsed());
    }
    dec.reset().unwrap();
    for c in chunks {
        let r = dec.submit(c);
        println!("dec submit {}", r.is_ok());
    }
    let id = dec.flush().unwrap();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(10) {
        match dec.poll() {
            Some(Event::Output(f)) => println!("frame {}x{} pts {}", f.width, f.height, f.pts_us),
            Some(Event::Flushed(g)) if g == id => break,
            Some(e) => println!("event {e:?}"),
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    dec.close();
    println!("done");
}

#[cfg(not(windows))]
fn main() {}
