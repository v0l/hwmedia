use std::sync::Arc;

use crate::{Chunk, Error, Layer, RateControl, Result, VideoEncoderConfig, VideoEncoderInput};

use super::caps::*;
use super::encoder::{push_rate_control, read_coded, upload_frame, QpRange};
use super::ffi::*;
use super::probe::Device;
use super::queue::VaEncode;
use super::structs::*;
use super::va::{align16, Config, Context, Surface, SurfaceFormat, SurfacePool};

const CODED_BUFFER_MARGIN: usize = 1 << 16;
const DEFAULT_QINDEX: u32 = 100;
const QINDEX_RANGE: QpRange = QpRange { min: 1, max: 255 };
const LOOP_FILTER_LEVEL: u8 = 16;
const SHARPNESS_LEVEL: u8 = 4;
const INTER_FRAME: u32 = 1;
const SHOW_FRAME: u32 = 1 << 1;
const REFERENCE_LAST_ONLY: u32 = 1 << 1;
const REFRESH_ALL: u8 = 0xff;
const REFRESH_LAST: u8 = 1;

pub struct Vp9Encoder {
    dev: Arc<Device>,
    cfg: VideoEncoderConfig,
    _config: Config,
    ctx: Context,
    pool: Arc<SurfacePool>,
    input: Arc<Surface>,
    reference: Option<Arc<Surface>>,
    format: SurfaceFormat,
    coded: (u32, u32),
    frames_since_key: u32,
    intra_period: u32,
    sent_rate: bool,
}

fn profile_for(cfg: &VideoEncoderConfig, format: SurfaceFormat) -> Result<i32> {
    let (va_profile, profile) = match format.rt {
        RT_YUV420_10 => (PROFILE_VP9_2, 2),
        _ => (PROFILE_VP9_0, 0),
    };
    if cfg.profile.is_some_and(|p| p != profile) {
        return Err(Error::unsupported(
            Layer::Capability,
            "VA-API encodes VP9 profile 0 at 8 bit and profile 2 at 10 bit",
        ));
    }
    Ok(va_profile)
}

impl Vp9Encoder {
    pub fn open(dev: &Arc<Device>, cfg: VideoEncoderConfig) -> Result<Self> {
        let format = SurfaceFormat::of_depth(cfg.bit_depth.max(8))?;
        let va_profile = profile_for(&cfg, format)?;
        let entrypoint = if dev
            .entrypoints(va_profile)
            .contains(&ENTRYPOINT_ENC_SLICE_LP)
        {
            ENTRYPOINT_ENC_SLICE_LP
        } else {
            ENTRYPOINT_ENC_SLICE
        };
        let rc_value = match cfg.rate_control {
            RateControl::Cbr => RC_CBR,
            RateControl::Vbr => RC_VBR,
            RateControl::ConstantQuality => RC_CQP,
        };
        let mut attribs = [
            ConfigAttrib {
                kind: ATTRIB_RT_FORMAT,
                value: format.rt,
            },
            ConfigAttrib {
                kind: ATTRIB_RATE_CONTROL,
                value: rc_value,
            },
        ];
        let config = Config::new(dev, va_profile, entrypoint, &mut attribs)?;
        let coded = (align16(cfg.width), align16(cfg.height));
        let pool = SurfacePool::new(dev, format, coded.0, coded.1, 4)?;
        let mut ids = pool.ids();
        let ctx = Context::new(dev, &config, coded.0, coded.1, &mut ids)?;
        let input = pool.take().expect("fresh pool");
        Ok(Vp9Encoder {
            dev: dev.clone(),
            intra_period: cfg.key_interval.unwrap_or(0),
            cfg,
            _config: config,
            ctx,
            pool,
            input,
            reference: None,
            format,
            coded,
            frames_since_key: 0,
            sent_rate: false,
        })
    }

