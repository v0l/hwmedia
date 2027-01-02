use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::{
    Chunk, Codec, Error, Event, FlushId, FrameData, Instance, Packaging, RateControl, Result,
    SideData, SubmitError, VideoEncoder, VideoEncoderConfig, VideoEncoderInput,
};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_media::{
    kCMSampleAttachmentKey_NotSync, CMFormatDescription, CMSampleBuffer,
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
};
use objc2_core_video::CVPixelBuffer;
use objc2_video_toolbox::{
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AverageBitRate,
    kVTCompressionPropertyKey_BaseLayerFrameRateFraction,
    kVTCompressionPropertyKey_ConstantBitRate, kVTCompressionPropertyKey_ExpectedFrameRate,
    kVTCompressionPropertyKey_MaxKeyFrameInterval, kVTCompressionPropertyKey_ProfileLevel,
    kVTCompressionPropertyKey_Quality, kVTCompressionPropertyKey_RealTime,
    kVTEncodeFrameOptionKey_ForceKeyFrame, VTCompressionSession, VTEncodeInfoFlags,
    VTSessionSetProperty,
};

use crate::apple::cf::{
    check, dict, float, invalid_time, num, time_us, us_of, SendRetained, Status,
};
use crate::apple::formats;
use crate::apple::frames::{self, PixelBuffer};
use crate::apple::nal::{self, Family};
use crate::apple::probe::{prores_codec_type, trial_encoder_session, video_codec_type};
use crate::apple::worker::Worker;

const QUEUE_DEPTH: usize = 16;

#[derive(Clone, Copy, Debug, Default)]
pub struct EncoderOptions {
    pub frame_reordering: bool,
}

struct Shared {
    queue: Mutex<VecDeque<Event<Chunk>>>,
    generation: AtomicU64,
    in_flight: AtomicUsize,
    failed: Mutex<Option<Error>>,
    family: Family,
    packaging: Packaging,
}

impl Shared {
    fn current(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn push(&self, event: Event<Chunk>) {
        self.queue.lock().unwrap().push_back(event);
    }

    fn fail(&self, error: Error) {
        *self.failed.lock().unwrap() = Some(error.clone());
        self.push(Event::Error(error));
    }

    fn finish_one(&self, frame_generation: u64) {
        let left = self.in_flight.fetch_sub(1, Ordering::SeqCst) - 1;
        if left == 0 && frame_generation == self.current() {
            self.push(Event::NeedMoreInput);
        }
    }

    fn deliver(&self, frame_generation: u64, status: Status, sample: *mut CMSampleBuffer) {
        if frame_generation == self.current() {
            if status != 0 {
                self.fail(crate::apple::cf::os_error("encode", status));
            } else if let Some(raw) = NonNull::new(sample) {
                let sample: CFRetained<CMSampleBuffer> = unsafe { CFRetained::retain(raw) };
                match self.chunk_of(&sample) {
                    Ok(chunk) => self.push(Event::Output(chunk)),
                    Err(e) => self.fail(e),
                }
            }
        }
        self.finish_one(frame_generation);
    }

    fn parameter_sets(&self, description: &CMFormatDescription) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut index = 0usize;
        loop {
            let mut data: *const u8 = ptr::null();
            let mut size = 0usize;
            let mut count = 0usize;
            let mut header = 0i32;
            let status = unsafe {
                match self.family {
                    Family::H264 => CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        description,
                        index,
                        &mut data,
                        &mut size,
                        &mut count,
                        &mut header,
                    ),
                    Family::ProRes => return out,
                    Family::Hevc => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                        description,
                        index,
                        &mut data,
                        &mut size,
                        &mut count,
                        &mut header,
                    ),
                }
            };
            if status != 0 || data.is_null() {
                break;
            }
            out.push(unsafe { std::slice::from_raw_parts(data, size) }.to_vec());
            index += 1;
            if index >= count {
                break;
            }
        }
        out
    }

    fn chunk_of(&self, sample: &CMSampleBuffer) -> Result<Chunk> {
        let data = sample_bytes(sample)?;
        let key = is_key(sample);
        let pts = unsafe { sample.presentation_time_stamp() };
        let duration = unsafe { sample.duration() };
        let mut side_data = Vec::new();
        let mut payload = data;
        if key {
            if let Some(description) = unsafe { sample.format_description() } {
                let sets = self.parameter_sets(&description);
                if !sets.is_empty() {
                    if self.packaging == Packaging::AnnexB {
                        let refs: Vec<&[u8]> = sets.iter().map(Vec::as_slice).collect();
                        let mut with_sets = nal::to_annex_b(&refs);
                        let body = nal::split_length_prefixed(&payload, 4)
                            .ok_or_else(|| Error::invalid_state("encoder output framing"))?;
                        with_sets.extend(nal::to_annex_b(&body));
                        payload = with_sets;
                    }
                    side_data.push(SideData::ParameterSets(sets));
                }
            }
        }
        if !key && self.packaging == Packaging::AnnexB && !matches!(self.family, Family::ProRes) {
            let body = nal::split_length_prefixed(&payload, 4)
                .ok_or_else(|| Error::invalid_state("encoder output framing"))?;
            payload = nal::to_annex_b(&body);
        }
        Ok(Chunk {
            data: payload,
            pts_us: us_of(pts).unwrap_or(0),
            duration_us: us_of(duration),
            key,
            side_data,
            temporal_layer: None,
        })
    }
}

