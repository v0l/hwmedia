use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::{
    Chunk, Codec, ColorSpace, Error, ErrorKind, Event, FlushId, Instance, Layer, OutputFormat,
    OutputPreference, Packaging, PixelFormat, Result, SideData, SubmitError, VideoDecoderConfig,
    VideoFrame,
};
use objc2_core_foundation::{CFBoolean, CFData, CFRetained, CFString, CFType};
use objc2_core_media::{
    kCMBlockBufferAssureMemoryNowFlag,
    kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms, CMBlockBuffer,
    CMFormatDescription, CMSampleBuffer, CMSampleTimingInfo, CMTime,
    CMVideoFormatDescriptionCreate, CMVideoFormatDescriptionCreateFromH264ParameterSets,
    CMVideoFormatDescriptionCreateFromHEVCParameterSets,
};
use objc2_core_video::{
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
    kCVPixelBufferPixelFormatTypeKey, CVImageBuffer, CVPixelBuffer,
};
use objc2_video_toolbox::{
    kVTDecompressionPropertyKey_RealTime,
    kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder,
    kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder, VTDecodeFrameFlags,
    VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord, VTDecompressionSession,
    VTSessionSetProperty,
};

use crate::apple::cf::{
    check, dict, invalid_time, num, out_const_ptr, out_ptr, time_us, us_of, SendRetained, Status,
};
use crate::apple::frames::{self, PixelBuffer};
use crate::apple::nal::{self, Family};
use crate::apple::probe::video_codec_type;
use crate::apple::reorder::Reorder;
use crate::apple::worker::Worker;
use crate::parse::{stream_format, vp9};

pub(crate) const QUEUE_DEPTH: usize = 16;
const LENGTH_SIZE: usize = 4;

struct Shared {
    queue: Mutex<VecDeque<Event<VideoFrame>>>,
    generation: AtomicU64,
    in_flight: AtomicUsize,
    failed: Mutex<Option<Error>>,
    closed: AtomicBool,
    cpu: Option<PixelFormat>,
    last_format: Mutex<Option<(u32, u32, ColorSpace)>>,
    reorder: Mutex<Reorder<VideoFrame>>,
}

impl Shared {
    fn hold(&self, frame: VideoFrame) {
        let released = self.reorder.lock().unwrap().arrived(frame.pts_us, frame);
        for frame in released {
            self.push(Event::Output(frame));
        }
    }

    fn release_all(&self) {
        let released = self.reorder.lock().unwrap().drain();
        for frame in released {
            self.push(Event::Output(frame));
        }
    }

    fn holding(&self) -> bool {
        self.reorder.lock().unwrap().is_holding()
    }

    fn push(&self, event: Event<VideoFrame>) {
        self.queue.lock().unwrap().push_back(event);
    }

    fn fail(&self, error: Error) {
        *self.failed.lock().unwrap() = Some(error.clone());
        self.push(Event::Error(error));
    }

