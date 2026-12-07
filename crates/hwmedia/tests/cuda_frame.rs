use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use hwmedia::{
    CudaDeviceFrame, CudaPlane, FrameData, NativeFrame, NativeKind, PixelFormat, VideoFrame,
};

struct Unmap(Arc<AtomicUsize>);

impl Drop for Unmap {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn frame(unmaps: &Arc<AtomicUsize>) -> VideoFrame {
    let planes = vec![
        CudaPlane {
            offset: 0,
            width_bytes: 64,
            rows: 32,
        },
        CudaPlane {
            offset: 512 * 32,
            width_bytes: 64,
            rows: 16,
        },
    ];
    let device = CudaDeviceFrame::new(
        0x1000,
        512,
        PixelFormat::Nv12,
        planes,
        Box::new(Unmap(unmaps.clone())),
    );
    VideoFrame {
        width: 64,
        height: 32,
        pts_us: 7,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Native(NativeFrame::cuda_device(device)),
    }
}

#[test]
fn cuda_frame_describes_its_planes() {
    let unmaps = Arc::new(AtomicUsize::new(0));
    let frame = frame(&unmaps);
    let FrameData::Native(native) = &frame.data else {
        panic!("native frame expected");
    };
    assert_eq!(native.kind, NativeKind::CudaDevice);
    let cuda = native.cuda().expect("cuda frame");
    assert_eq!(cuda.pitch, 512);
    assert_eq!(cuda.format, PixelFormat::Nv12);
    assert_eq!(cuda.plane_ptr(0), Some(0x1000));
    assert_eq!(cuda.plane_ptr(1), Some(0x1000 + 512 * 32));
    assert_eq!(cuda.plane_ptr(2), None);
}

#[test]
fn cuda_frame_unmaps_once_after_the_last_clone_drops() {
    let unmaps = Arc::new(AtomicUsize::new(0));
    let frame = frame(&unmaps);
    let copy = frame.clone();
    drop(frame);
    assert_eq!(unmaps.load(Ordering::SeqCst), 0);
    drop(copy);
    assert_eq!(unmaps.load(Ordering::SeqCst), 1);
}

#[test]
fn other_native_kinds_have_no_cuda_view() {
    let native = NativeFrame {
        kind: NativeKind::DmaBuf,
        handle: 0,
        drm_fourcc: 0,
        drm_modifier: 0,
        device: None,
        dma_planes: Vec::new(),
        owner: None,
    };
    assert!(native.cuda().is_none());
}