fn is_key(sample: &CMSampleBuffer) -> bool {
    let Some(array) = (unsafe { sample.sample_attachments_array(false) }) else {
        return true;
    };
    let array = unsafe { array.cast_unchecked::<CFDictionary>() };
    let Some(first) = array.get(0) else {
        return true;
    };
    let key = unsafe { kCMSampleAttachmentKey_NotSync };
    let not_sync = unsafe {
        first
            .as_opaque()
            .contains_ptr_key((key as *const CFString).cast())
    };
    !not_sync
}

pub(crate) fn sample_bytes(sample: &CMSampleBuffer) -> Result<Vec<u8>> {
    let block = unsafe { sample.data_buffer() }
        .ok_or_else(|| Error::invalid_state("encoded sample had no data"))?;
    let length = unsafe { block.data_length() };
    let mut data = vec![0u8; length];
    let status = unsafe {
        block.copy_data_bytes(0, length, NonNull::new(data.as_mut_ptr().cast()).unwrap())
    };
    check("CMBlockBufferCopyDataBytes", status)?;
    Ok(data)
}

unsafe extern "C-unwind" fn on_chunk(
    refcon: *mut c_void,
    source: *mut c_void,
    status: Status,
    _flags: VTEncodeInfoFlags,
    sample: *mut CMSampleBuffer,
) {
    let shared = unsafe { &*(refcon as *const Shared) };
    shared.deliver(source as usize as u64, status, sample);
}

struct Core {
    shared: Arc<Shared>,
    session: SendRetained<VTCompressionSession>,
}

impl Core {
    fn encode(
        &self,
        buffer: PixelBuffer,
        pts_us: i64,
        duration_us: Option<i64>,
        key: bool,
        generation: u64,
    ) {
        if generation != self.shared.current() {
            self.shared.finish_one(generation);
            return;
        }
        let properties = key.then(|| {
            let yes: &CFType = CFBoolean::new(true).as_ref();
            dict(&[(unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame }, yes)])
        });
        let mut info = VTEncodeInfoFlags(0);
        let image: &CVPixelBuffer = &buffer.0;
        let status = unsafe {
            self.session.encode_frame(
                image,
                time_us(pts_us),
                duration_us.map_or_else(invalid_time, time_us),
                properties.as_ref().map(|p| p.as_opaque()),
                generation as usize as *mut c_void,
                &mut info,
            )
        };
        if status != 0 {
            self.shared.fail(crate::apple::cf::os_error(
                "VTCompressionSessionEncodeFrame",
                status,
            ));
            self.shared.finish_one(generation);
        }
    }

    fn complete(&self) {
        let _ = unsafe { self.session.complete_frames(invalid_time()) };
    }

    fn teardown(&self) {
        self.complete();
        unsafe { self.session.invalidate() };
    }
}