    fn current(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn finish_one(&self, frame_generation: u64) {
        let left = self.in_flight.fetch_sub(1, Ordering::SeqCst) - 1;
        if left == 0 && frame_generation == self.current() && !self.holding() {
            self.push(Event::NeedMoreInput);
        }
    }

    fn deliver(
        &self,
        frame_generation: u64,
        status: Status,
        flags: VTDecodeInfoFlags,
        image: *mut CVImageBuffer,
        pts: CMTime,
        duration: CMTime,
    ) {
        if frame_generation == self.current() {
            let pts_us = us_of(pts).unwrap_or(0);
            let image = NonNull::new(image as *mut CVPixelBuffer);
            let usable = status == 0 && !flags.contains(VTDecodeInfoFlags::FrameDropped);
            if status != 0 {
                self.fail(crate::apple::cf::os_error("decode", status));
            }
            match image.filter(|_| usable) {
                None => self.reorder.lock().unwrap().skipped(pts_us),
                Some(raw) => {
                    let buffer = PixelBuffer(unsafe { CFRetained::retain(raw) });
                    match frames::video_frame(buffer, pts_us, us_of(duration), self.cpu) {
                        Ok(frame) => {
                            let shape = (frame.width, frame.height, frame.color);
                            let mut last = self.last_format.lock().unwrap();
                            if *last != Some(shape) {
                                *last = Some(shape);
                                self.push(Event::FormatChanged(OutputFormat::Video {
                                    width: shape.0,
                                    height: shape.1,
                                    color: shape.2,
                                }));
                            }
                            drop(last);
                            self.hold(frame);
                        }
                        Err(e) => {
                            self.reorder.lock().unwrap().skipped(pts_us);
                            self.fail(e);
                        }
                    }
                }
            }
        }
        self.finish_one(frame_generation);
    }
}

unsafe extern "C-unwind" fn on_frame(
    refcon: *mut c_void,
    source: *mut c_void,
    status: Status,
    flags: VTDecodeInfoFlags,
    image: *mut CVImageBuffer,
    pts: CMTime,
    duration: CMTime,
) {
    let shared = unsafe { &*(refcon as *const Shared) };
    shared.deliver(source as usize as u64, status, flags, image, pts, duration);
}

struct SessionState {
    session: SendRetained<VTDecompressionSession>,
    description: SendRetained<CMFormatDescription>,
    parameter_sets: Vec<Vec<u8>>,
}

struct Prepared {
    sample: Vec<u8>,
    parameter_sets: Vec<Vec<u8>>,
    pts_us: i64,
    dts_us: i64,
    duration_us: Option<i64>,
}

struct Core {
    shared: Arc<Shared>,
    state: Mutex<Option<SessionState>>,
    codec: Codec,
    bit_depth: u8,
    low_latency: bool,
    width: u32,
    height: u32,
    extra: Option<Vec<u8>>,
}

fn reorder_depth(codec: &Codec, sets: &[Vec<u8>]) -> Option<usize> {
    let sps = |kind: u8, family: Family| sets.iter().find(|s| family.nal_type(s) == kind);
    let depth = match codec {
        Codec::H264 => sps(7, Family::H264).and_then(|s| crate::apple::sps::h264_reorder_depth(s)),
        Codec::Hevc => sps(33, Family::Hevc).and_then(|s| crate::apple::sps::hevc_reorder_depth(s)),
        _ => Some(0),
    };
    depth.map(|d| d as usize)
}

fn split_parameter_set(raw: &[u8]) -> Vec<Vec<u8>> {
    if raw.starts_with(&[0, 0, 1]) || raw.starts_with(&[0, 0, 0, 1]) {
        nal::split_annex_b(raw)
            .into_iter()
            .map(<[u8]>::to_vec)
            .collect()
    } else {
        vec![raw.to_vec()]
    }
}

fn family_of(codec: &Codec) -> Option<Family> {
    match codec {
        Codec::H264 => Some(Family::H264),
        Codec::Hevc => Some(Family::Hevc),
        _ => None,
    }
}

fn describe_nal_video(family: Family, sets: &[Vec<u8>]) -> Result<CFRetained<CMFormatDescription>> {
    if matches!(family, Family::ProRes) {
        return Err(Error::unsupported(
            crate::Layer::Backend,
            "ProRes has no parameter sets",
        ));
    }
    let mut pointers: Vec<NonNull<u8>> = sets
        .iter()
        .filter_map(|s| NonNull::new(s.as_ptr() as *mut u8))
        .collect();
    let mut sizes: Vec<usize> = sets.iter().map(Vec::len).collect();
    if pointers.is_empty() || pointers.len() != sets.len() {
        return Err(Error::invalid_config("no parameter sets"));
    }
    let mut raw: *const CMFormatDescription = ptr::null();
    let status = unsafe {
        match family {
            Family::H264 => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                None,
                pointers.len(),
                NonNull::new(pointers.as_mut_ptr()).unwrap(),
                NonNull::new(sizes.as_mut_ptr()).unwrap(),
                LENGTH_SIZE as i32,
                out_const_ptr(&mut raw),
            ),
            Family::ProRes => unreachable!(),
            Family::Hevc => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                None,
                pointers.len(),
                NonNull::new(pointers.as_mut_ptr()).unwrap(),
                NonNull::new(sizes.as_mut_ptr()).unwrap(),
                LENGTH_SIZE as i32,
                None,
                out_const_ptr(&mut raw),
            ),
        }
    };
    check("CMVideoFormatDescriptionCreateFrom...ParameterSets", status)?;
    let raw = NonNull::new(raw as *mut CMFormatDescription)
        .ok_or_else(|| Error::invalid_state("format description was null"))?;
    Ok(unsafe { CFRetained::from_raw(raw) })
}