    fn render(
        &mut self,
        previous: Option<&Arc<Surface>>,
        recon: VaSurfaceId,
        coded: VaBufferId,
        buffers: &mut Vec<VaBufferId>,
    ) -> Result<()> {
        let key = previous.is_none();
        if key || !self.sent_rate {
            let mut seq: EncSequenceVp9 = zeroed();
            seq.max_frame_width = self.cfg.width;
            seq.max_frame_height = self.cfg.height;
            seq.kf_max_dist = self.intra_period;
            seq.intra_period = self.intra_period;
            if self.cfg.rate_control != RateControl::ConstantQuality {
                seq.bits_per_second = self.cfg.bitrate_bps;
            }
            buffers.push(self.ctx.buffer(BUFFER_ENC_SEQUENCE, &seq)?);
            push_rate_control(&self.ctx, &self.cfg, DEFAULT_QINDEX, QINDEX_RANGE, buffers)?;
            self.sent_rate = true;
        }
        let mut pic: EncPictureVp9 = zeroed();
        pic.frame_width_src = self.cfg.width;
        pic.frame_height_src = self.cfg.height;
        pic.frame_width_dst = self.cfg.width;
        pic.frame_height_dst = self.cfg.height;
        pic.reconstructed_frame = recon;
        pic.reference_frames = [previous.map_or(VA_INVALID_ID, |s| s.id); 8];
        pic.coded_buf = coded;
        pic.pic_flags = SHOW_FRAME;
        if key {
            pic.refresh_frame_flags = REFRESH_ALL;
        } else {
            pic.pic_flags |= INTER_FRAME;
            pic.ref_flags = REFERENCE_LAST_ONLY;
            pic.refresh_frame_flags = REFRESH_LAST;
        }
        pic.luma_ac_qindex = DEFAULT_QINDEX as u8;
        pic.filter_level = LOOP_FILTER_LEVEL;
        pic.sharpness_level = SHARPNESS_LEVEL;
        buffers.push(self.ctx.buffer(BUFFER_ENC_PICTURE, &pic)?);
        self.ctx.picture(self.input.id, buffers)
    }
}

impl VaEncode for Vp9Encoder {
    fn encode(&mut self, input: &VideoEncoderInput) -> Result<Chunk> {
        upload_frame(
            &self.dev,
            self.input.id,
            self.format,
            (self.cfg.width, self.cfg.height),
            self.coded,
            &input.frame,
        )?;
        let periodic = self.intra_period != 0 && self.frames_since_key >= self.intra_period;
        let key = input.key_frame || self.reference.is_none() || periodic;
        let recon = self
            .pool
            .take()
            .ok_or_else(|| Error::resource_limit("no free reconstruction surface"))?;
        let previous = if key { None } else { self.reference.clone() };
        let coded_size = self.coded.0 as usize * self.coded.1 as usize * 3 / 2
            * self.format.bytes_per_sample
            + CODED_BUFFER_MARGIN;
        let coded = self.ctx.empty_buffer(BUFFER_ENC_CODED, coded_size)?;
        let mut buffers: Vec<VaBufferId> = Vec::new();
        let mut result = self.render(previous.as_ref(), recon.id, coded, &mut buffers);
        let mut data = Vec::new();
        if result.is_ok() {
            result = self
                .ctx
                .sync(self.input.id)
                .and_then(|_| read_coded(&self.dev, coded, &mut data));
        }
        for b in &buffers {
            self.ctx.destroy_buffer(*b);
        }
        self.ctx.destroy_buffer(coded);
        result?;
        self.reference = Some(recon);
        self.frames_since_key = if key { 1 } else { self.frames_since_key + 1 };
        let mut chunk = Chunk::new(data, input.frame.pts_us, key);
        chunk.duration_us = input.frame.duration_us;
        Ok(chunk)
    }

    fn reset(&mut self) {
        self.reference = None;
        self.frames_since_key = 0;
    }

    fn release(&mut self) {
        self.reference = None;
    }
}
