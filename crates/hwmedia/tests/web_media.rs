#![cfg(target_arch = "wasm32")]

use std::sync::Arc;

use hwmedia::web::WebBackend;
use hwmedia::{
    AudioData, AudioDecoderConfig, AudioEncoderConfig, Backend, Chunk, Codec, Event, FrameData,
    ImageDecoderConfig, Instance, NativeKind, OutputPreference, PixelFormat, SampleFormat, Samples,
    SubmitError, VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput,
};
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

const PNG_1X1: [u8; 67] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae,
];

async fn sleep() {
    let f = js_sys::Function::new_with_args("", "return new Promise(r => setTimeout(r, 2))");
    let p: js_sys::Promise = f.call0(&wasm_bindgen::JsValue::NULL).unwrap().into();
    wasm_bindgen_futures::JsFuture::from(p).await.unwrap();
}

async fn collect<I, O>(
    inst: &mut dyn Instance<Input = I, Output = O>,
    id: hwmedia::FlushId,
) -> Vec<Event<O>> {
    let mut events = Vec::new();
    for _ in 0..3000 {
        match inst.poll() {
            None => sleep().await,
            Some(Event::Error(e)) => panic!("error event: {e}"),
            Some(event) => {
                let done = matches!(&event, Event::Flushed(g) if *g == id);
                events.push(event);
                if done {
                    return events;
                }
            }
        }
    }
    panic!("flush never arrived");
}

fn tone(frames: usize, start: usize) -> AudioData {
    let samples: Vec<f32> = (0..frames * 2)
        .map(|i| (((start * 2 + i) as f32) * 0.01).sin() * 0.3)
        .collect();
    AudioData {
        sample_rate: 48000,
        channels: 2,
        format: SampleFormat::F32Interleaved,
        pts_us: (start as i64) * 1_000_000 / 48000,
        samples: Samples::F32(samples),
    }
}

