#![cfg(all(feature = "wgpu", target_os = "linux"))]

use std::process::Command;
use std::time::{Duration, Instant};

use hwmedia::vkvideo::{request_device, VulkanVideoBackend};
use hwmedia::wgpu_import::import_to_wgpu_with_queue;
use hwmedia::{
    Backend, Chunk, Codec, Event, OutputPreference, SubmitError, VideoDecoder, VideoDecoderConfig,
    VideoFrame,
};

const DEADLINE: Duration = Duration::from_secs(300);
const FRAMES: usize = 30;
const REPEATS: usize = 10;
const SIZES: [(u32, u32); 3] = [(1920, 1080), (2176, 1632), (3840, 2160)];

fn disable_unique_handles() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::env::set_var(
            "VK_LAYER_DISABLES",
            "VK_VALIDATION_FEATURE_DISABLE_UNIQUE_HANDLES_EXT",
        );
    });
}

fn watchdog() {
    let pid = std::process::id();
    std::thread::spawn(move || {
        std::thread::sleep(DEADLINE);
        eprintln!("test process {pid} exceeded {DEADLINE:?}, killing it");
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    });
}

fn hevc_selected() -> bool {
    std::env::var("HWMEDIA_BENCH_CODEC").is_ok_and(|v| v == "hevc")
}

fn hevc_stream(width: u32, height: u32) -> Vec<Chunk> {
    let path = format!("/tmp/hwmedia-bench-{width}x{height}.h265");
    if !std::path::Path::new(&path).exists() {
        let status = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size={width}x{height}:rate=30"))
            .args(["-frames:v", &FRAMES.to_string(), "-pix_fmt", "yuv420p"])
            .args(["-c:v", "libx265", "-preset", "ultrafast", "-g", "15"])
            .args(["-x265-params", "aud=1:bframes=0:keyint=15:log-level=error"])
            .args(["-f", "hevc", &path])
            .status()
            .expect("ffmpeg on the host");
        assert!(status.success());
    }
    let data = std::fs::read(&path).unwrap();
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 4 <= data.len() {
        if data[at..at + 3] == [0, 0, 1] {
            if (data[at + 3] >> 1) & 0x3f == 35 {
                starts.push(if at > 0 && data[at - 1] == 0 {
                    at - 1
                } else {
                    at
                });
            }
            at += 3;
        } else {
            at += 1;
        }
    }
    (0..starts.len())
        .map(|n| {
            let end = starts.get(n + 1).copied().unwrap_or(data.len());
            Chunk::new(
                data[starts[n]..end].to_vec(),
                n as i64 * 33_333,
                n % 15 == 0,
            )
        })
        .collect()
}

fn stream(width: u32, height: u32) -> Vec<Chunk> {
    if hevc_selected() {
        return hevc_stream(width, height);
    }
    let path = format!("/tmp/hwmedia-bench-{width}x{height}.h264");
    if !std::path::Path::new(&path).exists() {
        let status = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size={width}x{height}:rate=30"))
            .args(["-frames:v", &FRAMES.to_string(), "-pix_fmt", "yuv420p"])
            .args([
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-bf",
                "0",
                "-g",
                "15",
            ])
            .args(["-x264-params", "aud=1", "-f", "h264", &path])
            .status()
            .expect("ffmpeg on the host");
        assert!(status.success());
    }
    let data = std::fs::read(&path).unwrap();
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 4 <= data.len() {
        if data[at..at + 3] == [0, 0, 1] {
            if data[at + 3] & 0x1f == 9 {
                starts.push(if at > 0 && data[at - 1] == 0 {
                    at - 1
                } else {
                    at
                });
            }
            at += 3;
        } else {
            at += 1;
        }
    }
    (0..starts.len())
        .map(|n| {
            let end = starts.get(n + 1).copied().unwrap_or(data.len());
            Chunk::new(
                data[starts[n]..end].to_vec(),
                n as i64 * 33_333,
                n % 15 == 0,
            )
        })
        .collect()
}