pub(crate) fn describe_plain_video(
    codec: &Codec,
    width: u32,
    height: u32,
    extra: Option<&[u8]>,
) -> Result<CFRetained<CMFormatDescription>> {
    let codec_type = video_codec_type(codec)
        .ok_or_else(|| Error::unsupported(crate::Layer::Backend, "codec has no VT type"))?;
    let extensions = extra.map(|bytes| {
        let data = CFData::from_bytes(bytes);
        let atom_key = CFString::from_static_str(match codec {
            Codec::Av1 => "av1C",
            Codec::Vp9 => "vpcC",
            _ => "esds",
        });
        let atoms = dict(&[(&atom_key, data.as_ref())]);
        dict(&[(
            unsafe { kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms },
            atoms.as_ref(),
        )])
    });
    let mut raw: *const CMFormatDescription = ptr::null();
    let status = unsafe {
        CMVideoFormatDescriptionCreate(
            None,
            codec_type,
            width as i32,
            height as i32,
            extensions.as_ref().map(|e| e.as_opaque()),
            out_const_ptr(&mut raw),
        )
    };
    check("CMVideoFormatDescriptionCreate", status)?;
    let raw = NonNull::new(raw as *mut CMFormatDescription)
        .ok_or_else(|| Error::invalid_state("format description was null"))?;
    Ok(unsafe { CFRetained::from_raw(raw) })
}

fn describe_vp9(record: &vp9::CodecRecord) -> Result<CFRetained<CMFormatDescription>> {
    describe_plain_video(
        &Codec::Vp9,
        record.width,
        record.height,
        Some(&record.vpcc()),
    )
}

fn vp9_sets(record: &vp9::CodecRecord) -> Vec<Vec<u8>> {
    let size = [record.width.to_be_bytes(), record.height.to_be_bytes()].concat();
    vec![record.vpcc().to_vec(), size]
}

fn describe_vp9_sets(sets: &[Vec<u8>]) -> Result<CFRetained<CMFormatDescription>> {
    let [record, size] = sets else {
        return Err(Error::invalid_config("no VP9 codec record"));
    };
    let side = |at: usize| {
        size.get(at..at + 4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_be_bytes)
            .ok_or_else(|| Error::invalid_config("no VP9 picture size"))
    };
    describe_plain_video(&Codec::Vp9, side(0)?, side(4)?, Some(record))
}

fn needs_stream_description(codec: &Codec) -> bool {
    family_of(codec).is_some() || *codec == Codec::Vp9
}

fn refused_at_create(mut error: Error) -> Error {
    const UNSUPPORTED_DATA_FORMAT: i64 = -12910;
    const DECODER_MALFUNCTION: i64 = -12911;
    if matches!(
        error.kind,
        ErrorKind::Platform(UNSUPPORTED_DATA_FORMAT | DECODER_MALFUNCTION)
    ) {
        error.kind = ErrorKind::Unsupported;
        error.layer = Layer::Capability;
    }
    error
}

pub(crate) fn create_session(
    description: &CMFormatDescription,
    record: VTDecompressionOutputCallbackRecord,
    pixel_format: Option<u32>,
    low_latency: bool,
) -> Result<CFRetained<VTDecompressionSession>> {
    let yes: &CFType = CFBoolean::new(true).as_ref();
    let spec = dict(&[
        (
            unsafe { kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder },
            yes,
        ),
        (
            unsafe { kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder },
            yes,
        ),
    ]);
    let empty = objc2_core_foundation::CFDictionary::<CFString, CFType>::empty();
    let format_number = pixel_format.map(|f| num(i64::from(f)));
    let mut pairs: Vec<(&CFString, &CFType)> = vec![
        (
            unsafe { kCVPixelBufferIOSurfacePropertiesKey },
            empty.as_ref(),
        ),
        (unsafe { kCVPixelBufferMetalCompatibilityKey }, yes),
    ];
    if let Some(number) = &format_number {
        pairs.push((unsafe { kCVPixelBufferPixelFormatTypeKey }, number.as_ref()));
    }
    let attrs = dict(&pairs);
    let mut raw: *mut VTDecompressionSession = ptr::null_mut();
    let status = unsafe {
        VTDecompressionSession::create(
            None,
            description,
            Some(spec.as_opaque()),
            Some(attrs.as_opaque()),
            &record,
            out_ptr(&mut raw),
        )
    };
    check("VTDecompressionSessionCreate", status).map_err(refused_at_create)?;
    let raw =
        NonNull::new(raw).ok_or_else(|| Error::invalid_state("decompression session was null"))?;
    let session: CFRetained<VTDecompressionSession> = unsafe { CFRetained::from_raw(raw) };
    if low_latency {
        let key = unsafe { kVTDecompressionPropertyKey_RealTime };
        let session_type: &CFType = session.as_ref();
        unsafe { VTSessionSetProperty(session_type, key, Some(yes)) };
    }
    Ok(session)
}

