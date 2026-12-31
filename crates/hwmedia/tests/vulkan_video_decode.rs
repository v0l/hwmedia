#![cfg(all(feature = "wgpu", target_os = "linux"))]

use std::time::{Duration, Instant};

use hwmedia::vkvideo::{request_device, VulkanVideoBackend};
use hwmedia::wgpu_import::{import_to_wgpu_with_queue, read_frame};
use hwmedia::{
    Backend, Codec, Direction, Event, FrameData, Media, NativeKind, OutputPreference, SubmitError,
    VideoDecoderConfig, VideoFrame,
};

#[path = "support/streams.rs"]
mod streams;

const DEADLINE: Duration = Duration::from_secs(90);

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

#[inline(never)]
fn poison_stack(byte: u8) {
    let mut block = [0u8; 16384];
    block.fill(byte);
    std::hint::black_box(&mut block);
}

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and HWMEDIA_VULKAN_PCI, run under gpu-run 1");
        return None;
    }
    watchdog();
    let bus = std::env::var("HWMEDIA_VULKAN_PCI").expect("HWMEDIA_VULKAN_PCI");
    disable_unique_handles();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .into_iter()
        .find(|a| a.get_info().device_pci_bus_id == bus)
        .expect("Vulkan adapter for HWMEDIA_VULKAN_PCI");
    Some(request_device(&adapter, &wgpu::DeviceDescriptor::default()).expect("device"))
}

fn decode(backend: &VulkanVideoBackend, codec: Codec) -> Vec<VideoFrame> {
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec: codec.clone(),
            width: streams::WIDTH,
            height: streams::HEIGHT,
            output: OutputPreference::Native,
            ..Default::default()
        })
        .expect("open decoder");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut frames = Vec::new();
    for chunk in streams::chunks(&codec) {
        let mut input = chunk;
        loop {
            assert!(Instant::now() < deadline, "decode timed out");
            match decoder.submit({
                poison_stack(0xAA);
                input
            }) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    if let Some(Event::Output(f)) = decoder.poll() {
                        frames.push(f);
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
        while let Some(event) = decoder.poll() {
            match event {
                Event::Output(f) => frames.push(f),
                Event::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
    }
    let id = decoder.flush().unwrap();
    while Instant::now() < deadline {
        match decoder.poll() {
            Some(Event::Output(f)) => frames.push(f),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    frames.sort_by_key(|f| f.pts_us);
    frames
}

fn matches_ffmpeg(codec: Codec) {
    let Some((device, queue)) = device() else {
        return;
    };
    let backend = VulkanVideoBackend::new(&device).expect("backend");
    assert!(backend
        .capabilities()
        .find(Media::Video, Direction::Decode, &codec)
        .iter()
        .any(|e| e.max_width >= streams::WIDTH));
    let frames = decode(&backend, codec.clone());
    let want = streams::reference_adler32(&codec);
    assert_eq!(frames.len(), want.len());
    let mut got = Vec::new();
    for frame in &frames {
        let FrameData::Native(native) = &frame.data else {
            panic!("native frame expected");
        };
        assert_eq!(native.kind, NativeKind::VulkanVideo);
        assert_eq!(
            (frame.width, frame.height),
            (streams::WIDTH, streams::HEIGHT)
        );
        let imported = import_to_wgpu_with_queue(&device, &queue, frame).expect("import");
        let planes = read_frame(&device, &queue, &imported).expect("readback");
        let mut bytes = Vec::new();
        for plane in &planes {
            bytes.extend_from_slice(&plane.data);
        }
        got.push(streams::adler32(&bytes));
    }
    assert_eq!(
        got, want,
        "readback differs from the ffmpeg software decode"
    );
}

#[test]
fn frames_outlive_the_decoder_and_the_backend() {
    let Some((device, queue)) = device() else {
        return;
    };
    let backend = VulkanVideoBackend::new(&device).expect("backend");
    let frames = decode(&backend, Codec::H264);
    drop(backend);
    let want = streams::reference_adler32(&Codec::H264);
    let mut got = Vec::new();
    for frame in &frames {
        let imported = import_to_wgpu_with_queue(&device, &queue, frame).expect("import");
        let planes = read_frame(&device, &queue, &imported).expect("readback");
        let mut bytes = Vec::new();
        for plane in &planes {
            bytes.extend_from_slice(&plane.data);
        }
        got.push(streams::adler32(&bytes));
    }
    assert_eq!(got, want);
    drop(frames);
}

#[test]
fn h264_decodes_into_the_wgpu_device() {
    matches_ffmpeg(Codec::H264);
}

#[test]
fn hevc_decodes_into_the_wgpu_device() {
    matches_ffmpeg(Codec::Hevc);
}

#[test]
fn av1_has_a_capability_table_row() {
    let Some((device, _queue)) = device() else {
        return;
    };
    let backend = VulkanVideoBackend::new(&device).expect("backend");
    let capabilities = backend.capabilities();
    let rows = capabilities.find(Media::Video, Direction::Decode, &Codec::Av1);
    let row = rows.first().expect("an AV1 row");
    for entry in &capabilities.entries {
        println!("{} {}x{}", entry.codec, entry.min_width, entry.min_height);
        assert!(entry.min_width > 0 && entry.min_width <= streams::WIDTH);
        assert!(entry.min_height > 0 && entry.min_height <= streams::HEIGHT);
    }
    assert_eq!(row.provider, "vulkan-video");
    assert!(row.bit_depths.contains(&8));
    assert!(row.max_width >= streams::WIDTH && row.max_height >= streams::HEIGHT);
}

#[test]
fn av1_decodes_into_the_wgpu_device() {
    matches_ffmpeg(Codec::Av1);
}
