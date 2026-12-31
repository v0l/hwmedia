use std::sync::Arc;

use crate::{
    Chunk, Codec, ColorSpace, Error, Event, FrameData, Layer, NativeFrame, NativeKind,
    OutputFormat, OutputPreference, Packaging, PixelFormat, Plane, SideData, VideoDecoderConfig,
    VideoFrame,
};
use windows::core::{Interface, GUID, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIResource1, DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE,
};
use windows::Win32::Media::MediaFoundation::{
    eAVEncH265VProfile_Main_420_10, IMFDXGIBuffer, IMFSample, MFVideoFormat_NV12,
    MFVideoFormat_P010, MF_MT_FRAME_SIZE, MF_MT_SUBTYPE, MF_MT_VIDEO_PROFILE,
};

use crate::windows::com::{get_size, os};
use crate::windows::d3d::{open_gpu, Gpu};
use crate::windows::drive::{unsupported, Step};
use crate::windows::mfprobe::{accepts_d3d_manager, find_decoder, video_subtype};
use crate::windows::mft::video_type;
use crate::windows::mftrun::Transform;
use crate::windows::samples::{is_clean_point, make_sample, sample_duration_us, sample_time_us};

pub(crate) struct VideoDecodeStep {
    transform: Transform,
    gpu: Gpu,
    output: OutputPreference,
    color: ColorSpace,
    packaging: Packaging,
    parameter_sets: Vec<u8>,
    need_sets: bool,
    ten_bit: bool,
    codec: Codec,
    refused: Option<Error>,
    size: (u32, u32),
    checked_hardware: bool,
    staging: Option<(ID3D11Texture2D, u32, u32, i32)>,
}

unsafe impl Send for VideoDecodeStep {}

impl VideoDecodeStep {
    pub(crate) fn open(config: &VideoDecoderConfig) -> Result<Self, Error> {
        match config.output {
            OutputPreference::Cpu(PixelFormat::Nv12 | PixelFormat::P010)
            | OutputPreference::Any
            | OutputPreference::Native => {}
            OutputPreference::Cpu(other) => {
                return Err(unsupported(format!(
                    "Media Foundation decodes to NV12 or P010, not {other:?}"
                )))
            }
        }
        let gpu = open_gpu(config.device.as_ref())?;
        let found = find_decoder(&config.codec, &gpu)?
            .ok_or_else(|| Error::no_hardware(format!("no hardware {} decoder", config.codec)))?;
        let subtype = video_subtype(&config.codec).ok_or_else(|| unsupported("codec"))?;
        let ten_bit = config.bit_depth > 8;
        let transform = found.transform;
        crate::windows::mfprobe::unlock_async(&transform);
        let asynchronous = unsafe { transform.GetAttributes() }
            .and_then(|a| unsafe {
                a.GetUINT32(&windows::Win32::Media::MediaFoundation::MF_TRANSFORM_ASYNC)
            })
            .unwrap_or(0)
            != 0;
        if !accepts_d3d_manager(&transform, &gpu) {
            return Err(Error::no_hardware("the decoder refused the D3D11 device"));
        }
        let input = video_type(subtype, config.width, config.height, (0, 1), 0)?;
        if ten_bit && config.codec == Codec::Hevc {
            unsafe {
                input.SetUINT32(
                    &MF_MT_VIDEO_PROFILE,
                    eAVEncH265VProfile_Main_420_10.0 as u32,
                )
            }
            .map_err(|e| os("video profile", e))?;
        }
        unsafe { transform.SetInputType(0, &input, 0) }.map_err(|e| os("SetInputType", e))?;
        if let Ok(api) = transform.cast::<windows::Win32::Media::MediaFoundation::ICodecAPI>() {
            let _ = crate::windows::codec_api::try_u32(
                &api,
                &windows::Win32::Media::MediaFoundation::CODECAPI_AVLowLatencyMode,
                1,
            );
        }
        if let Ok(attrs) = unsafe { transform.GetAttributes() } {
            let _ = unsafe {
                attrs.SetUINT32(&windows::Win32::Media::MediaFoundation::MF_LOW_LATENCY, 1)
            };
        }
        let mut me = Self {
            transform: Transform::new(transform, asynchronous)?,
            gpu,
            output: config.output,
            color: config.color,
            packaging: config.packaging,
            parameter_sets: parameter_sets(&config.side_data),
            need_sets: true,
            ten_bit,
            codec: config.codec.clone(),
            refused: None,
            size: (config.width, config.height),
            checked_hardware: false,
            staging: None,
        };
        me.choose_output_type()?;
        me.transform.start()?;
        Ok(me)
    }

    fn wanted_subtype(&self) -> GUID {
        if self.ten_bit {
            MFVideoFormat_P010
        } else {
            MFVideoFormat_NV12
        }
    }

