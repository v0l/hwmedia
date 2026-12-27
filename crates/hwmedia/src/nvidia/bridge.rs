use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::{
    ColorSpace, CudaDeviceFrame, Error, FrameData, HdrMetadata, Layer, PixelFormat, VideoFrame,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeRoute {
    OpaqueFd,
    PinnedCpu,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BridgeStats {
    pub opaque_frames: u64,
    pub pinned_cpu_frames: u64,
    pub refusals: u64,
    pub last_refusal: Option<String>,
}

pub(crate) trait Path<S>: Send + Sync {
    fn create(&self, format: PixelFormat, width: u32, height: u32) -> Result<S, Error>;
    fn fill(&self, slot: &mut S, frame: &CudaDeviceFrame) -> Result<(), Error>;
}

pub(crate) enum Taken {
    Exhausted,
    Refused(Error),
}

pub(crate) struct Pool<S> {
    free: Mutex<Vec<S>>,
    created: Mutex<usize>,
    capacity: usize,
}

impl<S> Pool<S> {
    pub(crate) fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            free: Mutex::new(Vec::new()),
            created: Mutex::new(0),
            capacity: capacity.max(1),
        })
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn take(
        self: &Arc<Self>,
        make: impl FnOnce() -> Result<S, Error>,
    ) -> Result<Lease<S>, Taken> {
        if let Some(slot) = self.free.lock().unwrap().pop() {
            return Ok(Lease::new(slot, self.clone()));
        }
        {
            let mut created = self.created.lock().unwrap();
            if *created >= self.capacity {
                return Err(Taken::Exhausted);
            }
            *created += 1;
        }
        match make() {
            Ok(slot) => Ok(Lease::new(slot, self.clone())),
            Err(e) => {
                *self.created.lock().unwrap() -= 1;
                Err(Taken::Refused(e))
            }
        }
    }
}

pub(crate) struct Lease<S> {
    slot: Option<S>,
    pool: Arc<Pool<S>>,
}

impl<S> Lease<S> {
    fn new(slot: S, pool: Arc<Pool<S>>) -> Self {
        Self {
            slot: Some(slot),
            pool,
        }
    }

    pub(crate) fn slot(&self) -> &S {
        self.slot.as_ref().expect("a lease holds its slot")
    }

    fn slot_mut(&mut self) -> &mut S {
        self.slot.as_mut().expect("a lease holds its slot")
    }
}

impl<S> Drop for Lease<S> {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            self.pool.free.lock().unwrap().push(slot);
        }
    }
}

struct SizePools<S> {
    opaque: Arc<Pool<S>>,
    pinned: Arc<Pool<S>>,
    opaque_refused: AtomicBool,
}

pub(crate) struct Routed<S> {
    pub lease: Lease<S>,
    pub route: BridgeRoute,
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub pts_us: i64,
    pub duration_us: Option<i64>,
    pub color: ColorSpace,
    pub hdr: Option<HdrMetadata>,
}

type SizeMap<S> = HashMap<(PixelFormat, u32, u32), Arc<SizePools<S>>>;

pub(crate) struct Router<S> {
    opaque: Box<dyn Path<S>>,
    pinned: Box<dyn Path<S>>,
    capacity: usize,
    sizes: Mutex<SizeMap<S>>,
    stats: Mutex<BridgeStats>,
}

impl<S> Router<S> {
    pub(crate) fn new(opaque: Box<dyn Path<S>>, pinned: Box<dyn Path<S>>, capacity: usize) -> Self {
        Self {
            opaque,
            pinned,
            capacity,
            sizes: Mutex::new(HashMap::new()),
            stats: Mutex::new(BridgeStats::default()),
        }
    }

    pub(crate) fn stats(&self) -> BridgeStats {
        self.stats.lock().unwrap().clone()
    }

    fn pools(&self, format: PixelFormat, width: u32, height: u32) -> Arc<SizePools<S>> {
        self.sizes
            .lock()
            .unwrap()
            .entry((format, width, height))
            .or_insert_with(|| {
                Arc::new(SizePools {
                    opaque: Pool::new(self.capacity),
                    pinned: Pool::new(self.capacity),
                    opaque_refused: AtomicBool::new(false),
                })
            })
            .clone()
    }