#[wasm_bindgen_test]
async fn opus_round_trip() {
    let web = WebBackend::new();
    web.probe().await;
    let backend: Arc<dyn Backend> = Arc::new(web);
    let mut enc = backend
        .open_audio_encoder(AudioEncoderConfig {
            codec: Codec::Opus,
            sample_rate: 48000,
            channels: 2,
            bitrate_bps: 64_000,
            allow_not_hardware: true,
        })
        .unwrap();
    for n in 0..10 {
        let mut input = tone(960, n * 960);
        loop {
            match enc.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    enc.poll();
                    sleep().await;
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
    let id = enc.flush().unwrap();
    let events = collect(enc.as_mut(), id).await;
    let chunks: Vec<Chunk> = events
        .into_iter()
        .filter_map(|e| {
            if let Event::Output(c) = e {
                Some(c)
            } else {
                None
            }
        })
        .collect();
    assert!(!chunks.is_empty());

    let mut dec = backend
        .open_audio_decoder(AudioDecoderConfig {
            codec: Codec::Opus,
            sample_rate: 48000,
            channels: 2,
            side_data: Vec::new(),
            sample_format: None,
            allow_not_hardware: true,
            object_audio: false,
        })
        .unwrap();
    let count = chunks.len();
    let mut early = Vec::new();
    for c in chunks {
        let mut input = c;
        loop {
            match dec.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    early.extend(dec.poll());
                    sleep().await;
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
    let id = dec.flush().unwrap();
    let mut events = early;
    events.extend(collect(dec.as_mut(), id).await);
    let frames: usize = events
        .iter()
        .filter_map(|e| {
            if let Event::Output(a) = e {
                Some(a.frames())
            } else {
                None
            }
        })
        .sum();
    assert!(
        frames >= 960 * 8,
        "decoded {frames} frames from {count} chunks"
    );
    assert!(events.iter().any(|e| matches!(e, Event::FormatChanged(_))));
}

#[wasm_bindgen_test]
async fn png_decodes_to_cpu_and_native() {
    let web = WebBackend::new();
    web.probe().await;
    let backend: Arc<dyn Backend> = Arc::new(web);
    for (output, native) in [
        (OutputPreference::Cpu(PixelFormat::Rgba8), false),
        (OutputPreference::Native, true),
    ] {
        let mut dec = backend
            .open_image_decoder(ImageDecoderConfig {
                codec: Codec::Png,
                output,
                allow_not_hardware: true,
            })
            .unwrap();
        dec.submit(Chunk::new(PNG_1X1.to_vec(), 0, true))
            .map_err(|_| "submit")
            .unwrap();
        let id = dec.flush().unwrap();
        let events = collect(dec.as_mut(), id).await;
        let image = events
            .into_iter()
            .find_map(|e| {
                if let Event::Output(i) = e {
                    Some(i)
                } else {
                    None
                }
            })
            .expect("an image");
        assert_eq!((image.width, image.height), (1, 1));
        match image.data {
            FrameData::Cpu { format, planes } => {
                assert!(!native);
                assert_eq!(format, PixelFormat::Rgba8);
                assert_eq!(planes[0].data.len(), 4);
            }
            FrameData::Native(n) => {
                assert!(native);
                assert_eq!(n.kind, NativeKind::BrowserVideoFrame);
                assert!(hwmedia::web::browser_video_frame(&n).is_some());
            }
        }
    }
}

#[wasm_bindgen_test]
async fn decoded_video_is_native_or_cpu_on_request() {
    let web = WebBackend::new();
    web.probe().await;
    let backend: Arc<dyn Backend> = Arc::new(web);
    let w = 64u32;
    let h = 48u32;
    let frame = |pts| hwmedia::VideoFrame {
        width: w,
        height: h,
        pts_us: pts,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::I420,
            planes: vec![
                hwmedia::Plane {
                    data: vec![90; (w * h) as usize],
                    stride: w as usize,
                },
                hwmedia::Plane {
                    data: vec![128; (w * h / 4) as usize],
                    stride: (w / 2) as usize,
                },
                hwmedia::Plane {
                    data: vec![128; (w * h / 4) as usize],
                    stride: (w / 2) as usize,
                },
            ],
        },
    };
    let mut enc = backend
        .open_video_encoder(VideoEncoderConfig {
            codec: Codec::Vp8,
            width: w,
            height: h,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bitrate_bps: 200_000,
            allow_not_hardware: true,
            ..Default::default()
        })
        .unwrap();
    enc.submit(VideoEncoderInput {
        frame: frame(0),
        key_frame: true,
    })
    .map_err(|_| "submit")
    .unwrap();
    let id = enc.flush().unwrap();
    let chunk = collect(enc.as_mut(), id)
        .await
        .into_iter()
        .find_map(|e| {
            if let Event::Output(c) = e {
                Some(c)
            } else {
                None
            }
        })
        .unwrap();
    for (output, native) in [
        (OutputPreference::Native, true),
        (OutputPreference::Cpu(PixelFormat::I420), false),
    ] {
        let mut dec = backend
            .open_video_decoder(VideoDecoderConfig {
                codec: Codec::Vp8,
                width: w,
                height: h,
                output,
                allow_not_hardware: true,
                ..Default::default()
            })
            .unwrap();
        dec.submit(chunk.clone()).map_err(|_| "submit").unwrap();
        let id = dec.flush().unwrap();
        let frame = collect(dec.as_mut(), id)
            .await
            .into_iter()
            .find_map(|e| {
                if let Event::Output(f) = e {
                    Some(f)
                } else {
                    None
                }
            })
            .unwrap();
        match frame.data {
            FrameData::Native(n) => {
                assert!(native);
                assert_eq!(n.kind, NativeKind::BrowserVideoFrame);
                let browser = hwmedia::web::browser_video_frame(&n).unwrap();
                let (format, planes) = hwmedia::web::copy_frame_to_cpu(&browser, None)
                    .await
                    .unwrap();
                browser.close();
                assert!(!planes.is_empty());
                assert!(matches!(
                    format,
                    PixelFormat::I420 | PixelFormat::Nv12 | PixelFormat::Rgba8
                ));
            }
            FrameData::Cpu { format, planes } => {
                assert!(!native);
                assert_eq!(format, PixelFormat::I420);
                assert_eq!(planes.len(), 3);
                assert_eq!(planes[0].data.len(), (w * h) as usize);
                let mean = planes[0].data.iter().map(|b| *b as u32).sum::<u32>()
                    / planes[0].data.len() as u32;
                assert!((70..110).contains(&mean), "luma mean {mean}");
            }
        }
    }
}