pub(crate) fn sample_buffer(
    description: &CMFormatDescription,
    bytes: &[u8],
    pts: CMTime,
    duration: CMTime,
    dts: CMTime,
) -> Result<CFRetained<CMSampleBuffer>> {
    let length = bytes.len();
    let mut block_raw: *mut CMBlockBuffer = ptr::null_mut();
    let status = unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            ptr::null_mut(),
            length,
            None,
            ptr::null(),
            0,
            length,
            kCMBlockBufferAssureMemoryNowFlag,
            out_ptr(&mut block_raw),
        )
    };
    check("CMBlockBufferCreateWithMemoryBlock", status)?;
    let block: CFRetained<CMBlockBuffer> = unsafe {
        CFRetained::from_raw(
            NonNull::new(block_raw).ok_or_else(|| Error::invalid_state("block was null"))?,
        )
    };
    let status = unsafe {
        CMBlockBuffer::replace_data_bytes(
            NonNull::new(bytes.as_ptr() as *mut c_void).unwrap(),
            &block,
            0,
            length,
        )
    };
    check("CMBlockBufferReplaceDataBytes", status)?;
    let timing = CMSampleTimingInfo {
        duration,
        presentationTimeStamp: pts,
        decodeTimeStamp: dts,
    };
    let mut sample_raw: *mut CMSampleBuffer = ptr::null_mut();
    let status = unsafe {
        CMSampleBuffer::create_ready(
            None,
            Some(&block),
            Some(description),
            1,
            1,
            &timing,
            1,
            &length,
            out_ptr(&mut sample_raw),
        )
    };
    check("CMSampleBufferCreateReady", status)?;
    Ok(unsafe {
        CFRetained::from_raw(
            NonNull::new(sample_raw).ok_or_else(|| Error::invalid_state("sample was null"))?,
        )
    })
}

unsafe extern "C-unwind" fn ignore(
    _: *mut c_void,
    _: *mut c_void,
    _: Status,
    _: VTDecodeInfoFlags,
    _: *mut CVImageBuffer,
    _: CMTime,
    _: CMTime,
) {
}

const H264_HIGH_10_SPS: [u8; 26] = [
    0x67, 0x6e, 0x00, 0x1e, 0xa6, 0xcd, 0x94, 0x0a, 0x02, 0xfb, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00,
    0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xf1, 0x62, 0xd9, 0x60,
];
const H264_HIGH_10_PPS: [u8; 6] = [0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0];

