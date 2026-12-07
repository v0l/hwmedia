use hwmedia_core::{
    ClockOwner, Error, Layer, OutputModes, PresentCaps, PresentEvent, PresentTarget,
    PresentTargetKind, PresentedVideoDecoderConfig, Result,
};

pub fn tunnel_caps() -> PresentCaps {
    PresentCaps {
        targets: vec![PresentTargetKind::Tunnel],
        clocks: vec![ClockOwner::Platform],
    }
}

pub fn output_modes(tunneled: bool) -> OutputModes {
    if tunneled {
        OutputModes::both(tunnel_caps())
    } else {
        OutputModes::frames_only()
    }
}

pub fn tunnel_of(config: &PresentedVideoDecoderConfig) -> Result<(i32, usize)> {
    match &config.target {
        PresentTarget::Tunnel {
            audio_session_id,
            window,
        } => Ok((*audio_session_id, *window)),
        other => Err(Error::unsupported(
            Layer::Capability,
            format!(
                "the android video decoder presents to a tunnel, not {:?}",
                other.kind()
            ),
        )),
    }
}

#[derive(Debug, Default)]
pub struct PresentTracker {
    begun: bool,
}

impl PresentTracker {
    pub fn restart(&mut self) {
        self.begun = false;
    }

    pub fn fed(&mut self, pts_us: i64) -> Vec<PresentEvent> {
        if self.begun {
            return Vec::new();
        }
        self.begun = true;
        vec![
            PresentEvent::Started,
            PresentEvent::FirstFramePresented { pts_us },
        ]
    }

    pub fn ended(&mut self) -> Vec<PresentEvent> {
        if self.begun {
            vec![PresentEvent::Ended]
        } else {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hwmedia_core::{Codec, ErrorKind, VideoDecoderConfig};

    fn config(target: PresentTarget) -> PresentedVideoDecoderConfig {
        PresentedVideoDecoderConfig {
            decoder: VideoDecoderConfig {
                codec: Codec::Hevc,
                width: 1920,
                height: 1080,
                ..Default::default()
            },
            target,
            clock: ClockOwner::Platform,
        }
    }

    fn tunnel() -> PresentTarget {
        PresentTarget::Tunnel {
            audio_session_id: 7,
            window: 0x1000,
        }
    }

    #[test]
    fn tracker_starts_once_with_the_first_pts() {
        let mut tracker = PresentTracker::default();
        assert_eq!(
            tracker.fed(4000),
            vec![
                PresentEvent::Started,
                PresentEvent::FirstFramePresented { pts_us: 4000 }
            ]
        );
        assert!(tracker.fed(5000).is_empty());
        assert_eq!(tracker.ended(), vec![PresentEvent::Ended]);
    }

    #[test]
    fn tracker_starts_again_after_restart() {
        let mut tracker = PresentTracker::default();
        tracker.fed(0);
        tracker.restart();
        assert!(tracker.ended().is_empty());
        assert_eq!(tracker.fed(9000).len(), 2);
    }

    #[test]
    fn only_a_tunnel_target_is_taken() {
        assert_eq!(tunnel_of(&config(tunnel())).unwrap(), (7, 0x1000));
        let err = tunnel_of(&config(PresentTarget::Default)).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
    }

    #[test]
    fn tunneled_entries_offer_both_and_others_frames_only() {
        assert_eq!(output_modes(true).label(), "both");
        assert_eq!(output_modes(false).label(), "frames");
    }
}