    fn refused(&self, error: &Error) {
        let mut stats = self.stats.lock().unwrap();
        stats.refusals += 1;
        stats.last_refusal = Some(error.message.clone());
    }

    fn exhausted(what: &str, capacity: usize) -> Error {
        Error::resource_limit(format!(
            "all {capacity} {what} frames are still held, drop converted frames before converting more"
        ))
    }

    pub(crate) fn convert(&self, frame: VideoFrame) -> Result<Routed<S>, Error> {
        let FrameData::Native(native) = &frame.data else {
            return Err(Error::unsupported(
                Layer::Backend,
                "only CUDA device frames are bridged",
            ));
        };
        let cuda = native.cuda().ok_or_else(|| {
            Error::unsupported(
                Layer::Backend,
                format!("{:?} frames are not CUDA device frames", native.kind),
            )
        })?;
        let format = cuda.format;
        if !matches!(format, PixelFormat::Nv12 | PixelFormat::P010) || cuda.planes.len() != 2 {
            return Err(Error::unsupported(
                Layer::Backend,
                format!("{format:?} CUDA frames are not bridged, only NV12 and P010"),
            ));
        }
        let (width, height) = (frame.width, frame.height);
        let pools = self.pools(format, width, height);
        let (lease, route) = self.fill(&pools, cuda, width, height)?;
        let routed = Routed {
            lease,
            route,
            format,
            width,
            height,
            pts_us: frame.pts_us,
            duration_us: frame.duration_us,
            color: frame.color,
            hdr: frame.hdr,
        };
        drop(frame);
        let mut stats = self.stats.lock().unwrap();
        match route {
            BridgeRoute::OpaqueFd => stats.opaque_frames += 1,
            BridgeRoute::PinnedCpu => stats.pinned_cpu_frames += 1,
        }
        Ok(routed)
    }

    fn fill(
        &self,
        pools: &SizePools<S>,
        cuda: &CudaDeviceFrame,
        width: u32,
        height: u32,
    ) -> Result<(Lease<S>, BridgeRoute), Error> {
        if !pools.opaque_refused.load(Ordering::Relaxed) {
            match pools
                .opaque
                .take(|| self.opaque.create(cuda.format, width, height))
            {
                Ok(mut lease) => match self.opaque.fill(lease.slot_mut(), cuda) {
                    Ok(()) => return Ok((lease, BridgeRoute::OpaqueFd)),
                    Err(e) => self.refused(&e),
                },
                Err(Taken::Exhausted) => {
                    return Err(Self::exhausted("opaque fd", pools.opaque.capacity()))
                }
                Err(Taken::Refused(e)) => {
                    pools.opaque_refused.store(true, Ordering::Relaxed);
                    self.refused(&e);
                }
            }
        }
        let mut lease = match pools
            .pinned
            .take(|| self.pinned.create(cuda.format, width, height))
        {
            Ok(lease) => lease,
            Err(Taken::Exhausted) => {
                return Err(Self::exhausted("pinned CPU route", pools.pinned.capacity()))
            }
            Err(Taken::Refused(e)) => return Err(e),
        };
        self.pinned.fill(lease.slot_mut(), cuda)?;
        Ok((lease, BridgeRoute::PinnedCpu))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CudaPlane, NativeFrame};
    use std::sync::atomic::AtomicUsize;

    struct Unmap(Arc<AtomicUsize>);

    impl Drop for Unmap {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn frame(width: u32, height: u32, unmaps: &Arc<AtomicUsize>) -> VideoFrame {
        frame_of(PixelFormat::Nv12, width, height, unmaps)
    }