fn trial_stream(
    codec: &Codec,
    width: u32,
    height: u32,
    profile: Option<u32>,
    level: Option<u32>,
    bit_depth: u8,
) -> Option<(Vec<Vec<u8>>, Vec<u8>)> {
    let config = crate::VideoEncoderConfig {
        codec: codec.clone(),
        width,
        height,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 4_000_000,
        profile,
        level,
        bit_depth,
        packaging: crate::Packaging::LengthPrefixed,
        ..Default::default()
    };
    let mut encoder =
        crate::apple::encoder::VtVideoEncoder::open(config, Default::default()).ok()?;
    let buffer =
        frames::new_pixel_buffer(width, height, frames::pixel_format_for_depth(bit_depth)).ok()?;
    let frame = frames::video_frame(buffer, 0, None, None).ok()?;
    let submitted = encoder
        .submit(crate::VideoEncoderInput {
            frame,
            key_frame: true,
        })
        .is_ok();
    if !submitted {
        return None;
    }
    let id = encoder.flush().ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut sets = None;
    let mut chunk = None;
    while std::time::Instant::now() < deadline {
        match encoder.poll() {
            Some(Event::Output(out)) => {
                for side in &out.side_data {
                    if let SideData::ParameterSets(found) = side {
                        sets = Some(found.clone());
                    }
                }
                if out.key {
                    chunk = Some(out.data.clone());
                }
            }
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(_)) => return None,
            _ => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
    encoder.close();
    Some((sets?, chunk?))
}

pub(crate) fn trial_description(
    codec: &Codec,
    width: u32,
    height: u32,
    profile: Option<u32>,
    level: Option<u32>,
    bit_depth: u8,
) -> Option<CFRetained<CMFormatDescription>> {
    match family_of(codec) {
        None if codec == &Codec::Vp9 => describe_vp9(&vp9::CodecRecord {
            profile: profile.unwrap_or(if bit_depth > 8 { 2 } else { 0 }),
            bit_depth: u32::from(bit_depth),
            subsampling: (1, 1),
            color_space: 0,
            full_range: false,
            width,
            height,
        })
        .ok(),
        None => describe_plain_video(codec, width, height, None).ok(),
        Some(family) if codec == &Codec::H264 && bit_depth > 8 => {
            let sets = [H264_HIGH_10_SPS.to_vec(), H264_HIGH_10_PPS.to_vec()];
            describe_nal_video(family, &sets).ok()
        }
        Some(family) => trial_stream(codec, width, height, profile, level, bit_depth)
            .and_then(|(sets, _)| describe_nal_video(family, &sets).ok()),
    }
}

pub(crate) fn open_trial_session(
    description: &CMFormatDescription,
) -> Option<CFRetained<VTDecompressionSession>> {
    let record = VTDecompressionOutputCallbackRecord {
        decompressionOutputCallback: Some(ignore),
        decompressionOutputRefCon: ptr::null_mut(),
    };
    create_session(
        description,
        record,
        Some(frames::pixel_format_for_depth(8)),
        false,
    )
    .ok()
}

struct TrialOutcome {
    status: Status,
    image: bool,
    dropped: bool,
}

unsafe extern "C-unwind" fn record_outcome(
    refcon: *mut c_void,
    _source: *mut c_void,
    status: Status,
    flags: VTDecodeInfoFlags,
    image: *mut CVImageBuffer,
    _pts: CMTime,
    _duration: CMTime,
) {
    let outcome = unsafe { &mut *(refcon as *mut TrialOutcome) };
    outcome.status = status;
    outcome.image = !image.is_null();
    outcome.dropped = flags.contains(VTDecodeInfoFlags::FrameDropped);
}

fn open_recording_session(
    description: &CMFormatDescription,
    outcome: &mut TrialOutcome,
) -> Option<CFRetained<VTDecompressionSession>> {
    let record = VTDecompressionOutputCallbackRecord {
        decompressionOutputCallback: Some(record_outcome),
        decompressionOutputRefCon: outcome as *mut TrialOutcome as *mut c_void,
    };
    create_session(
        description,
        record,
        Some(frames::pixel_format_for_depth(8)),
        false,
    )
    .ok()
}

pub(crate) fn probe_decode_size(codec: &Codec, width: u32, height: u32) -> bool {
    if family_of(codec).is_none() {
        return trial_description(codec, width, height, None, None, 8)
            .and_then(|d| open_trial_session(&d))
            .is_some();
    }
    let Some((sets, chunk)) = trial_stream(codec, width, height, None, None, 8) else {
        return false;
    };
    if sets.is_empty() || chunk.is_empty() {
        return false;
    }
    let Some(family) = family_of(codec) else {
        return true;
    };
    let Some(description) = describe_nal_video(family, &sets).ok() else {
        return false;
    };
    let Some(nals) = nal::split_length_prefixed(&chunk, 4) else {
        return false;
    };
    let slices: Vec<&[u8]> = nals
        .into_iter()
        .filter(|n| !family.is_dropped_from_samples(n))
        .collect();
    if slices.is_empty() {
        return false;
    }
    let sample = nal::to_length_prefixed(&slices);
    let mut outcome = TrialOutcome {
        status: 1,
        image: false,
        dropped: false,
    };
    let Some(session) = open_recording_session(&description, &mut outcome) else {
        return false;
    };
    let buffer = match sample_buffer(
        &description,
        &sample,
        time_us(0),
        invalid_time(),
        time_us(0),
    ) {
        Ok(buffer) => buffer,
        Err(_) => return false,
    };
    let mut info = VTDecodeInfoFlags(0);
    let status = unsafe {
        session.decode_frame(
            &buffer,
            VTDecodeFrameFlags::Frame_EnableAsynchronousDecompression,
            std::ptr::null_mut(),
            &mut info,
        )
    };
    if status != 0 {
        return false;
    }
    unsafe {
        session.finish_delayed_frames();
        session.wait_for_asynchronous_frames();
    }
    drop(session);
    crate::apple::sizes::decode_accepted(outcome.status, outcome.image, outcome.dropped)
}

impl Core {
    fn pixel_format(&self) -> Option<u32> {
        match self.codec {
            Codec::ProRes => Some(frames::P210),
            _ => Some(frames::pixel_format_for_depth(self.bit_depth)),
        }
    }

    fn make_state(&self, parameter_sets: Vec<Vec<u8>>) -> Result<SessionState> {
        let description = match family_of(&self.codec) {
            Some(family) => describe_nal_video(family, &parameter_sets)?,
            None if self.codec == Codec::Vp9 => describe_vp9_sets(&parameter_sets)?,
            None => {
                describe_plain_video(&self.codec, self.width, self.height, self.extra.as_deref())?
            }
        };
        let context = Arc::as_ptr(&self.shared) as *mut c_void;
        self.shared
            .reorder
            .lock()
            .unwrap()
            .declare_depth(reorder_depth(&self.codec, &parameter_sets));
        let session = create_session(
            &description,
            VTDecompressionOutputCallbackRecord {
                decompressionOutputCallback: Some(on_frame),
                decompressionOutputRefCon: context,
            },
            self.pixel_format(),
            self.low_latency,
        )?;
        Ok(SessionState {
            session: SendRetained(session),
            description: SendRetained(description),
            parameter_sets,
        })
    }

    fn drain_state(state: &SessionState) {
        unsafe {
            state.session.finish_delayed_frames();
            state.session.wait_for_asynchronous_frames();
        }
    }

    fn ensure_session(&self, prepared: &Prepared) -> Result<()> {
        let mut guard = self.state.lock().unwrap();
        let wanted = &prepared.parameter_sets;
        let needs_new = match guard.as_ref() {
            None => true,
            Some(state) => !wanted.is_empty() && &state.parameter_sets != wanted,
        };
        if !needs_new {
            return Ok(());
        }
        if needs_stream_description(&self.codec) && wanted.is_empty() {
            return Err(Error::invalid_config(
                "the first key chunk carried no stream description and the config none",
            ));
        }
        if let Some(old) = guard.take() {
            Self::drain_state(&old);
            unsafe { old.session.invalidate() };
        }
        let sets = if wanted.is_empty() {
            Vec::new()
        } else {
            wanted.clone()
        };
        *guard = Some(self.make_state(sets)?);
        Ok(())
    }

    fn decode(&self, prepared: Prepared, frame_generation: u64) {
        let shared = &self.shared;
        if frame_generation != shared.current() {
            shared.finish_one(frame_generation);
            return;
        }
        if let Err(e) = self
            .ensure_session(&prepared)
            .and_then(|()| self.submit_sample(&prepared, frame_generation))
        {
            if frame_generation == shared.current() {
                shared.reorder.lock().unwrap().skipped(prepared.pts_us);
                shared.fail(e);
            }
            shared.finish_one(frame_generation);
        }
    }

    fn submit_sample(&self, prepared: &Prepared, frame_generation: u64) -> Result<()> {
        let guard = self.state.lock().unwrap();
        let state = guard
            .as_ref()
            .ok_or_else(|| Error::invalid_state("no decode session"))?;
        let sample = sample_buffer(
            &state.description,
            &prepared.sample,
            time_us(prepared.pts_us),
            prepared.duration_us.map_or_else(invalid_time, time_us),
            time_us(prepared.dts_us),
        )?;
        let mut info = VTDecodeInfoFlags(0);
        let status = unsafe {
            state.session.decode_frame(
                &sample,
                VTDecodeFrameFlags::Frame_EnableAsynchronousDecompression,
                frame_generation as usize as *mut c_void,
                &mut info,
            )
        };
        check("VTDecompressionSessionDecodeFrame", status)
    }

    fn finish(&self) {
        let guard = self.state.lock().unwrap();
        if let Some(state) = guard.as_ref() {
            Self::drain_state(state);
        }
    }

    fn teardown(&self) {
        let mut guard = self.state.lock().unwrap();
        if let Some(state) = guard.take() {
            Self::drain_state(&state);
            unsafe { state.session.invalidate() };
        }
    }
}

pub(crate) struct VtVideoDecoder {
    core: Arc<Core>,
    worker: Worker,
    next_flush: u64,
    need_key: bool,
    next_dts: i64,
    packaging: Packaging,
    closed: bool,
}

fn cpu_preference(codec: &Codec, output: OutputPreference) -> Result<Option<PixelFormat>> {
    let given: &[PixelFormat] = match codec {
        Codec::ProRes => &[PixelFormat::P210],
        _ => &[PixelFormat::Nv12, PixelFormat::P010],
    };
    match output {
        OutputPreference::Any | OutputPreference::Native => Ok(None),
        OutputPreference::Cpu(format) if given.contains(&format) => Ok(Some(format)),
        OutputPreference::Cpu(other) => Err(Error::unsupported(
            crate::Layer::Backend,
            format!("VideoToolbox gives {codec} CPU frames as {given:?}, not {other:?}"),
        )),
    }
}

fn check_parameter_sets(codec: &Codec, sets: &[Vec<u8>]) -> Result<()> {
    let nals: Vec<&[u8]> = sets.iter().map(Vec::as_slice).collect();
    stream_format::check_chroma(codec, &nal::to_annex_b(&nals))
}

impl VtVideoDecoder {
    pub(crate) fn open(config: VideoDecoderConfig) -> Result<Self> {
        let cpu = cpu_preference(&config.codec, config.output)?;
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            generation: AtomicU64::new(1),
            in_flight: AtomicUsize::new(0),
            failed: Mutex::new(None),
            closed: AtomicBool::new(false),
            cpu,
            last_format: Mutex::new(None),
            reorder: Mutex::new(Reorder::new()),
        });
        let mut extra = None;
        let mut parameter_sets = Vec::new();
        for side in &config.side_data {
            match side {
                SideData::ParameterSets(sets) => {
                    parameter_sets.extend(sets.iter().flat_map(|s| split_parameter_set(s)))
                }
                SideData::Raw(bytes) => extra = Some(bytes.clone()),
                SideData::SequenceHeader(_) | SideData::AudioSpecificConfig(_) => {}
            }
        }
        check_parameter_sets(&config.codec, &parameter_sets)?;
        let core = Arc::new(Core {
            shared,
            state: Mutex::new(None),
            codec: config.codec.clone(),
            bit_depth: config.bit_depth,
            low_latency: config.low_latency,
            width: config.width,
            height: config.height,
            extra,
        });
        let eager = !needs_stream_description(&config.codec) || !parameter_sets.is_empty();
        if eager {
            let state = core.make_state(parameter_sets)?;
            *core.state.lock().unwrap() = Some(state);
        }
        Ok(Self {
            core,
            worker: Worker::spawn("hwmedia-vt-decode"),
            next_flush: 1,
            need_key: true,
            next_dts: 0,
            packaging: config.packaging,
            closed: false,
        })
    }

    fn prepare(&mut self, chunk: &Chunk) -> Result<Prepared> {
        let dts_us = self.next_dts;
        self.next_dts += 1;
        let Some(family) = family_of(&self.core.codec) else {
            stream_format::check_chroma(&self.core.codec, &chunk.data)?;
            let parameter_sets = if self.core.codec == Codec::Vp9 {
                vp9::CodecRecord::of_key_frame(&chunk.data)
                    .map(|r| vp9_sets(&r))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            return Ok(Prepared {
                sample: chunk.data.clone(),
                parameter_sets,
                pts_us: chunk.pts_us,
                dts_us,
                duration_us: chunk.duration_us,
            });
        };
        let nals: Vec<&[u8]> = match self.packaging {
            Packaging::AnnexB => nal::split_annex_b(&chunk.data),
            Packaging::LengthPrefixed => nal::split_length_prefixed(&chunk.data, LENGTH_SIZE)
                .ok_or_else(|| Error::invalid_config("chunk is not length prefixed"))?,
        };
        if nals.is_empty() {
            return Err(Error::invalid_config("chunk holds no NAL units"));
        }
        let mut parameter_sets: Vec<Vec<u8>> = nals
            .iter()
            .filter(|n| family.is_parameter_set(n))
            .map(|n| n.to_vec())
            .collect();
        for side in &chunk.side_data {
            if let SideData::ParameterSets(sets) = side {
                parameter_sets.extend(sets.iter().flat_map(|s| split_parameter_set(s)));
            }
        }
        check_parameter_sets(&self.core.codec, &parameter_sets)?;
        let slices: Vec<&[u8]> = nals
            .iter()
            .copied()
            .filter(|n| !family.is_dropped_from_samples(n))
            .collect();
        if slices.is_empty() {
            return Err(Error::invalid_config("chunk holds only parameter sets"));
        }
        Ok(Prepared {
            sample: nal::to_length_prefixed(&slices),
            parameter_sets,
            pts_us: chunk.pts_us,
            dts_us,
            duration_us: chunk.duration_us,
        })
    }

    fn state_error(&self) -> Option<Error> {
        if self.closed {
            return Some(Error::invalid_state("the decoder is closed"));
        }
        self.core.shared.failed.lock().unwrap().clone()
    }
}

