use std::collections::VecDeque;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::parse::hevc::{Pps, Sps};
use crate::parse::hevc_dpb::Tracker;
use crate::parse::hevc_stream::{HevcStream, Unit};
use crate::sand::{self, Crop, SandLayout};
use crate::v4l2::hevc_controls::{has_explicit_weights, picture_controls, PictureControls};
use crate::v4l2::hevc_sys::HevcSps;
use crate::{
    Chunk, ColorSpace, DmaBufPlane, Error, Event, FlushId, FrameData, Instance, Layer, NativeFrame,
    NativeKind, OutputFormat, OutputPreference, PixelFormat, Result, SubmitError,
    VideoDecoderConfig, VideoFrame,
};

pub const STAGES_ENV: &str = "HWMEDIA_V4L2_STAGES";

#[derive(Clone, Debug)]
pub struct Plan {
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub buffers: usize,
    pub max_coded_bytes: usize,
    pub sps: HevcSps,
}

pub fn max_coded_picture_bytes(sps: &Sps) -> usize {
    let samples = sps.width as usize * sps.height as usize;
    let chroma = match sps.chroma_format_idc {
        0 => 0,
        1 => samples / 2,
        2 => samples,
        _ => samples * 2,
    };
    (samples * sps.bit_depth_luma as usize + chroma * sps.bit_depth_chroma as usize).div_ceil(8)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureFormat {
    pub pixel_format: u32,
    pub layout: SandLayout,
    pub width: u32,
    pub stride: u32,
    pub buffers: usize,
}

pub struct DmaExport {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

pub trait Kernel: Send {
    fn configure(&mut self, plan: &Plan) -> Result<CaptureFormat>;
    fn queue(&mut self, picture: &PictureControls, id: u64, capture: usize) -> Result<()>;
    fn complete(&mut self, id: u64) -> Result<()>;
    fn planes(&self, capture: usize) -> (&[u8], &[u8]);
    fn export(&self, capture: usize) -> Result<Vec<DmaExport>>;
    fn start_code(&self) -> bool;
    fn min_capture_buffers(&self) -> usize;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StageTimes {
    pub pictures: u32,
    pub parse_and_controls: Duration,
    pub queue: Duration,
    pub wait: Duration,
    pub export: Duration,
    pub detile: Duration,
}

impl StageTimes {
    pub fn line(&self) -> String {
        let n = f64::from(self.pictures.max(1));
        let ms = |d: Duration| d.as_secs_f64() * 1000.0 / n;
        format!(
            "stages per picture over {}: parse+controls {:.3} ms, queue {:.3} ms, wait for hardware {:.3} ms, export {:.3} ms, de-tile {:.3} ms",
            self.pictures,
            ms(self.parse_and_controls),
            ms(self.queue),
            ms(self.wait),
            ms(self.export),
            ms(self.detile)
        )
    }
}

struct Pool {
    free: Mutex<Vec<usize>>,
}

struct Lease {
    pool: Arc<Pool>,
    index: usize,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.pool.free.lock().expect("pool lock").push(self.index);
    }
}

impl Pool {
    fn new(count: usize) -> Arc<Self> {
        Arc::new(Self {
            free: Mutex::new((0..count).rev().collect()),
        })
    }

    fn take(self: &Arc<Self>) -> Option<Arc<Lease>> {
        let index = self.free.lock().expect("pool lock").pop()?;
        Some(Arc::new(Lease {
            pool: self.clone(),
            index,
        }))
    }

    fn available(&self) -> usize {
        self.free.lock().expect("pool lock").len()
    }
}

#[derive(Clone)]
struct Pic {
    id: u64,
    lease: Arc<Lease>,
    pts: i64,
    duration: Option<i64>,
    crop: Crop,
    color: ColorSpace,
}

struct DmaOwner {
    _lease: Arc<Lease>,
    _fds: Vec<OwnedFd>,
}

struct Active {
    key: (u32, u32, u8, u32),
    format: CaptureFormat,
    pinned_buffers: usize,
}

fn requests_in_flight_bound(sps: &Sps) -> usize {
    sps.max_num_reorder as usize + 1
}

fn requests_to_cover_latency(
    decode_time: Option<Duration>,
    frame_duration: Option<Duration>,
    granted_slots: usize,
) -> usize {
    let slots = granted_slots.max(1);
    match (decode_time, frame_duration) {
        (Some(decode), Some(frame)) if !frame.is_zero() => {
            let needed = decode.as_nanos().div_ceil(frame.as_nanos());
            usize::try_from(needed).unwrap_or(slots).clamp(1, slots)
        }
        _ => slots,
    }
}

pub struct StatelessDecoder<K: Kernel> {
    kernel: K,
    cfg: VideoDecoderConfig,
    stream: HevcStream,
    tracker: Tracker<Pic>,
    pool: Option<Arc<Pool>>,
    active: Option<Active>,
    events: VecDeque<Event<VideoFrame>>,
    queued_outputs: usize,
    next_flush: u64,
    need_key: bool,
    need_more: bool,
    failed: Option<Error>,
    closed: bool,
    crop: Crop,
    color: ColorSpace,
    times: StageTimes,
    frame_duration: Option<Duration>,
    last_pts: Option<i64>,
}

impl<K: Kernel> StatelessDecoder<K> {
    pub fn new(kernel: K, cfg: VideoDecoderConfig) -> Result<Self> {
        if let OutputPreference::Cpu(format) = cfg.output {
            if !matches!(format, PixelFormat::Nv12 | PixelFormat::P010) {
                return Err(Error::unsupported(
                    Layer::Backend,
                    "the stateless V4L2 decoder gives CPU frames as NV12 or P010 only",
                ));
            }
        }
        let mut me = Self {
            kernel,
            cfg,
            stream: HevcStream::default(),
            tracker: Tracker::new(),
            pool: None,
            active: None,
            events: VecDeque::new(),
            queued_outputs: 0,
            next_flush: 1,
            need_key: true,
            need_more: false,
            failed: None,
            closed: false,
            crop: Crop {
                left: 0,
                top: 0,
                width: 0,
                height: 0,
            },
            color: ColorSpace::default(),
            times: StageTimes::default(),
            frame_duration: None,
            last_pts: None,
        };
        me.stream.ingest_side_data(&me.cfg.side_data);
        Ok(me)
    }

    fn note_frame_duration(&mut self, chunk: &Chunk) {
        let from_chunk = chunk
            .duration_us
            .or_else(|| self.last_pts.map(|last| chunk.pts_us - last));
        self.last_pts = Some(chunk.pts_us);
        if let Some(us) = from_chunk.and_then(|us| u64::try_from(us).ok()) {
            if us > 0 {
                self.frame_duration = Some(Duration::from_micros(us));
            }
        }
    }

    fn measured_decode_time(&self) -> Option<Duration> {
        (self.times.pictures > 0)
            .then(|| (self.times.queue + self.times.wait) / self.times.pictures)
    }

    fn output_queue_depth(&self) -> usize {
        let granted_slots = self
            .active
            .as_ref()
            .map_or(0, |a| a.format.buffers.saturating_sub(a.pinned_buffers));
        requests_to_cover_latency(
            self.measured_decode_time(),
            self.frame_duration,
            granted_slots,
        )
    }

    fn decode_access_unit(&mut self, chunk: &Chunk) -> Result<()> {
        self.note_frame_duration(chunk);
        self.stream.ingest_side_data(&chunk.side_data);
        for unit in self.stream.units(&chunk.data, self.cfg.packaging) {
            match unit? {
                Unit::EndOfSequence => self.tracker.end_of_sequence(),
                Unit::Picture(p) => self.decode_picture(&p.slices, &p.sps, &p.pps, chunk)?,
            }
        }
        Ok(())
    }

    fn ensure_active(&mut self, sps: &Sps) -> Result<()> {
        let key = (
            sps.width,
            sps.height,
            sps.bit_depth_luma as u8,
            sps.max_dec_pic_buffering,
        );
        if self.active.as_ref().map(|a| a.key) == Some(key) {
            return Ok(());
        }
        let depth = sps.bit_depth_luma as u8;
        if sps.chroma_format_idc != 1 || sps.bit_depth_luma != sps.bit_depth_chroma {
            return Err(Error::unsupported(
                Layer::Capability,
                "only 4:2:0 HEVC with equal luma and chroma bit depth is decoded",
            ));
        }
        if self.cfg.bit_depth != 0 && self.cfg.bit_depth != depth {
            return Err(Error::unsupported(
                Layer::Capability,
                format!(
                    "the stream is {depth} bit but the decoder was opened for {} bit",
                    self.cfg.bit_depth
                ),
            ));
        }
        self.check_output_matches_depth(depth)?;
        self.bump_all();
        self.drain_in_flight()?;
        self.tracker.frames.clear();
        self.pool = None;
        let pinned_buffers =
            sps.max_dec_pic_buffering as usize + 1 + self.kernel.min_capture_buffers();
        let buffers = pinned_buffers + requests_in_flight_bound(sps);
        let plan = Plan {
            width: sps.width,
            height: sps.height,
            bit_depth: depth,
            buffers,
            max_coded_bytes: max_coded_picture_bytes(sps),
            sps: crate::v4l2::hevc_controls::sps_control(sps),
        };
        let format = self.kernel.configure(&plan)?;
        self.pool = Some(Pool::new(format.buffers));
        self.active = Some(Active {
            key,
            format,
            pinned_buffers,
        });
        let (w, h) = sps.display_size();
        let (left, top) = sps.display_origin();
        self.crop = Crop {
            left: left as usize,
            top: top as usize,
            width: w as usize,
            height: h as usize,
        };
        self.color = sps.color_over(self.cfg.color);
        self.events
            .push_back(Event::FormatChanged(OutputFormat::Video {
                width: w,
                height: h,
                color: self.color,
            }));
        Ok(())
    }

    fn check_output_matches_depth(&self, depth: u8) -> Result<()> {
        if let OutputPreference::Cpu(format) = self.cfg.output {
            let want = if depth > 8 {
                PixelFormat::P010
            } else {
                PixelFormat::Nv12
            };
            if format != want {
                return Err(Error::unsupported(
                    Layer::Backend,
                    format!("a {depth} bit stream is delivered as {want:?}, not {format:?}"),
                ));
            }
        }
        Ok(())
    }

    fn decode_picture(
        &mut self,
        slices: &[(crate::parse::hevc::SliceHeader, Vec<u8>)],
        sps: &Sps,
        pps: &Pps,
        chunk: &Chunk,
    ) -> Result<()> {
        let first = &slices[0].0;
        if slices.iter().any(|(sh, _)| has_explicit_weights(sh)) {
            return Err(Error::unsupported(
                Layer::Backend,
                "explicit weighted prediction is not decoded bit exactly by the stateless V4L2 decoders measured so far, so the stream is refused rather than shown corrupt",
            ));
        }
        let started_at = Instant::now();
        let Some(no_rasl_output) = self.tracker.admit(first)? else {
            return Ok(());
        };
        self.ensure_active(sps)?;
        let started = self.tracker.start(sps, first, no_rasl_output);
        let pool = self.pool.clone().expect("active pool");
        let lease = pool
            .take()
            .ok_or_else(|| Error::resource_limit("no free capture buffer"))?;
        let controls = picture_controls(
            slices,
            sps,
            pps,
            started.poc,
            &self.tracker.frames,
            &started.sets,
            self.kernel.start_code(),
        );
        let id = self.tracker.upcoming_id();
        let queued_at = Instant::now();
        self.times.parse_and_controls += queued_at - started_at;
        self.kernel.queue(&controls, id, lease.index)?;
        self.times.queue += queued_at.elapsed();
        self.times.pictures += 1;
        for pic in started.outputs {
            self.emit(&pic);
        }
        let pic = Pic {
            id,
            lease,
            pts: chunk.pts_us,
            duration: chunk.duration_us,
            crop: self.crop,
            color: self.color,
        };
        for out in self.tracker.finish(pic, started.poc, first.pic_output) {
            self.emit(&out);
        }
        if self.tracker.waiting() == 0 {
            self.need_more = true;
        }
        Ok(())
    }

    fn emit(&mut self, pic: &Pic) {
        let waited = Instant::now();
        if let Err(e) = self.kernel.complete(pic.id) {
            self.fail(e);
            return;
        }
        self.times.wait += waited.elapsed();
        match self.make_frame(pic) {
            Ok(frame) => {
                self.events.push_back(Event::Output(frame));
                self.queued_outputs += 1;
            }
            Err(e) => self.fail(e),
        }
    }

    fn make_frame(&mut self, pic: &Pic) -> Result<VideoFrame> {
        let format = self.active.as_ref().expect("active format").format;
        let index = pic.lease.index;
        let began = Instant::now();
        let data = match self.cfg.output {
            OutputPreference::Native => {
                if pic.crop.left != 0 || pic.crop.top != 0 {
                    return Err(Error::unsupported(
                        Layer::Backend,
                        format!(
                            "the picture is cropped at {},{} and a DMABuf frame carries no crop origin, ask for CPU frames",
                            pic.crop.left, pic.crop.top
                        ),
                    ));
                }
                let exports = self.kernel.export(index)?;
                let dma_planes = exports
                    .iter()
                    .map(|e| DmaBufPlane {
                        fd: std::os::fd::AsRawFd::as_raw_fd(&e.fd),
                        offset: e.offset,
                        stride: e.stride,
                    })
                    .collect();
                FrameData::Native(NativeFrame {
                    kind: NativeKind::DmaBuf,
                    handle: index,
                    drm_fourcc: sand::drm_fourcc(format.layout.bit_depth),
                    drm_modifier: sand::drm_modifier(format.layout.col_height),
                    dma_planes,
                    device: None,
                    owner: Some(Arc::new(DmaOwner {
                        _lease: pic.lease.clone(),
                        _fds: exports.into_iter().map(|e| e.fd).collect(),
                    })),
                })
            }
            _ => {
                let (luma, chroma) = self.kernel.planes(index);
                let frame = format.layout.detile(luma, chroma, pic.crop);
                self.times.detile += began.elapsed();
                return Ok(VideoFrame {
                    width: pic.crop.width as u32,
                    height: pic.crop.height as u32,
                    pts_us: pic.pts,
                    duration_us: pic.duration,
                    color: pic.color,
                    hdr: None,
                    data: frame,
                });
            }
        };
        self.times.export += began.elapsed();
        Ok(VideoFrame {
            width: pic.crop.width as u32,
            height: pic.crop.height as u32,
            pts_us: pic.pts,
            duration_us: pic.duration,
            color: pic.color,
            hdr: None,
            data,
        })
    }

    fn bump_all(&mut self) {
        for pic in self.tracker.flush() {
            self.emit(&pic);
        }
    }

    fn drain_in_flight(&mut self) -> Result<()> {
        let waited = Instant::now();
        let result = self.kernel.complete(u64::MAX);
        self.times.wait += waited.elapsed();
        result
    }

    fn fail(&mut self, error: Error) {
        self.failed = Some(error.clone());
        self.events.push_back(Event::Error(error));
    }
}

impl<K: Kernel> Instance for StatelessDecoder<K> {
    type Input = Chunk;
    type Output = VideoFrame;

    fn submit(&mut self, input: Chunk) -> std::result::Result<(), SubmitError<Chunk>> {
        if self.closed {
            return Err(SubmitError::Failed(
                Error::invalid_state("the decoder is closed"),
                input,
            ));
        }
        if let Some(e) = &self.failed {
            return Err(SubmitError::Failed(e.clone(), input));
        }
        if self.pool.is_some() && self.queued_outputs >= self.output_queue_depth() {
            return Err(SubmitError::Full(input));
        }
        if let Some(pool) = &self.pool {
            if pool.available() == 0 {
                return Err(SubmitError::Full(input));
            }
        }
        if self.need_key {
            if !input.key {
                return Err(SubmitError::Failed(
                    Error::invalid_state("the first chunk after open or reset must be a key chunk"),
                    input,
                ));
            }
            self.need_key = false;
        }
        self.need_more = false;
        if let Err(e) = self.decode_access_unit(&input) {
            self.fail(e);
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<VideoFrame>> {
        if self.closed {
            return None;
        }
        if let Some(event) = self.events.pop_front() {
            if matches!(event, Event::Output(_)) {
                self.queued_outputs = self.queued_outputs.saturating_sub(1);
            }
            return Some(event);
        }
        if self.need_more && self.failed.is_none() {
            self.need_more = false;
            return Some(Event::NeedMoreInput);
        }
        None
    }

    fn flush(&mut self) -> Result<FlushId> {
        if self.closed {
            return Err(Error::invalid_state("the decoder is closed"));
        }
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        self.bump_all();
        self.drain_in_flight()?;
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        self.events.push_back(Event::Flushed(id));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the decoder is closed"));
        }
        self.tracker.reset();
        let _ = self.drain_in_flight();
        self.events.clear();
        self.queued_outputs = 0;
        self.failed = None;
        self.need_key = true;
        self.need_more = false;
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        if std::env::var_os(STAGES_ENV).is_some() {
            eprintln!("{}", self.times.line());
        }
        let _ = self.drain_in_flight();
        self.closed = true;
        self.events.clear();
        self.tracker.frames.clear();
        self.pool = None;
    }
}

impl<K: Kernel> Drop for StatelessDecoder<K> {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Codec, Packaging};
    use std::sync::Mutex as StdMutex;

    const STREAM: &[u8] = include_bytes!("../../tests/fixtures/hevc_b.h265");

    #[derive(Default)]
    struct Log {
        decoded: Vec<(u64, usize)>,
        plans: Vec<Plan>,
    }

    struct Fake {
        log: Arc<StdMutex<Log>>,
        stored: Vec<Option<u64>>,
        luma: Vec<Vec<u8>>,
        chroma: Vec<Vec<u8>>,
        layout: SandLayout,
        pending: Vec<(u64, usize)>,
        latency: Duration,
    }

    impl Fake {
        fn new(log: Arc<StdMutex<Log>>) -> Self {
            Self {
                log,
                stored: Vec::new(),
                luma: Vec::new(),
                chroma: Vec::new(),
                layout: SandLayout {
                    bit_depth: 8,
                    col_height: 0,
                },
                pending: Vec::new(),
                latency: Duration::ZERO,
            }
        }
    }

    impl Kernel for Fake {
        fn configure(&mut self, plan: &Plan) -> Result<CaptureFormat> {
            self.log.lock().unwrap().plans.push(plan.clone());
            self.layout = SandLayout {
                bit_depth: plan.bit_depth,
                col_height: (plan.height as usize).div_ceil(16) * 16,
            };
            self.stored = vec![None; plan.buffers];
            let width = plan.width as usize;
            self.luma = vec![vec![0; self.layout.plane_bytes(width, false)]; plan.buffers];
            self.chroma = vec![vec![0; self.layout.plane_bytes(width, true)]; plan.buffers];
            Ok(CaptureFormat {
                pixel_format: 0,
                layout: self.layout,
                width: plan.width,
                stride: 0,
                buffers: plan.buffers,
            })
        }

        fn queue(&mut self, picture: &PictureControls, id: u64, capture: usize) -> Result<()> {
            let d = &picture.decode;
            for e in &d.dpb[..usize::from(d.num_active_dpb_entries)] {
                let r = e.timestamp / 1000;
                assert!(
                    self.stored.contains(&Some(r)),
                    "reference {r} was overwritten before use"
                );
            }
            self.log.lock().unwrap().decoded.push((id, capture));
            assert!(
                !self.pending.iter().any(|(_, c)| *c == capture),
                "capture buffer {capture} reused while a decode into it is in flight"
            );
            self.stored[capture] = Some(id);
            self.pending.push((id, capture));
            Ok(())
        }

        fn planes(&self, capture: usize) -> (&[u8], &[u8]) {
            assert!(
                !self.pending.iter().any(|(_, c)| *c == capture),
                "capture buffer {capture} read before its decode completed"
            );
            (&self.luma[capture], &self.chroma[capture])
        }

        fn export(&self, _capture: usize) -> Result<Vec<DmaExport>> {
            Err(Error::unsupported(Layer::Backend, "fake"))
        }

        fn complete(&mut self, id: u64) -> Result<()> {
            if !self.pending.is_empty() {
                std::thread::sleep(self.latency);
            }
            let (done, rest): (Vec<_>, Vec<_>) =
                self.pending.drain(..).partition(|(p, _)| *p <= id);
            self.pending = rest;
            for (p, capture) in done {
                self.luma[capture].fill(p as u8);
                self.chroma[capture].fill(p as u8);
            }
            Ok(())
        }

        fn min_capture_buffers(&self) -> usize {
            1
        }

        fn start_code(&self) -> bool {
            false
        }
    }

    fn units() -> Vec<Chunk> {
        let mut starts = Vec::new();
        let mut i = 0;
        while i + 3 <= STREAM.len() {
            if STREAM[i..i + 3] == [0, 0, 1] {
                starts.push(i);
                i += 3;
            } else {
                i += 1;
            }
        }
        let mut out: Vec<(Vec<u8>, bool)> = Vec::new();
        let mut cur: Vec<u8> = Vec::new();
        let (mut key, mut has) = (false, false);
        for (n, &s) in starts.iter().enumerate() {
            let end = starts.get(n + 1).copied().unwrap_or(STREAM.len());
            let nal = &STREAM[s + 3..end];
            let kind = (nal[0] >> 1) & 0x3f;
            let slice = kind <= 21;
            if has && ((slice && nal[2] & 0x80 != 0) || (32..=40).contains(&kind)) {
                out.push((std::mem::take(&mut cur), key));
                has = false;
                key = false;
            }
            if slice {
                has = true;
                key |= (16..=21).contains(&kind);
            }
            cur.extend_from_slice(&[0, 0, 0, 1]);
            cur.extend_from_slice(nal);
        }
        out.push((cur, key));
        out.into_iter()
            .enumerate()
            .map(|(n, (d, k))| Chunk::new(d, n as i64 * 40_000, k))
            .collect()
    }

    fn config(output: OutputPreference) -> VideoDecoderConfig {
        VideoDecoderConfig {
            codec: Codec::Hevc,
            width: 320,
            height: 240,
            packaging: Packaging::AnnexB,
            output,
            ..Default::default()
        }
    }

    fn drain(dec: &mut StatelessDecoder<Fake>, frames: &mut Vec<VideoFrame>) -> Vec<Error> {
        let mut errors = Vec::new();
        while let Some(e) = dec.poll() {
            match e {
                Event::Output(f) => frames.push(f),
                Event::Error(e) => errors.push(e),
                _ => {}
            }
        }
        errors
    }

    fn run(output: OutputPreference) -> (Vec<VideoFrame>, Arc<StdMutex<Log>>) {
        let log = Arc::new(StdMutex::new(Log::default()));
        let mut dec = StatelessDecoder::new(Fake::new(log.clone()), config(output)).unwrap();
        let mut frames = Vec::new();
        for chunk in units() {
            let mut c = chunk;
            loop {
                match dec.submit(c) {
                    Ok(()) => break,
                    Err(SubmitError::Full(back)) => {
                        c = back;
                        drain(&mut dec, &mut frames);
                    }
                    Err(SubmitError::Failed(e, _)) => panic!("{e}"),
                }
            }
            assert!(drain(&mut dec, &mut frames).is_empty());
        }
        dec.flush().unwrap();
        assert!(drain(&mut dec, &mut frames).is_empty());
        (frames, log)
    }

    #[test]
    fn the_fixture_decodes_through_the_fake_request_device_in_display_order() {
        let (frames, log) = run(OutputPreference::Cpu(PixelFormat::Nv12));
        assert_eq!(frames.len(), 24);
        let log = log.lock().unwrap();
        assert_eq!(log.decoded.len(), 24);
        assert_eq!(log.plans.len(), 1);
        assert_eq!(log.plans[0].bit_depth, 8);
        assert_eq!((log.plans[0].width, log.plans[0].height), (320, 240));
        for f in &frames {
            let FrameData::Cpu { format, planes } = &f.data else {
                panic!("cpu frame");
            };
            assert_eq!(*format, PixelFormat::Nv12);
            assert_eq!(planes[0].data.len(), 320 * 240 * 3 / 2);
        }
    }

    #[test]
    fn every_frame_carries_the_content_of_its_own_capture_buffer() {
        let (frames, log) = run(OutputPreference::Cpu(PixelFormat::Nv12));
        let log = log.lock().unwrap();
        let mut shown: Vec<u8> = frames
            .iter()
            .map(|f| match &f.data {
                FrameData::Cpu { planes, .. } => planes[0].data[0],
                _ => unreachable!(),
            })
            .collect();
        shown.sort_unstable();
        let mut want: Vec<u8> = log.decoded.iter().map(|(id, _)| *id as u8).collect();
        want.sort_unstable();
        assert_eq!(shown, want);
    }

    #[test]
    fn a_native_request_with_a_kernel_that_cannot_export_is_an_error_event() {
        let log = Arc::new(StdMutex::new(Log::default()));
        let mut dec =
            StatelessDecoder::new(Fake::new(log), config(OutputPreference::Native)).unwrap();
        let mut frames = Vec::new();
        let mut errored = false;
        for c in units().into_iter().take(4) {
            let _ = dec.submit(c);
            errored |= !drain(&mut dec, &mut frames).is_empty();
        }
        assert!(errored);
    }

    #[test]
    fn the_coded_buffer_size_comes_from_the_stream_size_and_depth() {
        let mut sps = crate::parse::hevc::parse_sps(&sps_nal()).unwrap();
        assert_eq!(max_coded_picture_bytes(&sps), 320 * 240 * 3 / 2);
        sps.width = 3840;
        sps.height = 1604;
        sps.bit_depth_luma = 10;
        sps.bit_depth_chroma = 10;
        assert_eq!(max_coded_picture_bytes(&sps), 3840 * 1604 * 3 / 2 * 10 / 8);
    }

    #[test]
    fn the_capture_pool_covers_the_stream_dpb_the_output_queue_and_the_driver_minimum() {
        let (_, log) = run(OutputPreference::Cpu(PixelFormat::Nv12));
        let log = log.lock().unwrap();
        let sps = crate::parse::hevc::parse_sps(&sps_nal()).unwrap();
        assert_eq!(
            log.plans[0].buffers,
            sps.max_dec_pic_buffering as usize + 1 + 1 + requests_in_flight_bound(&sps)
        );
        assert!(requests_in_flight_bound(&sps) >= 2);
        assert_eq!(log.plans[0].max_coded_bytes, 320 * 240 * 3 / 2);
    }

    fn sps_nal() -> Vec<u8> {
        crate::parse::bits::split_annex_b(STREAM)
            .into_iter()
            .find(|n| crate::parse::hevc::nal_type(n) == crate::parse::hevc::NAL_SPS)
            .unwrap()
            .to_vec()
    }

    #[test]
    fn the_requests_in_flight_cover_decode_latency_over_frame_duration_rounded_up() {
        let ms = Duration::from_millis;
        assert_eq!(requests_to_cover_latency(Some(ms(5)), Some(ms(40)), 8), 1);
        assert_eq!(requests_to_cover_latency(Some(ms(40)), Some(ms(40)), 8), 1);
        assert_eq!(requests_to_cover_latency(Some(ms(41)), Some(ms(40)), 8), 2);
        assert_eq!(requests_to_cover_latency(Some(ms(130)), Some(ms(40)), 8), 4);
    }

    #[test]
    fn the_queue_depth_never_exceeds_the_granted_slots_and_falls_back_to_them_unmeasured() {
        let ms = Duration::from_millis;
        assert_eq!(requests_to_cover_latency(Some(ms(900)), Some(ms(40)), 3), 3);
        assert_eq!(requests_to_cover_latency(None, Some(ms(40)), 5), 5);
        assert_eq!(requests_to_cover_latency(Some(ms(10)), None, 5), 5);
        assert_eq!(requests_to_cover_latency(Some(ms(10)), Some(ms(0)), 5), 5);
        assert_eq!(requests_to_cover_latency(Some(ms(900)), Some(ms(40)), 0), 1);
    }

    fn depth_after_decoding(decode_latency: Duration) -> (usize, usize) {
        let log = Arc::new(StdMutex::new(Log::default()));
        let mut fake = Fake::new(log);
        fake.latency = decode_latency;
        let mut dec =
            StatelessDecoder::new(fake, config(OutputPreference::Cpu(PixelFormat::Nv12))).unwrap();
        let mut frames = Vec::new();
        for chunk in units().into_iter().take(8) {
            let mut c = chunk;
            loop {
                match dec.submit(c) {
                    Ok(()) => break,
                    Err(SubmitError::Full(back)) => {
                        c = back;
                        drain(&mut dec, &mut frames);
                    }
                    Err(SubmitError::Failed(e, _)) => panic!("{e}"),
                }
            }
            drain(&mut dec, &mut frames);
        }
        let active = dec.active.as_ref().unwrap();
        let granted = active.format.buffers - active.pinned_buffers;
        (dec.output_queue_depth(), granted)
    }

    #[test]
    fn a_slow_fake_decoder_needs_a_deeper_queue_than_a_fast_one() {
        let (fast, fast_granted) = depth_after_decoding(Duration::ZERO);
        let (slow, slow_granted) = depth_after_decoding(Duration::from_millis(130));
        assert_eq!(fast, 1);
        assert!(slow > fast, "slow {slow} fast {fast}");
        assert!(slow <= slow_granted && fast <= fast_granted);
    }

    #[test]
    fn a_ten_bit_cpu_request_for_an_eight_bit_stream_is_refused_with_a_reason() {
        let log = Arc::new(StdMutex::new(Log::default()));
        let mut dec = StatelessDecoder::new(
            Fake::new(log),
            config(OutputPreference::Cpu(PixelFormat::P010)),
        )
        .unwrap();
        let _ = dec.submit(units().remove(0));
        let mut frames = Vec::new();
        let errors = drain(&mut dec, &mut frames);
        assert!(
            errors.iter().any(|e| e.message.contains("P010")),
            "{errors:?}"
        );
    }

    #[test]
    fn a_stream_with_explicit_weighted_prediction_is_refused_not_decoded_wrong() {
        let weighted = include_bytes!("../../tests/fixtures/hevc_weighted.h265");
        let log = Arc::new(StdMutex::new(Log::default()));
        let mut dec = StatelessDecoder::new(
            Fake::new(log.clone()),
            config(OutputPreference::Cpu(PixelFormat::Nv12)),
        )
        .unwrap();
        let mut chunk = Chunk::new(weighted.to_vec(), 0, true);
        chunk.key = true;
        let _ = dec.submit(chunk);
        let mut frames = Vec::new();
        let errors = drain(&mut dec, &mut frames);
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("weighted prediction")),
            "{errors:?}"
        );
        assert!(log.lock().unwrap().decoded.len() < 24);
    }
}