fn run(
    decoder: &mut Box<VideoDecoder>,
    chunks: &[Chunk],
    mut each: impl FnMut(VideoFrame),
) -> usize {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut count = 0;
    let mut take = |event: Event<VideoFrame>, count: &mut usize| match event {
        Event::Output(frame) => {
            *count += 1;
            each(frame);
        }
        Event::Error(e) => panic!("{e}"),
        _ => {}
    };
    for chunk in chunks {
        let mut input = chunk.clone();
        loop {
            assert!(Instant::now() < deadline, "decode timed out");
            match decoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    match decoder.poll() {
                        Some(event) => take(event, &mut count),
                        None => std::thread::yield_now(),
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
        while let Some(event) = decoder.poll() {
            take(event, &mut count);
        }
    }
    let id = decoder.flush().unwrap();
    loop {
        assert!(Instant::now() < deadline, "decode timed out");
        match decoder.poll() {
            Some(Event::Flushed(got)) if got == id => break,
            Some(event) => take(event, &mut count),
            None => std::thread::yield_now(),
        }
    }
    count
}

fn summary(name: &str, mut ms: Vec<f64>) -> (f64, f64) {
    ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = (ms[ms.len() / 2 - 1] + ms[ms.len() / 2]) / 2.0;
    let (min, max) = (ms[0], ms[ms.len() - 1]);
    println!(
        "  {name:<44} median {median:7.3} ms/frame  min {min:7.3}  max {max:7.3}  spread {:6.3}",
        max - min
    );
    (median, max - min)
}

fn measure(mut one: impl FnMut() -> usize) -> Vec<f64> {
    one();
    (0..REPEATS)
        .map(|_| {
            let start = Instant::now();
            let frames = one();
            assert_eq!(frames, FRAMES);
            start.elapsed().as_secs_f64() * 1000.0 / frames as f64
        })
        .collect()
}

#[test]
fn vulkan_video_route_timing_on_gpu1() {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and HWMEDIA_VULKAN_PCI, run under gpu-run 1");
        return;
    }
    watchdog();
    let bus = std::env::var("HWMEDIA_VULKAN_PCI").expect("HWMEDIA_VULKAN_PCI");
    disable_unique_handles();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .into_iter()
        .find(|a| a.get_info().device_pci_bus_id == bus)
        .expect("Vulkan adapter for HWMEDIA_VULKAN_PCI");
    let (device, queue) = request_device(&adapter, &wgpu::DeviceDescriptor::default()).unwrap();
    let backend = VulkanVideoBackend::new(&device).unwrap();
    let codec = if hevc_selected() {
        Codec::Hevc
    } else {
        Codec::H264
    };
    for (width, height) in SIZES {
        let chunks = stream(width, height);
        assert_eq!(chunks.len(), FRAMES);
        println!("{width}x{height}, {FRAMES} frames per repeat, {REPEATS} repeats, {codec:?}");
        let mut decoder = backend
            .open_video_decoder(VideoDecoderConfig {
                codec: codec.clone(),
                width,
                height,
                output: OutputPreference::Native,
                ..Default::default()
            })
            .unwrap();
        let a1 = measure(|| run(&mut decoder, &chunks, |_| {}));
        let (m_a1, s_a1) = summary("Vulkan video decode only (A1)", a1);
        let a2 = measure(|| run(&mut decoder, &chunks, |_| {}));
        let (m_a2, s_a2) = summary("Vulkan video decode only (A2, A/A control)", a2);
        let spread = s_a1.max(s_a2).max((m_a1 - m_a2).abs());
        println!("  A/A spread for this run: {spread:.3} ms/frame");
        let imported = measure(|| {
            run(&mut decoder, &chunks, |f| {
                let frame = import_to_wgpu_with_queue(&device, &queue, &f).unwrap();
                drop(frame);
            })
        });
        let (m_import, _) = summary("Vulkan video decode plus wgpu texture import", imported);
        println!(
            "  import cost: {:.3} ms/frame over decode only (A/A spread {spread:.3})",
            m_import - m_a1
        );
        decoder.close();
    }
}