pub(crate) struct VtVideoEncoder {
    core: Arc<Core>,
    worker: Worker,
    next_flush: u64,
    pixel_code: u32,
    width: u32,
    height: u32,
    closed: bool,
}

fn set(session: &VTCompressionSession, key: &CFString, value: &CFType) -> Result<()> {
    let target: &CFType = session.as_ref();
    check("VTSessionSetProperty", unsafe {
        VTSessionSetProperty(target, key, Some(value))
    })
}

impl VtVideoEncoder {
    pub(crate) fn open(config: VideoEncoderConfig, options: EncoderOptions) -> Result<Self> {
        let prores = config.codec == Codec::ProRes;
        let family = match config.codec {
            Codec::H264 => Family::H264,
            Codec::Hevc => Family::Hevc,
            Codec::ProRes => Family::ProRes,
            _ => {
                return Err(Error::unsupported(
                    crate::Layer::Backend,
                    "VideoToolbox encode here covers H264, HEVC and ProRes",
                ));
            }
        };
        let codec_type = if prores {
            prores_codec_type(config.profile).ok_or_else(|| {
                Error::unsupported(crate::Layer::Backend, "ProRes profile is not supported")
            })?
        } else {
            video_codec_type(&config.codec).expect("mapped codec")
        };
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            generation: AtomicU64::new(1),
            in_flight: AtomicUsize::new(0),
            failed: Mutex::new(None),
            family,
            packaging: config.packaging,
        });
        let session = trial_encoder_session(
            codec_type,
            config.width,
            config.height,
            config.low_latency,
            Some((on_chunk, Arc::as_ptr(&shared) as *mut c_void)),
            if prores {
                match config.chroma {
                    crate::ChromaFormat::Yuv444 => Some(frames::P444),
                    _ => Some(frames::P210),
                }
            } else if config.bit_depth > 8 {
                Some(frames::P010)
            } else {
                Some(frames::NV12)
            },
        )?;
        let yes: &CFType = CFBoolean::new(true).as_ref();
        let no: &CFType = CFBoolean::new(false).as_ref();
        let bitrate = num(i64::from(config.bitrate_bps));
        if !prores {
            match config.rate_control {
                RateControl::Vbr => set(
                    &session,
                    unsafe { kVTCompressionPropertyKey_AverageBitRate },
                    bitrate.as_ref(),
                )?,
                RateControl::Cbr => set(
                    &session,
                    unsafe { kVTCompressionPropertyKey_ConstantBitRate },
                    bitrate.as_ref(),
                )?,
                RateControl::ConstantQuality => set(
                    &session,
                    unsafe { kVTCompressionPropertyKey_Quality },
                    float(0.5).as_ref(),
                )?,
            }
        }
        if !prores {
            let rate = float(f64::from(config.frame_rate_num) / f64::from(config.frame_rate_den));
            set(
                &session,
                unsafe { kVTCompressionPropertyKey_ExpectedFrameRate },
                rate.as_ref(),
            )?;
            set(
                &session,
                unsafe { kVTCompressionPropertyKey_AllowFrameReordering },
                if options.frame_reordering { yes } else { no },
            )?;
        }
        if config.low_latency && !prores {
            set(&session, unsafe { kVTCompressionPropertyKey_RealTime }, yes)?;
        }
        if let Some(interval) = config.key_interval {
            set(
                &session,
                unsafe { kVTCompressionPropertyKey_MaxKeyFrameInterval },
                num(i64::from(interval)).as_ref(),
            )?;
        }
        if config.temporal_layers > 1 && !prores {
            set(
                &session,
                unsafe { kVTCompressionPropertyKey_BaseLayerFrameRateFraction },
                float(0.5).as_ref(),
            )?;
        }
        if !prores {
            if let Some(name) = formats::profile_level_name(
                &config.codec,
                config.profile,
                config.level,
                config.bit_depth,
            ) {
                set(
                    &session,
                    unsafe { kVTCompressionPropertyKey_ProfileLevel },
                    name.as_ref(),
                )?;
            }
        }
        let core = Arc::new(Core {
            shared,
            session: SendRetained(session),
        });
        Ok(Self {
            core,
            worker: Worker::spawn("hwmedia-vt-encode"),
            next_flush: 1,
            pixel_code: if prores {
                match config.chroma {
                    crate::ChromaFormat::Yuv444 => frames::P444,
                    _ => frames::P210,
                }
            } else {
                frames::pixel_format_for_depth(config.bit_depth)
            },
            width: config.width,
            height: config.height,
            closed: false,
        })
    }

    fn buffer_for(&self, input: &VideoEncoderInput) -> Result<PixelBuffer> {
        let frame = &input.frame;
        if frame.width != self.width || frame.height != self.height {
            return Err(Error::invalid_config(
                "frame size differs from the encoder size",
            ));
        }
        match &frame.data {
            FrameData::Native(native) => frames::buffer_from_native(native),
            FrameData::Cpu { format, planes } => {
                let want = frames::code_of(*format).ok_or_else(|| {
                    Error::unsupported(
                        crate::Layer::Backend,
                        format!("{format:?} frames are not accepted, use NV12 or P010"),
                    )
                })?;
                if want != self.pixel_code {
                    return Err(Error::invalid_config(
                        "frame pixel format does not match the encoder bit depth",
                    ));
                }
                let buffer = frames::new_pixel_buffer(self.width, self.height, want)?;
                frames::fill_from_cpu(&buffer, *format, planes)?;
                Ok(buffer)
            }
        }
    }
}

