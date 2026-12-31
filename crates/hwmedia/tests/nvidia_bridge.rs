#![cfg(all(feature = "wgpu", target_os = "linux"))]

use std::process::Command;
use std::time::{Duration, Instant};

use hwmedia::nvidia::BridgeRoute;
use hwmedia::wgpu_import::read_frame;
use hwmedia::NvidiaBackend;
use hwmedia::{
    Backend, Chunk, Codec, Event, FrameData, OutputPreference, PixelFormat, SubmitError,
    VideoDecoder, VideoDecoderConfig, VideoFrame,
};

const FRAMES: usize = 30;
const ROUNDS: usize = 5;
const DEADLINE: Duration = Duration::from_secs(300);

struct Clip {
    codec: Codec,
    width: u32,
    height: u32,
    depth: u8,
}

impl Clip {
    fn format(&self) -> PixelFormat {
        if self.depth > 8 {
            PixelFormat::P010
        } else {
            PixelFormat::Nv12
        }
    }
}

fn ten_bit(codec: Codec) -> Clip {
    Clip {
        codec,
        width: 1920,
        height: 1080,
        depth: 10,
    }
}

fn h264_1080p() -> Clip {
    Clip {
        codec: Codec::H264,
        width: 1920,
        height: 1080,
        depth: 8,
    }
}

fn hevc_1632p() -> Clip {
    Clip {
        codec: Codec::Hevc,
        width: 2176,
        height: 1632,
        depth: 8,
    }
}

fn watchdog() {
    let pid = std::process::id();
    std::thread::spawn(move || {
        std::thread::sleep(DEADLINE);
        eprintln!("test process {pid} exceeded {DEADLINE:?}, killing it");
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    });
}

fn gpu_enabled() -> bool {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and HWMEDIA_VULKAN_PCI, run under gpu-run");
        return false;
    }
    true
}

fn ivf_stream(clip: &Clip) -> Vec<Chunk> {
    let (encoder, extra): (_, &[&str]) = match clip.codec {
        Codec::Vp9 => ("libvpx-vp9", &["-deadline", "realtime", "-cpu-used", "8"]),
        _ => ("libsvtav1", &["-preset", "10"]),
    };
    let path = std::env::temp_dir().join(format!(
        "hwmedia-bridge-{}x{}-{}bit-{encoder}-{}.ivf",
        clip.width,
        clip.height,
        clip.depth,
        std::process::id()
    ));
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!(
            "testsrc2=size={}x{}:rate=30",
            clip.width, clip.height
        ))
        .args(["-frames:v", &FRAMES.to_string(), "-pix_fmt"])
        .arg(if clip.depth > 8 {
            "yuv420p10le"
        } else {
            "yuv420p"
        })
        .args(["-c:v", encoder, "-g", "15"])
        .args(extra)
        .args(["-f", "ivf"])
        .arg(&path)
        .status()
        .expect("ffmpeg on the host");
    assert!(status.success());
    let data = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).ok();
    let mut chunks = Vec::new();
    let mut at = 32;
    while at + 12 <= data.len() {
        let len = u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        at += 12;
        let n = chunks.len();
        chunks.push(Chunk::new(
            data[at..at + len].to_vec(),
            n as i64 * 33_333,
            n % 15 == 0,
        ));
        at += len;
    }
    assert_eq!(chunks.len(), FRAMES);
    chunks
}

