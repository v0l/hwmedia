use std::sync::Arc;

use crate::webos::exported::{ExportedWindow, Rect, Sdl};
use crate::webos::starfish_instance::Placement;
use crate::{Error, Layer, PresentTarget, Result};

pub struct StarfishPlacement {
    owned: Option<ExportedWindow>,
    video: (u32, u32),
}

impl StarfishPlacement {
    pub fn caller_owned(video: (u32, u32)) -> Self {
        Self { owned: None, video }
    }

    pub fn owned(sdl: Arc<Sdl>, video: (u32, u32)) -> Result<Self> {
        Ok(Self {
            owned: Some(ExportedWindow::create(sdl)?),
            video,
        })
    }

    pub fn window_id(&self) -> Option<String> {
        self.owned.as_ref().map(|w| w.id().to_string())
    }
}

impl Placement for StarfishPlacement {
    fn place(&mut self, target: &PresentTarget) -> Result<()> {
        let PresentTarget::Layer {
            window,
            x,
            y,
            width,
            height,
        } = target
        else {
            return Err(Error::unsupported(
                Layer::Backend,
                "the Starfish video pipeline takes a layer target",
            ));
        };
        let Some(owned) = &self.owned else {
            return match window {
                Some(_) => Ok(()),
                None => Err(Error::unsupported(
                    Layer::Backend,
                    "the Starfish video pipeline needs an exported window",
                )),
            };
        };
        owned.place(
            Rect {
                x: 0,
                y: 0,
                w: self.video.0 as i32,
                h: self.video.1 as i32,
            },
            Rect {
                x: *x,
                y: *y,
                w: *width as i32,
                h: *height as i32,
            },
        )
    }

    fn close(&mut self) {
        self.owned = None;
    }
}