    fn choose_output_type(&mut self) -> Result<(), Error> {
        let wanted = self.wanted_subtype();
        let t = &self.transform.t;
        let mut index = 0;
        loop {
            let ty = unsafe { t.GetOutputAvailableType(0, index) }
                .map_err(|_| unsupported("the decoder offers no NV12 or P010 output"))?;
            index += 1;
            if unsafe { ty.GetGUID(&MF_MT_SUBTYPE) }.ok() == Some(wanted) {
                unsafe { t.SetOutputType(0, &ty, 0) }.map_err(|e| os("SetOutputType", e))?;
                if let Ok(attrs) =
                    ty.cast::<windows::Win32::Media::MediaFoundation::IMFAttributes>()
                {
                    if let Some(size) = crate::windows::com::display_size(&attrs)
                        .or_else(|| get_size(&attrs, &MF_MT_FRAME_SIZE))
                    {
                        self.size = size;
                    }
                }
                return self.transform.refresh_stream_info();
            }
        }
    }

    fn annex_b(&self, data: &[u8]) -> Vec<u8> {
        match self.packaging {
            Packaging::AnnexB => data.to_vec(),
            Packaging::LengthPrefixed => crate::windows::nal::length_prefixed_to_annex_b(data),
        }
    }

    fn convert(
        &mut self,
        sample: &IMFSample,
        out: &mut Vec<Event<VideoFrame>>,
    ) -> Result<(), Error> {
        let pts_us = sample_time_us(sample);
        let duration_us = sample_duration_us(sample);
        let buffer =
            unsafe { sample.GetBufferByIndex(0) }.map_err(|e| os("GetBufferByIndex", e))?;
        let dxgi: IMFDXGIBuffer = buffer.cast().map_err(|_| {
            Error::no_hardware("the decoder returned a system memory frame, not a D3D11 surface")
        })?;
        self.checked_hardware = true;
        let mut raw = std::ptr::null_mut();
        unsafe { dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw) }
            .map_err(|e| os("GetResource", e))?;
        let texture: ID3D11Texture2D = unsafe { Interface::from_raw(raw) };
        let slice =
            unsafe { dxgi.GetSubresourceIndex() }.map_err(|e| os("GetSubresourceIndex", e))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        let (width, height) = self.size;
        let data = match self.output {
            OutputPreference::Native => self.share(&texture, slice, &desc)?,
            _ => self.read_back(&texture, slice, &desc, width, height)?,
        };
        let frame = VideoFrame {
            width,
            height,
            pts_us,
            duration_us,
            color: self.color,
            hdr: None,
            data,
        };
        out.push(Event::Output(frame));
        Ok(())
    }

    fn share(
        &self,
        texture: &ID3D11Texture2D,
        slice: u32,
        desc: &D3D11_TEXTURE2D_DESC,
    ) -> Result<FrameData, Error> {
        let mut shared_desc = *desc;
        shared_desc.ArraySize = 1;
        shared_desc.MipLevels = 1;
        shared_desc.Usage = D3D11_USAGE_DEFAULT;
        shared_desc.BindFlags = 0;
        shared_desc.CPUAccessFlags = 0;
        shared_desc.MiscFlags =
            (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED.0) as u32;
        let mut copy = None;
        unsafe {
            self.gpu
                .device
                .CreateTexture2D(&shared_desc, None, Some(&mut copy))
                .map_err(|e| os("CreateTexture2D shared", e))?;
        }
        let copy = copy.ok_or_else(|| Error::platform(0, "no shared texture"))?;
        unsafe {
            self.gpu
                .context
                .CopySubresourceRegion(&copy, 0, 0, 0, 0, texture, slice, None);
            self.gpu.context.Flush();
        }
        let resource: IDXGIResource1 = copy.cast().map_err(|e| os("IDXGIResource1", e))?;
        let handle = unsafe {
            resource.CreateSharedHandle(
                None,
                (DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE).0,
                PCWSTR::null(),
            )
        }
        .map_err(|e| os("CreateSharedHandle", e))?;
        Ok(FrameData::Native(NativeFrame {
            kind: NativeKind::D3d11SharedHandle,
            handle: handle.0 as usize,
            drm_fourcc: 0,
            drm_modifier: 0,
            device: self.gpu.identity(),
            dma_planes: Vec::new(),
            owner: Some(Arc::new(SharedTexture {
                _texture: copy,
                handle,
            })),
        }))
    }

    fn read_back(
        &mut self,
        texture: &ID3D11Texture2D,
        slice: u32,
        desc: &D3D11_TEXTURE2D_DESC,
        width: u32,
        height: u32,
    ) -> Result<FrameData, Error> {
        let reuse = matches!(&self.staging, Some((_, w, h, f)) if *w == desc.Width && *h == desc.Height && *f == desc.Format.0);
        if !reuse {
            let mut staging_desc = *desc;
            staging_desc.ArraySize = 1;
            staging_desc.MipLevels = 1;
            staging_desc.Usage = D3D11_USAGE_STAGING;
            staging_desc.BindFlags = 0;
            staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            staging_desc.MiscFlags = 0;
            let mut staging = None;
            unsafe {
                self.gpu
                    .device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                    .map_err(|e| os("CreateTexture2D staging", e))?;
            }
            let staging = staging.ok_or_else(|| Error::platform(0, "no staging texture"))?;
            self.staging = Some((staging, desc.Width, desc.Height, desc.Format.0));
        }
        let staging = &self.staging.as_ref().expect("staging was just made").0;
        let bytes = if self.ten_bit { 2usize } else { 1 };
        let (w, h) = (width as usize, height as usize);
        let row = w * bytes;
        let chroma_rows = h.div_ceil(2);
        let mut data = vec![0u8; row * (h + chroma_rows)];
        unsafe {
            self.gpu
                .context
                .CopySubresourceRegion(staging, 0, 0, 0, 0, texture, slice, None);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.gpu
                .context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| os("Map", e))?;
            let base = mapped.pData.cast::<u8>();
            let pitch = mapped.RowPitch as usize;
            for y in 0..h {
                std::ptr::copy_nonoverlapping(
                    base.add(y * pitch),
                    data.as_mut_ptr().add(y * row),
                    row,
                );
            }
            let chroma_base = base.add(pitch * desc.Height as usize);
            for y in 0..chroma_rows {
                std::ptr::copy_nonoverlapping(
                    chroma_base.add(y * pitch),
                    data.as_mut_ptr().add((h + y) * row),
                    row,
                );
            }
            self.gpu.context.Unmap(staging, 0);
        }
        Ok(FrameData::Cpu {
            format: if self.ten_bit {
                PixelFormat::P010
            } else {
                PixelFormat::Nv12
            },
            planes: vec![Plane { data, stride: row }],
        })
    }

    fn convert_all(
        &mut self,
        samples: Vec<IMFSample>,
        out: &mut Vec<Event<VideoFrame>>,
    ) -> Result<(), Error> {
        for sample in samples {
            self.convert(&sample, out)?;
        }
        Ok(())
    }

    fn renegotiate(&mut self, out: &mut Vec<Event<VideoFrame>>) -> Result<(), Error> {
        self.choose_output_type()?;
        out.push(Event::FormatChanged(OutputFormat::Video {
            width: self.size.0,
            height: self.size.1,
            color: self.color,
        }));
        Ok(())
    }

    fn pull(&mut self, out: &mut Vec<Event<VideoFrame>>) -> Result<(), Error> {
        loop {
            let mut samples = Vec::new();
            let changed = self.transform.collect(&mut samples)?;
            self.convert_all(samples, out)?;
            if !changed {
                return Ok(());
            }
            self.renegotiate(out)?;
        }
    }
}

