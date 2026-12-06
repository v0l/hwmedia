use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use hwmedia_core::Error;
use windows::core::Interface;
use windows::Win32::Media::MediaFoundation::{
    IMFMediaEventGenerator, IMFSample, IMFTransform, MFCreateMemoryBuffer, MFCreateSample,
    METransformDrainComplete, METransformHaveOutput, METransformNeedInput,
    MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT,
};

use crate::com::os;

const WAIT_LIMIT: Duration = Duration::from_secs(8);
const WAIT_STEP: Duration = Duration::from_millis(1);

pub(crate) enum Pull {
    Sample(IMFSample),
    Empty,
    StreamChange,
}

pub(crate) struct Transform {
    pub t: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    need_input: u32,
    drained: bool,
    provides_samples: bool,
    output_size: u32,
}

unsafe impl Send for Transform {}

impl Transform {
    pub(crate) fn new(t: IMFTransform, asynchronous: bool) -> Result<Self, Error> {
        let events = if asynchronous {
            Some(t.cast::<IMFMediaEventGenerator>().map_err(|e| os("event generator", e))?)
        } else {
            None
        };
        Ok(Self {
            t,
            events,
            need_input: 0,
            drained: false,
            provides_samples: false,
            output_size: 0,
        })
    }

    pub(crate) fn start(&mut self) -> Result<(), Error> {
        unsafe {
            self.t
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| os("begin streaming", e))?;
            self.t
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| os("start of stream", e))?;
        }
        self.refresh_stream_info()
    }

    pub(crate) fn refresh_stream_info(&mut self) -> Result<(), Error> {
        let info = unsafe { self.t.GetOutputStreamInfo(0) }
            .map_err(|e| os("GetOutputStreamInfo", e))?;
        self.provides_samples = info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                as u32
            != 0;
        self.output_size = info.cbSize;
        Ok(())
    }

    fn pump_events(&mut self, out: &mut Vec<IMFSample>) -> Result<bool, Error> {
        let Some(events) = self.events.clone() else {
            return Ok(false);
        };
        let mut seen = false;
        loop {
            let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(e) => e,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(seen),
                Err(e) => return Err(os("GetEvent", e)),
            };
            seen = true;
            let kind = unsafe { event.GetType() }.map_err(|e| os("event type", e))? as i32;
            if kind == METransformNeedInput.0 {
                self.need_input += 1;
            } else if kind == METransformHaveOutput.0 {
                match self.process_output()? {
                    Pull::Sample(s) => out.push(s),
                    Pull::Empty | Pull::StreamChange => {}
                }
            } else if kind == METransformDrainComplete.0 {
                self.drained = true;
            }
        }
    }

    pub(crate) fn push(&mut self, sample: &IMFSample, out: &mut Vec<IMFSample>) -> Result<(), Error> {
        let started = Instant::now();
        if self.events.is_some() {
            while self.need_input == 0 {
                if !self.pump_events(out)? {
                    if started.elapsed() > WAIT_LIMIT {
                        return Err(Error::platform(0, "the encoder asked for no input in time"));
                    }
                    std::thread::sleep(WAIT_STEP);
                }
            }
            self.need_input -= 1;
            unsafe { self.t.ProcessInput(0, sample, 0) }.map_err(|e| os("ProcessInput", e))
        } else {
            loop {
                match unsafe { self.t.ProcessInput(0, sample, 0) } {
                    Ok(()) => return Ok(()),
                    Err(e) if e.code() == MF_E_NOTACCEPTING => {
                        let before = out.len();
                        self.collect(out)?;
                        if std::env::var_os("HWMEDIA_MFT_TRACE").is_some() {
                            eprintln!("not accepting, collected {}", out.len() - before);
                        }
                        if out.len() == before && started.elapsed() > WAIT_LIMIT {
                            return Err(os("ProcessInput", e));
                        }
                    }
                    Err(e) => return Err(os("ProcessInput", e)),
                }
            }
        }
    }

    pub(crate) fn collect(&mut self, out: &mut Vec<IMFSample>) -> Result<bool, Error> {
        if self.events.is_some() {
            self.pump_events(out)?;
            return Ok(false);
        }
        loop {
            match self.process_output()? {
                Pull::Sample(s) => out.push(s),
                Pull::Empty => return Ok(false),
                Pull::StreamChange => return Ok(true),
            }
        }
    }

    fn process_output(&mut self) -> Result<Pull, Error> {
        let provided = if self.provides_samples {
            None
        } else {
            unsafe {
                let sample = MFCreateSample().map_err(|e| os("MFCreateSample", e))?;
                let buffer = MFCreateMemoryBuffer(self.output_size.max(1 << 16))
                    .map_err(|e| os("MFCreateMemoryBuffer", e))?;
                sample.AddBuffer(&buffer).map_err(|e| os("AddBuffer", e))?;
                Some(sample)
            }
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(provided),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        let result = unsafe { self.t.ProcessOutput(0, &mut buffers, &mut status) };
        let sample = unsafe { ManuallyDrop::take(&mut buffers[0].pSample) };
        unsafe { ManuallyDrop::drop(&mut buffers[0].pEvents) };
        match result {
            Ok(()) => {
                crate::com::trace(&format!("output sample {}", sample.is_some()));
                Ok(sample.map(Pull::Sample).unwrap_or(Pull::Empty))
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                crate::com::trace("need more input");
                Ok(Pull::Empty)
            }
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Pull::StreamChange),
            Err(e) => Err(os("ProcessOutput", e)),
        }
    }

    pub(crate) fn drain(&mut self, out: &mut Vec<IMFSample>) -> Result<bool, Error> {
        unsafe { self.t.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }
            .map_err(|e| os("drain", e))?;
        crate::com::trace("drain sent");
        if self.events.is_none() {
            let changed = self.collect(out)?;
            unsafe {
                let _ = self.t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            }
            return Ok(changed);
        }
        self.drained = false;
        let started = Instant::now();
        while !self.drained {
            if !self.pump_events(out)? {
                if started.elapsed() > WAIT_LIMIT {
                    return Err(Error::platform(0, "drain did not complete in time"));
                }
                std::thread::sleep(WAIT_STEP);
            }
        }
        unsafe {
            let _ = self.t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
        Ok(false)
    }

    pub(crate) fn flush(&mut self) -> Result<(), Error> {
        unsafe { self.t.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) }
            .map_err(|e| os("flush", e))?;
        self.need_input = 0;
        if self.events.is_some() {
            let mut discard = Vec::new();
            std::thread::sleep(Duration::from_millis(5));
            let _ = self.pump_events(&mut discard);
        }
        unsafe {
            let _ = self.t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
        Ok(())
    }
}
