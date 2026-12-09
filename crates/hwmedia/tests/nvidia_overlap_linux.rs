#![cfg(all(feature = "wgpu", target_os = "linux", target_pointer_width = "64"))]

use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use hwmedia::{
    Backend, Codec, Error, ErrorKind, Event, OutputPreference, PixelFormat, SubmitError,
    VideoDecoderConfig, VideoEncoderConfig,
};
use hwmedia::{NvidiaBackend, VaapiBackend};

#[path = "support/streams.rs"]
mod streams;

fn vulkan_video_device(bus: &str) -> Result<(), Error> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .into_iter()
        .find(|a| a.get_info().device_pci_bus_id == bus)
        .expect("Vulkan adapter of HWMEDIA_VULKAN_PCI");
    hwmedia::vkvideo::request_device(&adapter, &wgpu::DeviceDescriptor::default()).map(|_| ())
}

fn nvenc_session(backend: &NvidiaBackend) -> Result<(), Error> {
    backend
        .open_video_encoder(VideoEncoderConfig {
            codec: Codec::H264,
            width: streams::WIDTH,
            height: streams::HEIGHT,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bitrate_bps: 2_000_000,
            ..Default::default()
        })
        .map(|_| ())
}

#[test]
fn overlapping_nvidia_contexts_in_one_process_are_refused_not_wedged() {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and HWMEDIA_VULKAN_PCI, run under gpu-run 1");
        return;
    }
    let bus = std::env::var("HWMEDIA_VULKAN_PCI").expect("HWMEDIA_VULKAN_PCI names GPU1");
    let ordinal: usize = std::env::var("HWMEDIA_NVIDIA_ORDINAL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    std::env::remove_var("CUDA_VISIBLE_DEVICES");
    std::env::remove_var("NVD_GPU");

    let nvenc_backend = Arc::new(NvidiaBackend::probe_ordinal(ordinal).expect("NVENC on GPU1"));
    let backend = VaapiBackend::probe_node(&format!("/dev/dri/by-path/pci-{bus}-render"));
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::H264,
            width: streams::WIDTH,
            height: streams::HEIGHT,
            output: OutputPreference::Cpu(PixelFormat::Nv12),
            ..Default::default()
        })
        .expect("open the NVIDIA VA-API decoder");
    let mut chunks = streams::chunks(&Codec::H264).into_iter();
    let mut outputs = 0;
    let deadline = Instant::now() + Duration::from_secs(30);
    while outputs == 0 {
        assert!(
            Instant::now() < deadline,
            "the first VA-API frame never came"
        );
        if let Some(chunk) = chunks.next() {
            let mut input = chunk;
            while let Err(SubmitError::Full(back)) = decoder.submit(input) {
                input = back;
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        match decoder.poll() {
            Some(Event::Output(_)) => outputs += 1,
            Some(Event::Error(e)) => panic!("{e}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }

    let barrier = Arc::new(Barrier::new(3));
    let vulkan = {
        let (barrier, bus) = (barrier.clone(), bus.clone());
        std::thread::spawn(move || {
            barrier.wait();
            vulkan_video_device(&bus)
        })
    };
    let nvenc = {
        let barrier = barrier.clone();
        let nvenc_backend = nvenc_backend.clone();
        std::thread::spawn(move || {
            barrier.wait();
            nvenc_session(&nvenc_backend)
        })
    };
    barrier.wait();

    for chunk in chunks {
        let mut input = chunk;
        while let Err(SubmitError::Full(back)) = decoder.submit(input) {
            input = back;
            while let Some(Event::Output(_)) = decoder.poll() {
                outputs += 1;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let flush = decoder.flush().expect("flush");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "the VA-API decode never flushed");
        match decoder.poll() {
            Some(Event::Output(_)) => outputs += 1,
            Some(Event::Flushed(id)) if id == flush => break,
            Some(Event::Error(e)) => panic!("{e}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    println!("vaapi frames {outputs}");

    for (name, result) in [
        ("vulkan", vulkan.join().expect("vulkan thread")),
        ("nvenc", nvenc.join().expect("nvenc thread")),
    ] {
        let error = result.expect_err(&format!("{name} opened beside a live VA-API context"));
        println!("{name}: {error}");
        assert_eq!(error.kind, ErrorKind::Unsupported, "{name}");
        assert!(
            error.message.contains("NVIDIA VA-API decode context"),
            "{name}: {}",
            error.message
        );
    }
}
