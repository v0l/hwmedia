use std::ffi::c_void;
use std::ptr::{self, NonNull};

use hwmedia_core::{Error, ErrorKind, Layer, Result};
use objc2_audio_toolbox::{
    kAudioConverterCompressionMagicCookie, kAudioConverterDecompressionMagicCookie,
    AudioConverterDispose, AudioConverterFillComplexBuffer, AudioConverterGetProperty,
    AudioConverterGetPropertyInfo, AudioConverterNew, AudioConverterNewSpecific,
    AudioConverterRef, AudioConverterReset, AudioConverterSetProperty,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioClassDescription, AudioStreamBasicDescription,
    AudioStreamPacketDescription,
};

pub(crate) type Asbd = AudioStreamBasicDescription;
pub(crate) type PacketDescription = AudioStreamPacketDescription;

const NO_MORE_INPUT: i32 = 0x6e6f6d72;
const FORMAT_NOT_SUPPORTED: i32 = 0x666d743f;

pub(crate) fn os_error(what: &str, status: i32) -> Error {
    let kind = match status {
        FORMAT_NOT_SUPPORTED => ErrorKind::Unsupported,
        other => ErrorKind::Platform(i64::from(other)),
    };
    let layer = if kind == ErrorKind::Unsupported {
        Layer::Capability
    } else {
        Layer::Os
    };
    Error::new(
        layer,
        kind,
        format!("{what} failed with status {status} ({})", four_cc(status)),
    )
}

fn four_cc(status: i32) -> String {
    let bytes = status.to_be_bytes();
    if bytes.iter().all(|b| (0x20..0x7f).contains(b)) {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        status.to_string()
    }
}

pub(crate) struct Feed<'a> {
    data: &'a [u8],
    channels: u32,
    bytes_per_frame: u32,
    end_of_stream: bool,
    offset: usize,
    current: PacketDescription,
}

impl<'a> Feed<'a> {
    pub(crate) fn pcm(data: &'a [u8], channels: u32, bytes_per_frame: u32, end: bool) -> Self {
        Self {
            data,
            channels,
            bytes_per_frame,
            end_of_stream: end,
            offset: 0,
            current: PacketDescription {
                mStartOffset: 0,
                mVariableFramesInPacket: 0,
                mDataByteSize: 0,
            },
        }
    }

    pub(crate) fn packet(data: &'a [u8]) -> Self {
        Self {
            data,
            channels: 1,
            bytes_per_frame: 0,
            end_of_stream: false,
            offset: 0,
            current: PacketDescription {
                mStartOffset: 0,
                mVariableFramesInPacket: 0,
                mDataByteSize: data.len() as u32,
            },
        }
    }
}

unsafe extern "C-unwind" fn supply(
    _converter: AudioConverterRef,
    packets: NonNull<u32>,
    data: NonNull<AudioBufferList>,
    descriptions: *mut *mut PacketDescription,
    user: *mut c_void,
) -> i32 {
    let feed = unsafe { &mut *(user as *mut Feed) };
    let buffer = unsafe { &mut (*data.as_ptr()).mBuffers[0] };
    if feed.offset >= feed.data.len() {
        unsafe { *packets.as_ptr() = 0 };
        buffer.mDataByteSize = 0;
        buffer.mData = ptr::null_mut();
        return if feed.end_of_stream { 0 } else { NO_MORE_INPUT };
    }
    let rest = &feed.data[feed.offset..];
    let wanted = unsafe { *packets.as_ptr() } as usize;
    let (count, bytes) = if feed.bytes_per_frame > 0 {
        let frames = (rest.len() / feed.bytes_per_frame as usize).min(wanted.max(1));
        (frames, frames * feed.bytes_per_frame as usize)
    } else {
        (1, rest.len())
    };
    unsafe { *packets.as_ptr() = count as u32 };
    buffer.mNumberChannels = feed.channels;
    buffer.mDataByteSize = bytes as u32;
    buffer.mData = rest.as_ptr() as *mut c_void;
    if !descriptions.is_null() && feed.bytes_per_frame == 0 {
        feed.current.mDataByteSize = bytes as u32;
        unsafe { *descriptions = &mut feed.current };
    }
    feed.offset += bytes;
    0
}