impl Instance for VtVideoEncoder {
    type Input = VideoEncoderInput;
    type Output = Chunk;

    fn submit(
        &mut self,
        input: VideoEncoderInput,
    ) -> std::result::Result<(), SubmitError<VideoEncoderInput>> {
        if self.closed {
            return Err(SubmitError::Failed(
                Error::invalid_state("the encoder is closed"),
                input,
            ));
        }
        if let Some(e) = self.core.shared.failed.lock().unwrap().clone() {
            return Err(SubmitError::Failed(e, input));
        }
        let shared = &self.core.shared;
        let held = shared.in_flight.load(Ordering::SeqCst) + shared.queue.lock().unwrap().len();
        if held >= QUEUE_DEPTH {
            return Err(SubmitError::Full(input));
        }
        let buffer = match self.buffer_for(&input) {
            Ok(b) => b,
            Err(e) => return Err(SubmitError::Failed(e, input)),
        };
        shared.in_flight.fetch_add(1, Ordering::SeqCst);
        let generation = shared.current();
        let core = self.core.clone();
        let (pts, duration) = (input.frame.pts_us, input.frame.duration_us);
        let key = input.key_frame;
        self.worker.run(move || {
            let buffer = buffer;
            core.encode(buffer, pts, duration, key, generation)
        });
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<Chunk>> {
        if self.closed {
            return None;
        }
        self.core.shared.queue.lock().unwrap().pop_front()
    }

    fn flush(&mut self) -> Result<FlushId> {
        if self.closed {
            return Err(Error::invalid_state("the encoder is closed"));
        }
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        let generation = self.core.shared.current();
        let core = self.core.clone();
        self.worker.run(move || {
            core.complete();
            if generation == core.shared.current() {
                core.shared.push(Event::Flushed(id));
            }
        });
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the encoder is closed"));
        }
        let shared = &self.core.shared;
        shared.generation.fetch_add(1, Ordering::SeqCst);
        *shared.failed.lock().unwrap() = None;
        shared.queue.lock().unwrap().clear();
        let core = self.core.clone();
        self.worker.run(move || core.complete());
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.core.shared.generation.fetch_add(1, Ordering::SeqCst);
        let core = self.core.clone();
        self.worker.run(move || core.teardown());
        self.worker.stop();
        self.core.shared.queue.lock().unwrap().clear();
    }
}

impl Drop for VtVideoEncoder {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn open_encoder_with_options(
    config: VideoEncoderConfig,
    options: EncoderOptions,
) -> Result<Box<VideoEncoder>> {
    crate::apple::backend::AppleBackend::new().open_encoder(config, options)
}