struct SharedTexture {
    _texture: ID3D11Texture2D,
    handle: HANDLE,
}

impl Drop for SharedTexture {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

unsafe impl Send for SharedTexture {}
unsafe impl Sync for SharedTexture {}

fn parameter_sets(side_data: &[SideData]) -> Vec<u8> {
    let mut out = Vec::new();
    for item in side_data {
        if let SideData::ParameterSets(sets) = item {
            for set in sets {
                if !set.starts_with(&[0, 0, 1]) && !set.starts_with(&[0, 0, 0, 1]) {
                    out.extend_from_slice(&[0, 0, 0, 1]);
                }
                out.extend_from_slice(set);
            }
        }
    }
    out
}

impl Step<Chunk, VideoFrame> for VideoDecodeStep {
    fn process(&mut self, input: Chunk, out: &mut Vec<Event<VideoFrame>>) -> Result<(), Error> {
        let mut data = self.annex_b(&input.data);
        if self.need_sets && !self.parameter_sets.is_empty() {
            let mut joined = self.parameter_sets.clone();
            joined.extend_from_slice(&data);
            data = joined;
        }
        self.need_sets = false;
        if input.key {
            let opened_depth = if self.ten_bit { 10 } else { 8 };
            if let Some(verdict) =
                crate::parse::stream_format::check_stream(&self.codec, opened_depth, &data)
            {
                self.refused = verdict.err();
            }
        }
        if let Some(e) = &self.refused {
            return Err(e.clone());
        }
        let sample = make_sample(
            &data,
            input.pts_us.saturating_mul(10),
            input.duration_us.unwrap_or(0).saturating_mul(10),
        )?;
        if input.key {
            unsafe {
                let _ = sample.SetUINT32(
                    &windows::Win32::Media::MediaFoundation::MFSampleExtension_CleanPoint,
                    1,
                );
            }
        }
        let mut samples = Vec::new();
        let pushed = self.transform.push(&sample, &mut samples);
        self.convert_all(samples, out)?;
        pushed?;
        self.pull(out)
    }

    fn drain(&mut self, out: &mut Vec<Event<VideoFrame>>) -> Result<(), Error> {
        loop {
            let mut samples = Vec::new();
            let changed = self.transform.drain(&mut samples)?;
            self.convert_all(samples, out)?;
            if !changed {
                return Ok(());
            }
            self.renegotiate(out)?;
        }
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.transform.flush()?;
        self.need_sets = true;
        Ok(())
    }
}

#[allow(dead_code)]
fn unused(_: Layer, _: bool) {
    let _ = is_clean_point;
}
