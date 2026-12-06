use std::sync::{Arc, OnceLock};

use hwmedia_core::{
    Backend, Capabilities, Direction, ImageDecoder, ImageDecoderConfig, ImageEncoder,
    ImageEncoderConfig, Media, Result,
};

use crate::handle::{spawn, Handle};
use crate::slots::{Slots, Slotted};

static PROBED: OnceLock<crate::probe::Probed> = OnceLock::new();
static SLOTS: OnceLock<Arc<Slots>> = OnceLock::new();

fn probed() -> &'static crate::probe::Probed {
    PROBED.get_or_init(crate::probe::probe)
}

pub(crate) fn notes() -> Vec<String> {
    probed().notes.clone()
}

pub(crate) struct WindowsBackend {
    caps: Capabilities,
    slots: Arc<Slots>,
}

impl WindowsBackend {
    pub(crate) fn new() -> Self {
        Self {
            caps: probed().capabilities.clone(),
            slots: SLOTS.get_or_init(|| Arc::new(Slots::default())).clone(),
        }
    }
}

impl Backend for WindowsBackend {
    fn name(&self) -> &str {
        "windows"
    }

    fn capabilities(&self) -> Capabilities {
        self.caps.clone()
    }

    fn open_image_decoder(&self, config: ImageDecoderConfig) -> Result<Box<ImageDecoder>> {
        self.caps.check(Media::Image, Direction::Decode, &config)?;
        let slot = self.slots.take(Direction::Decode, &config.codec, 0)?;
        let cfg = config.clone();
        let worker = spawn(
            2,
            4,
            false,
            move || crate::wic::ImageDecodeStep::open(&cfg),
            crate::drive::drive,
        )?;
        Ok(Box::new(Slotted::new(
            Handle::new(worker, |_| Ok(()), |_| true),
            slot,
        )))
    }

    fn open_image_encoder(&self, config: ImageEncoderConfig) -> Result<Box<ImageEncoder>> {
        self.caps.check(Media::Image, Direction::Encode, &config)?;
        let slot = self.slots.take(Direction::Encode, &config.codec, 0)?;
        let cfg = config.clone();
        let worker = spawn(
            2,
            4,
            false,
            move || crate::wic::ImageEncodeStep::open(&cfg),
            crate::drive::drive,
        )?;
        Ok(Box::new(Slotted::new(
            Handle::new(worker, |_| Ok(()), |_| true),
            slot,
        )))
    }
}
