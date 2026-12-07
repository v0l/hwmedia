#![cfg(all(feature = "wgpu", target_arch = "wasm32"))]

use hwmedia::wgpu_import::read_frame_async;
use hwmedia::{
    import_to_wgpu, import_to_wgpu_with_queue, ErrorKind, FrameData, NativeFrame, NativeKind,
    PixelFormat, VideoFrame,
};
use wasm_bindgen_test::*;
use web_sys::{VideoFrameBufferInit, VideoPixelFormat};

wasm_bindgen_test_configure!(run_in_browser);

const W: usize = 64;
const H: usize = 48;

fn rgba_pattern() -> Vec<u8> {
    let mut data = vec![0u8; W * H * 4];
    for y in 0..H {
        for x in 0..W {
            let at = (y * W + x) * 4;
            data[at] = (x * 4) as u8;
            data[at + 1] = (y * 5) as u8;
            data[at + 2] = ((x + y) * 3) as u8;
            data[at + 3] = 255;
        }
    }
    data
}

fn browser_frame(data: &[u8]) -> VideoFrame {
    let init = VideoFrameBufferInit::new(H as u32, W as u32, VideoPixelFormat::Rgba, 0);
    let mut bytes = data.to_vec();
    let video =
        web_sys::VideoFrame::new_with_u8_slice_and_video_frame_buffer_init(&mut bytes, &init)
            .expect("VideoFrame");
    VideoFrame {
        width: W as u32,
        height: H as u32,
        pts_us: 0,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Native(hwmedia::web::native_frame(video)),
    }
}

async fn webgpu() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = match instance
        .request_adapter(&wgpu::RequestAdapterOptions::default())
        .await
    {
        Ok(adapter) => adapter,
        Err(e) => {
            web_sys::console::log_1(&format!("request_adapter: {e}").into());
            return None;
        }
    };
    adapter
        .request_device(&wgpu::DeviceDescriptor::default())
        .await
        .ok()
}

#[wasm_bindgen_test]
async fn browser_video_frame_imports_into_webgpu_and_reads_back_the_pattern() {
    let Some((device, queue)) = webgpu().await else {
        panic!("no WebGPU adapter in this browser");
    };
    let source = rgba_pattern();
    let frame = browser_frame(&source);
    let imported = import_to_wgpu_with_queue(&device, &queue, &frame).expect("import");
    assert_eq!(imported.format, PixelFormat::Rgba8);
    let planes = read_frame_async(&device, &queue, &imported)
        .await
        .expect("read back");
    assert_eq!(planes.len(), 1);
    assert_eq!(planes[0].data, source);
}

#[wasm_bindgen_test]
async fn browser_frames_without_a_queue_and_foreign_frames_are_refused() {
    let Some((device, _queue)) = webgpu().await else {
        return;
    };
    let frame = browser_frame(&rgba_pattern());
    let e = import_to_wgpu(&device, &frame).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    for kind in [
        NativeKind::DmaBuf,
        NativeKind::IoSurface,
        NativeKind::CvPixelBuffer,
        NativeKind::D3d11SharedHandle,
        NativeKind::AHardwareBuffer,
    ] {
        let foreign = VideoFrame {
            data: FrameData::Native(NativeFrame {
                kind,
                handle: 0,
                drm_fourcc: 0,
                drm_modifier: 0,
                device: None,
                dma_planes: Vec::new(),
                owner: None,
            }),
            ..browser_frame(&rgba_pattern())
        };
        let e = import_to_wgpu(&device, &foreign).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Unsupported, "{kind:?}");
    }
}