pub(crate) struct Produced {
    pub packets: usize,
}

pub(crate) struct Converter {
    raw: AudioConverterRef,
}

unsafe impl Send for Converter {}

impl Converter {
    pub(crate) fn new(
        source: &Asbd,
        destination: &Asbd,
        class: Option<AudioClassDescription>,
    ) -> Result<Self> {
        let mut raw: AudioConverterRef = ptr::null_mut();
        let status = unsafe {
            match class {
                Some(class) => AudioConverterNewSpecific(
                    NonNull::from(source),
                    NonNull::from(destination),
                    1,
                    NonNull::from(&class),
                    NonNull::from(&mut raw),
                ),
                None => AudioConverterNew(
                    NonNull::from(source),
                    NonNull::from(destination),
                    NonNull::from(&mut raw),
                ),
            }
        };
        if status != 0 || raw.is_null() {
            return Err(os_error("AudioConverterNew", status));
        }
        Ok(Self { raw })
    }

    pub(crate) fn set_bytes(&self, property: u32, bytes: &[u8]) -> Result<()> {
        let status = unsafe {
            AudioConverterSetProperty(
                self.raw,
                property,
                bytes.len() as u32,
                NonNull::new(bytes.as_ptr() as *mut c_void).expect("non null slice"),
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(os_error("AudioConverterSetProperty", status))
        }
    }

    pub(crate) fn set_u32(&self, property: u32, value: u32) -> Result<()> {
        self.set_bytes(property, &value.to_ne_bytes())
    }

    pub(crate) fn get_bytes(&self, property: u32) -> Result<Vec<u8>> {
        let mut size = 0u32;
        let status = unsafe {
            AudioConverterGetPropertyInfo(self.raw, property, &mut size, ptr::null_mut())
        };
        if status != 0 {
            return Err(os_error("AudioConverterGetPropertyInfo", status));
        }
        let mut data = vec![0u8; size as usize];
        let status = unsafe {
            AudioConverterGetProperty(
                self.raw,
                property,
                NonNull::from(&mut size),
                NonNull::new(data.as_mut_ptr().cast()).unwrap_or(NonNull::dangling()),
            )
        };
        if status != 0 {
            return Err(os_error("AudioConverterGetProperty", status));
        }
        data.truncate(size as usize);
        Ok(data)
    }

    pub(crate) fn set_decoder_cookie(&self, cookie: &[u8]) -> Result<()> {
        self.set_bytes(kAudioConverterDecompressionMagicCookie, cookie)
    }

    pub(crate) fn encoder_cookie(&self) -> Result<Vec<u8>> {
        self.get_bytes(kAudioConverterCompressionMagicCookie)
    }

    pub(crate) fn reset(&self) {
        unsafe { AudioConverterReset(self.raw) };
    }

    pub(crate) fn fill(
        &self,
        feed: &mut Feed,
        capacity_packets: usize,
        output: &mut [u8],
        output_channels: u32,
        descriptions: Option<&mut [PacketDescription]>,
    ) -> Result<Produced> {
        let mut list = AudioBufferList {
            mNumberBuffers: 1,
            mBuffers: [AudioBuffer {
                mNumberChannels: output_channels,
                mDataByteSize: output.len() as u32,
                mData: output.as_mut_ptr().cast(),
            }],
        };
        let mut packets = capacity_packets as u32;
        let description_ptr = descriptions.map_or(ptr::null_mut(), |d| d.as_mut_ptr());
        let status = unsafe {
            AudioConverterFillComplexBuffer(
                self.raw,
                Some(supply),
                (feed as *mut Feed).cast(),
                NonNull::from(&mut packets),
                NonNull::from(&mut list),
                description_ptr,
            )
        };
        if status != 0 && status != NO_MORE_INPUT {
            return Err(os_error("AudioConverterFillComplexBuffer", status));
        }
        Ok(Produced {
            packets: packets as usize,
        })
    }
}

impl Drop for Converter {
    fn drop(&mut self) {
        unsafe { AudioConverterDispose(self.raw) };
    }
}