    fn frame_of(
        format: PixelFormat,
        width: u32,
        height: u32,
        unmaps: &Arc<AtomicUsize>,
    ) -> VideoFrame {
        let planes = vec![
            CudaPlane {
                offset: 0,
                width_bytes: width as usize,
                rows: height as usize,
            },
            CudaPlane {
                offset: 512 * height as usize,
                width_bytes: width as usize,
                rows: height as usize / 2,
            },
        ];
        let device =
            CudaDeviceFrame::new(0x1000, 512, format, planes, Box::new(Unmap(unmaps.clone())));
        VideoFrame {
            width,
            height,
            pts_us: 9,
            duration_us: None,
            color: Default::default(),
            hdr: None,
            data: FrameData::Native(NativeFrame::cuda_device(device)),
        }
    }

    #[derive(Default)]
    struct Script {
        creates: AtomicUsize,
        fills: AtomicUsize,
        refuse_create: AtomicBool,
        refuse_fill: AtomicBool,
        unmaps_at_fill: Mutex<Vec<usize>>,
        unmaps: Mutex<Option<Arc<AtomicUsize>>>,
    }

    struct Fake {
        script: Arc<Script>,
        name: &'static str,
    }

    impl Path<usize> for Fake {
        fn create(&self, _: PixelFormat, _: u32, _: u32) -> Result<usize, Error> {
            if self.script.refuse_create.load(Ordering::SeqCst) {
                return Err(Error::unsupported(
                    Layer::Os,
                    format!("{} create", self.name),
                ));
            }
            Ok(self.script.creates.fetch_add(1, Ordering::SeqCst))
        }