fn stream(clip: &Clip) -> Vec<Chunk> {
    if matches!(clip.codec, Codec::Vp9 | Codec::Av1) {
        return ivf_stream(clip);
    }
    let (name, encoder, params, is_delimiter): (_, _, _, fn(u8) -> bool) = match clip.codec {
        Codec::H264 => ("h264", "libx264", "aud=1".to_string(), |h| h & 0x1f == 9),
        _ => (
            "h265",
            "libx265",
            "aud=1:bframes=0:keyint=15:min-keyint=15:log-level=error".to_string(),
            |h| (h >> 1) & 0x3f == 35,
        ),
    };
    let (width, height) = (clip.width, clip.height);
    let pix_fmt = if clip.depth > 8 {
        "yuv420p10le"
    } else {
        "yuv420p"
    };
    let path = std::env::temp_dir().join(format!(
        "hwmedia-bridge-{width}x{height}-{}bit-{}.{name}",
        clip.depth,
        std::process::id()
    ));
    if !path.exists() {
        let mut command = Command::new("ffmpeg");
        command
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size={width}x{height}:rate=30"))
            .args(["-frames:v", &FRAMES.to_string(), "-pix_fmt", pix_fmt])
            .args([
                "-c:v",
                encoder,
                "-preset",
                "ultrafast",
                "-bf",
                "0",
                "-g",
                "15",
            ]);
        command.args([
            if clip.codec == Codec::H264 {
                "-x264-params"
            } else {
                "-x265-params"
            },
            &params,
            "-f",
            if clip.codec == Codec::H264 {
                "h264"
            } else {
                "hevc"
            },
        ]);
        let partial = path.with_extension(format!(
            "{}.{:?}.part",
            std::process::id(),
            std::thread::current().id()
        ));
        command.arg(&partial);
        assert!(command.status().expect("ffmpeg on the host").success());
        std::fs::rename(&partial, &path).unwrap();
    }
    let data = std::fs::read(&path).unwrap();
    let header_len = if clip.codec == Codec::H264 { 1 } else { 2 };
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 3 + header_len <= data.len() {
        if data[at..at + 3] == [0, 0, 1] {
            if is_delimiter(data[at + 3]) {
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
    let chunks: Vec<Chunk> = (0..starts.len())
        .map(|n| {
            let end = starts.get(n + 1).copied().unwrap_or(data.len());
            Chunk::new(
                data[starts[n]..end].to_vec(),
                n as i64 * 33_333,
                n % 15 == 0,
            )
        })
        .collect();
    assert_eq!(chunks.len(), FRAMES);
    chunks
}

fn open(backend: &NvidiaBackend, clip: &Clip, cpu: bool) -> Box<VideoDecoder> {
    backend
        .open_video_decoder(VideoDecoderConfig {
            codec: clip.codec.clone(),
            width: clip.width,
            height: clip.height,
            bit_depth: clip.depth,
            output: if cpu {
                OutputPreference::Cpu(clip.format())
            } else {
                OutputPreference::Native
            },
            ..Default::default()
        })
        .expect("open decoder")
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

fn wgpu_device() -> (wgpu::Device, wgpu::Queue) {
    wgpu_device_with(
        wgpu::Features::TEXTURE_FORMAT_NV12
            | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
            | wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF
            | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD,
    )
}

fn wgpu_device_with(features: wgpu::Features) -> (wgpu::Device, wgpu::Queue) {
    let bus = std::env::var("HWMEDIA_VULKAN_PCI").expect("HWMEDIA_VULKAN_PCI");
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .into_iter()
        .find(|a| a.get_info().device_pci_bus_id == bus)
        .expect("Vulkan adapter for HWMEDIA_VULKAN_PCI");
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .unwrap()
}

fn cpu_bytes(frame: &VideoFrame) -> Vec<u8> {
    let FrameData::Cpu { planes, .. } = &frame.data else {
        panic!("cpu frame");
    };
    planes.iter().flat_map(|p| p.data.iter().copied()).collect()
}

fn reference(backend: &NvidiaBackend, clip: &Clip, chunks: &[Chunk]) -> Vec<(i64, Vec<u8>)> {
    let mut cpu = open(backend, clip, true);
    let mut frames = Vec::new();
    run(&mut cpu, chunks, |f| frames.push((f.pts_us, cpu_bytes(&f))));
    cpu.close();
    frames.sort_by_key(|f| f.0);
    assert_eq!(frames.len(), FRAMES);
    frames
}

fn compare_through_the_library(clip: &Clip, label: &str, route: BridgeRoute) {
    watchdog();
    let backend = NvidiaBackend::probe_ordinal(0).expect("NVDEC");
    let (device, queue) = wgpu_device();
    let bridge = match route {
        BridgeRoute::OpaqueFd => backend.wgpu_bridge(&device, &queue),
        BridgeRoute::PinnedCpu => backend.wgpu_bridge_pinned_only(&device, &queue),
    }
    .expect("bridge");
    let chunks = stream(clip);
    let want = reference(&backend, clip, &chunks);
    let mut native = open(&backend, clip, false);
    let mut checked = 0;
    let mut differing = 0;
    run(&mut native, &chunks, |frame| {
        let pts = frame.pts_us;
        let bridged = bridge.convert(frame).expect("convert");
        assert_eq!(bridged.route, route, "{label} took another route");
        assert_eq!(bridged.imported.format, clip.format(), "{label}");
        let planes = read_frame(&device, &queue, &bridged.imported).unwrap();
        let got: Vec<u8> = planes.iter().flat_map(|p| p.data.iter().copied()).collect();
        let (_, expected) = want.iter().find(|(p, _)| *p == pts).expect("pts");
        let bad = got.iter().zip(expected).filter(|(a, b)| a != b).count();
        if bad != 0 || got.len() != expected.len() {
            differing += 1;
            println!("  {label} pts {pts}: {bad} bytes differ");
        }
        checked += 1;
    });
    native.close();
    let stats = bridge.stats();
    println!("{label}: {checked} frames, {differing} differ, {stats:?}");
    assert_eq!(checked, FRAMES);
    assert_eq!(differing, 0, "{label} differs from the pinned CPU route");
    let expected_route_frames = FRAMES;
    match route {
        BridgeRoute::OpaqueFd => {
            assert_eq!(stats.opaque_frames as usize, expected_route_frames);
            assert_eq!(stats.pinned_cpu_frames, 0);
        }
        BridgeRoute::PinnedCpu => {
            assert_eq!(stats.pinned_cpu_frames as usize, expected_route_frames);
            assert_eq!(stats.opaque_frames, 0);
            assert_eq!(stats.refusals, 1);
        }
    }
}

#[test]
fn bridge_h264_1080p_equals_cpu_decode_bit_exact() {
    if gpu_enabled() {
        compare_through_the_library(&h264_1080p(), "H.264 1080p", BridgeRoute::OpaqueFd);
    }
}

#[test]
fn bridge_ten_bit_equals_cpu_decode_bit_exact_on_every_ten_bit_codec() {
    if !gpu_enabled() {
        return;
    }
    for codec in [Codec::Hevc, Codec::Vp9, Codec::Av1] {
        let label = format!("{codec:?} 1080p 10 bit");
        compare_through_the_library(&ten_bit(codec), &label, BridgeRoute::OpaqueFd);
    }
}

#[test]
fn pinned_fallback_ten_bit_equals_cpu_decode_bit_exact() {
    if gpu_enabled() {
        compare_through_the_library(
            &ten_bit(Codec::Hevc),
            "HEVC 10 bit pinned",
            BridgeRoute::PinnedCpu,
        );
    }
}

#[test]
fn a_device_without_sixteen_bit_planes_refuses_p010_by_name() {
    if !gpu_enabled() {
        return;
    }
    watchdog();
    let backend = NvidiaBackend::probe_ordinal(0).expect("NVDEC");
    let (device, queue) = wgpu_device_with(wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD);
    let bridge = backend.wgpu_bridge(&device, &queue).expect("bridge");
    let clip = ten_bit(Codec::Hevc);
    let chunks = stream(&clip);
    let mut native = open(&backend, &clip, false);
    let mut refused = 0;
    run(&mut native, &chunks, |frame| {
        let error = bridge.convert(frame).err().expect("refusal");
        assert_eq!(error.kind, hwmedia::ErrorKind::Unsupported);
        assert!(
            error.message.contains("TEXTURE_FORMAT_16BIT_NORM"),
            "{error}"
        );
        refused += 1;
    });
    native.close();
    assert_eq!(refused, FRAMES);
}

#[test]
fn pinned_fallback_h264_1080p_equals_cpu_decode_bit_exact() {
    if gpu_enabled() {
        compare_through_the_library(&h264_1080p(), "H.264 1080p pinned", BridgeRoute::PinnedCpu);
    }
}

#[test]
fn bridge_hevc_1632p_equals_cpu_decode_bit_exact() {
    if gpu_enabled() {
        compare_through_the_library(&hevc_1632p(), "HEVC 1632p", BridgeRoute::OpaqueFd);
    }
}

#[test]
fn held_frames_exhaust_the_pool_and_release_on_drop() {
    if !gpu_enabled() {
        return;
    }
    watchdog();
    let clip = &h264_1080p();
    let backend = NvidiaBackend::probe_ordinal(0).expect("NVDEC");
    let (device, queue) = wgpu_device();
    let bridge = backend
        .wgpu_bridge_with_pool(&device, &queue, 2)
        .expect("bridge");
    let chunks = stream(clip);
    let mut native = open(&backend, clip, false);
    let mut held = Vec::new();
    let mut refused = 0;
    run(&mut native, &chunks[..6], |frame| {
        match bridge.convert(frame) {
            Ok(b) => held.push(b),
            Err(e) => {
                assert_eq!(e.kind, hwmedia::ErrorKind::ResourceLimit);
                refused += 1;
            }
        }
    });
    assert_eq!(held.len(), 2);
    assert_eq!(refused, 4);
    held.clear();
    let again = run(&mut native, &chunks[..6], |frame| {
        let kept = bridge.convert(frame).expect("pool slots were released");
        drop(kept);
    });
    assert_eq!(again, 6);
    native.close();
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap_or_default()
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

fn fps(ms: &[f64]) -> f64 {
    let mut sorted = ms.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    1000.0 / sorted[sorted.len() / 2]
}

fn once(mut one: impl FnMut() -> usize) -> f64 {
    let start = Instant::now();
    let frames = one();
    assert_eq!(frames, FRAMES);
    start.elapsed().as_secs_f64() * 1000.0 / frames as f64
}

fn upload(queue: &wgpu::Queue, frame: &VideoFrame, luma: &wgpu::Texture, chroma: &wgpu::Texture) {
    let FrameData::Cpu { planes, .. } = &frame.data else {
        panic!("cpu frame");
    };
    let stride = planes[0].stride;
    let (luma_data, chroma_data) = planes[0].data.split_at(stride * luma.height() as usize);
    for (data, texture) in [(luma_data, luma), (chroma_data, chroma)] {
        queue.write_texture(
            texture.as_image_copy(),
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride as u32),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: texture.width(),
                height: texture.height(),
                depth_or_array_layers: 1,
            },
        );
    }
}

fn plain(device: &wgpu::Device, format: wgpu::TextureFormat, w: u32, h: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("plain"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn alternate(clip: &Clip, label: &str) {
    let backend = NvidiaBackend::probe_ordinal(0).expect("NVDEC");
    let (device, queue) = wgpu_device();
    let bridge = backend.wgpu_bridge(&device, &queue).expect("bridge");
    let chunks = stream(clip);
    let (width, height) = (clip.width, clip.height);
    let mut native = open(&backend, clip, false);
    let mut cpu = open(&backend, clip, true);
    let luma = plain(&device, wgpu::TextureFormat::R8Unorm, width, height);
    let chroma = plain(
        &device,
        wgpu::TextureFormat::Rg8Unorm,
        width / 2,
        height / 2,
    );
    let host = |cpu: &mut Box<VideoDecoder>| {
        once(|| {
            let count = run(cpu, &chunks, |f| upload(&queue, &f, &luma, &chroma));
            queue.submit([]);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            count
        })
    };
    let library = |native: &mut Box<VideoDecoder>| {
        once(|| {
            run(native, &chunks, |f| {
                let converted = bridge.convert(f).expect("convert");
                assert_eq!(converted.route, BridgeRoute::OpaqueFd);
            })
        })
    };
    host(&mut cpu);
    library(&mut native);
    let (mut host_a, mut host_b, mut lib) = (Vec::new(), Vec::new(), Vec::new());
    for round in 0..ROUNDS {
        let before = load();
        let a = host(&mut cpu);
        let c = library(&mut native);
        let b = host(&mut cpu);
        println!(
            "{label} round {round} load {before} -> {}: pinned cpu {a:.3} ms, library opaque {c:.3} ms, pinned cpu again {b:.3} ms",
            load()
        );
        host_a.push(a);
        lib.push(c);
        host_b.push(b);
    }
    let spread = (fps(&host_a) - fps(&host_b)).abs() / fps(&host_a) * 100.0;
    println!(
        "{label} median fps: pinned cpu A {:.0}, pinned cpu B {:.0} (A/A {spread:.1} percent), library opaque fd {:.0}, stats {:?}",
        fps(&host_a),
        fps(&host_b),
        fps(&lib),
        bridge.stats()
    );
    native.close();
    cpu.close();
}

#[test]
fn library_route_against_pinned_cpu_route_alternating() {
    if !gpu_enabled() {
        return;
    }
    watchdog();
    alternate(&h264_1080p(), "H.264 1080p");
    alternate(&hevc_1632p(), "HEVC 1632p");
}