impl Instance for VtVideoDecoder {
    type Input = Chunk;
    type Output = VideoFrame;

    fn submit(&mut self, input: Chunk) -> std::result::Result<(), SubmitError<Chunk>> {
        if let Some(e) = self.state_error() {
            return Err(SubmitError::Failed(e, input));
        }
        if self.need_key && !input.key {
            return Err(SubmitError::Failed(
                Error::invalid_state("a key chunk must come first"),
                input,
            ));
        }
        let prepared = match self.prepare(&input) {
            Ok(p) => p,
            Err(e) => return Err(SubmitError::Failed(e, input)),
        };
        let shared = &self.core.shared;
        let held = shared.in_flight.load(Ordering::SeqCst) + shared.queue.lock().unwrap().len();
        if held >= QUEUE_DEPTH {
            self.next_dts -= 1;
            return Err(SubmitError::Full(input));
        }
        self.need_key = false;
        shared.reorder.lock().unwrap().submitted(input.pts_us);
        shared.in_flight.fetch_add(1, Ordering::SeqCst);
        let generation = shared.current();
        let core = self.core.clone();
        self.worker.run(move || core.decode(prepared, generation));
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<VideoFrame>> {
        if self.closed {
            return None;
        }
        self.core.shared.queue.lock().unwrap().pop_front()
    }

    fn flush(&mut self) -> Result<FlushId> {
        if self.closed {
            return Err(Error::invalid_state("the decoder is closed"));
        }
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        let generation = self.core.shared.current();
        let core = self.core.clone();
        self.worker.run(move || {
            core.finish();
            if generation == core.shared.current() {
                core.shared.release_all();
                core.shared.push(Event::Flushed(id));
            }
        });
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the decoder is closed"));
        }
        let shared = &self.core.shared;
        shared.generation.fetch_add(1, Ordering::SeqCst);
        *shared.failed.lock().unwrap() = None;
        shared.queue.lock().unwrap().clear();
        shared.reorder.lock().unwrap().clear();
        *shared.last_format.lock().unwrap() = None;
        self.need_key = true;
        self.next_dts = 0;
        let core = self.core.clone();
        self.worker.run(move || core.finish());
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.core.shared.closed.store(true, Ordering::SeqCst);
        self.core.shared.generation.fetch_add(1, Ordering::SeqCst);
        let core = self.core.clone();
        self.worker.run(move || core.teardown());
        self.worker.stop();
        self.core.shared.queue.lock().unwrap().clear();
    }
}

impl Drop for VtVideoDecoder {
    fn drop(&mut self) {
        self.close();
    }
}