        fn fill(&self, _: &mut usize, _: &CudaDeviceFrame) -> Result<(), Error> {
            if let Some(unmaps) = self.script.unmaps.lock().unwrap().as_ref() {
                self.script
                    .unmaps_at_fill
                    .lock()
                    .unwrap()
                    .push(unmaps.load(Ordering::SeqCst));
            }
            if self.script.refuse_fill.load(Ordering::SeqCst) {
                return Err(Error::unsupported(Layer::Os, format!("{} copy", self.name)));
            }
            self.script.fills.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn router(capacity: usize) -> (Router<usize>, Arc<Script>, Arc<Script>) {
        let opaque = Arc::new(Script::default());
        let pinned = Arc::new(Script::default());
        let router = Router::new(
            Box::new(Fake {
                script: opaque.clone(),
                name: "opaque",
            }),
            Box::new(Fake {
                script: pinned.clone(),
                name: "pinned",
            }),
            capacity,
        );
        (router, opaque, pinned)
    }

    #[test]
    fn pool_grows_to_its_capacity_and_reuses_released_slots() {
        let pool = Pool::<usize>::new(2);
        let mut next = 0;
        let mut make = || {
            next += 1;
            Ok(next)
        };
        let a = pool.take(&mut make).ok().unwrap();
        let b = pool.take(&mut make).ok().unwrap();
        assert_eq!((*a.slot(), *b.slot()), (1, 2));
        assert!(matches!(pool.take(&mut make), Err(Taken::Exhausted)));
        assert_eq!(*pool.created.lock().unwrap(), 2);
        drop(a);
        assert_eq!(pool.free.lock().unwrap().len(), 1);
        let again = pool.take(&mut make).ok().unwrap();
        assert_eq!(*again.slot(), 1);
        assert_eq!(*pool.created.lock().unwrap(), 2);
    }

    #[test]
    fn pool_failed_make_frees_the_reservation() {
        let pool = Pool::<usize>::new(1);
        let failed = pool.take(|| Err(Error::unsupported(Layer::Os, "no")));
        assert!(matches!(failed, Err(Taken::Refused(_))));
        assert_eq!(*pool.created.lock().unwrap(), 0);
        assert!(pool.take(|| Ok(7)).is_ok());
    }

    #[test]
    fn lease_outlives_the_pool_handle() {
        let pool = Pool::<usize>::new(1);
        let lease = pool.take(|| Ok(3)).ok().unwrap();
        let weak = Arc::downgrade(&pool);
        drop(pool);
        assert!(weak.upgrade().is_some());
        drop(lease);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn slots_drop_with_the_pool_after_the_last_lease() {
        struct Marker(Arc<AtomicUsize>);
        impl Drop for Marker {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let drops = Arc::new(AtomicUsize::new(0));
        let pool = Pool::<Marker>::new(2);
        let a = pool.take(|| Ok(Marker(drops.clone()))).ok().unwrap();
        let b = pool.take(|| Ok(Marker(drops.clone()))).ok().unwrap();
        drop(a);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        drop(pool);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        drop(b);
        assert_eq!(drops.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn opaque_route_is_taken_and_counted() {
        let (router, opaque, pinned) = router(3);
        let unmaps = Arc::new(AtomicUsize::new(0));
        let routed = router.convert(frame(64, 32, &unmaps)).unwrap();
        assert_eq!(routed.route, BridgeRoute::OpaqueFd);
        assert_eq!((routed.width, routed.height, routed.pts_us), (64, 32, 9));
        let stats = router.stats();
        assert_eq!((stats.opaque_frames, stats.pinned_cpu_frames), (1, 0));
        assert_eq!(opaque.fills.load(Ordering::SeqCst), 1);
        assert_eq!(pinned.fills.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn surface_is_released_only_after_the_copy() {
        let (router, opaque, _) = router(3);
        let unmaps = Arc::new(AtomicUsize::new(0));
        *opaque.unmaps.lock().unwrap() = Some(unmaps.clone());
        let routed = router.convert(frame(64, 32, &unmaps)).unwrap();
        assert_eq!(*opaque.unmaps_at_fill.lock().unwrap(), vec![0]);
        assert_eq!(unmaps.load(Ordering::SeqCst), 1);
        drop(routed);
    }

    #[test]
    fn surface_is_released_when_the_frame_is_refused() {
        let (router, opaque, pinned) = router(1);
        opaque.refuse_create.store(true, Ordering::SeqCst);
        pinned.refuse_create.store(true, Ordering::SeqCst);
        let unmaps = Arc::new(AtomicUsize::new(0));
        assert!(router.convert(frame(64, 32, &unmaps)).is_err());
        assert_eq!(unmaps.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn slots_are_reused_and_exhaustion_is_a_resource_limit() {
        let (router, opaque, _) = router(2);
        let unmaps = Arc::new(AtomicUsize::new(0));
        let a = router.convert(frame(64, 32, &unmaps)).unwrap();
        let b = router.convert(frame(64, 32, &unmaps)).unwrap();
        let full = router.convert(frame(64, 32, &unmaps)).err().unwrap();
        assert_eq!(full.kind, crate::ErrorKind::ResourceLimit);
        assert_eq!(unmaps.load(Ordering::SeqCst), 3);
        drop(a);
        let c = router.convert(frame(64, 32, &unmaps)).unwrap();
        assert_eq!(opaque.creates.load(Ordering::SeqCst), 2);
        drop((b, c));
    }

    #[test]
    fn each_size_has_its_own_pool() {
        let (router, opaque, _) = router(1);
        let unmaps = Arc::new(AtomicUsize::new(0));
        let a = router.convert(frame(64, 32, &unmaps)).unwrap();
        let b = router.convert(frame(128, 64, &unmaps)).unwrap();
        assert_eq!(opaque.creates.load(Ordering::SeqCst), 2);
        drop((a, b));
    }

    #[test]
    fn refused_create_falls_back_and_stops_retrying_that_size() {
        let (router, opaque, pinned) = router(2);
        opaque.refuse_create.store(true, Ordering::SeqCst);
        let unmaps = Arc::new(AtomicUsize::new(0));
        let a = router.convert(frame(64, 32, &unmaps)).unwrap();
        assert_eq!(a.route, BridgeRoute::PinnedCpu);
        opaque.refuse_create.store(false, Ordering::SeqCst);
        let b = router.convert(frame(64, 32, &unmaps)).unwrap();
        assert_eq!(b.route, BridgeRoute::PinnedCpu);
        let stats = router.stats();
        assert_eq!((stats.opaque_frames, stats.pinned_cpu_frames), (0, 2));
        assert_eq!(stats.refusals, 1);
        assert_eq!(stats.last_refusal.as_deref(), Some("opaque create"));
        assert_eq!(opaque.creates.load(Ordering::SeqCst), 0);
        assert_eq!(pinned.fills.load(Ordering::SeqCst), 2);
        let other = router.convert(frame(128, 64, &unmaps)).unwrap();
        assert_eq!(other.route, BridgeRoute::OpaqueFd);
    }

    #[test]
    fn refused_copy_falls_back_for_that_frame_only() {
        let (router, opaque, pinned) = router(2);
        let unmaps = Arc::new(AtomicUsize::new(0));
        opaque.refuse_fill.store(true, Ordering::SeqCst);
        let a = router.convert(frame(64, 32, &unmaps)).unwrap();
        assert_eq!(a.route, BridgeRoute::PinnedCpu);
        opaque.refuse_fill.store(false, Ordering::SeqCst);
        let b = router.convert(frame(64, 32, &unmaps)).unwrap();
        assert_eq!(b.route, BridgeRoute::OpaqueFd);
        let stats = router.stats();
        assert_eq!((stats.opaque_frames, stats.pinned_cpu_frames), (1, 1));
        assert_eq!(stats.refusals, 1);
        assert_eq!(stats.last_refusal.as_deref(), Some("opaque copy"));
        assert_eq!(pinned.fills.load(Ordering::SeqCst), 1);
        assert_eq!(unmaps.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn both_routes_refused_is_an_error_and_not_counted() {
        let (router, opaque, pinned) = router(2);
        opaque.refuse_fill.store(true, Ordering::SeqCst);
        pinned.refuse_fill.store(true, Ordering::SeqCst);
        let unmaps = Arc::new(AtomicUsize::new(0));
        let error = router.convert(frame(64, 32, &unmaps)).err().unwrap();
        assert_eq!(error.message, "pinned copy");
        let stats = router.stats();
        assert_eq!((stats.opaque_frames, stats.pinned_cpu_frames), (0, 0));
        assert_eq!(unmaps.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn every_decoder_pixel_format_is_bridged_or_refused_by_name() {
        use crate::nvidia::layout::pixel_for;
        use crate::ChromaFormat;
        for chroma in [ChromaFormat::Yuv420, ChromaFormat::Yuv444] {
            for deep in [false, true] {
                let format = pixel_for(chroma, deep).unwrap();
                let (router, _, _) = router(1);
                let unmaps = Arc::new(AtomicUsize::new(0));
                let routed = router.convert(frame_of(format, 64, 32, &unmaps));
                if chroma == ChromaFormat::Yuv420 {
                    let routed = routed.unwrap_or_else(|e| panic!("{format:?}: {e}"));
                    assert_eq!(routed.format, format);
                    assert_eq!(routed.route, BridgeRoute::OpaqueFd);
                } else {
                    let error = routed.err().unwrap();
                    assert_eq!(error.kind, crate::ErrorKind::Unsupported);
                    assert!(error.message.contains(&format!("{format:?}")), "{error}");
                }
            }
        }
    }

    #[test]
    fn each_depth_has_its_own_pool() {
        let (router, opaque, _) = router(1);
        let unmaps = Arc::new(AtomicUsize::new(0));
        let eight = router
            .convert(frame_of(PixelFormat::Nv12, 64, 32, &unmaps))
            .unwrap();
        let ten = router
            .convert(frame_of(PixelFormat::P010, 64, 32, &unmaps))
            .unwrap();
        assert_eq!(opaque.creates.load(Ordering::SeqCst), 2);
        drop((eight, ten));
    }

    #[test]
    fn frames_that_are_not_cuda_nv12_are_refused() {
        let (router, _, _) = router(2);
        let cpu = VideoFrame {
            width: 2,
            height: 2,
            pts_us: 0,
            duration_us: None,
            color: Default::default(),
            hdr: None,
            data: FrameData::Cpu {
                format: PixelFormat::Nv12,
                planes: Vec::new(),
            },
        };
        assert_eq!(
            router.convert(cpu).err().unwrap().kind,
            crate::ErrorKind::Unsupported
        );
    }
}
