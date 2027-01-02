#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizeLimit {
    pub max_width: u32,
    pub max_height: u32,
    pub max_short_side: u32,
}

pub const SIZE_LADDER: [(u32, u32); 16] = [
    (16384, 16384),
    (16384, 8640),
    (16384, 8192),
    (8192, 8192),
    (8192, 4320),
    (7680, 4320),
    (6144, 3456),
    (5120, 2880),
    (4096, 4096),
    (4096, 2304),
    (3840, 2160),
    (2560, 1440),
    (1920, 1080),
    (1280, 720),
    (640, 360),
    (256, 144),
];

pub fn largest_size(opens: impl Fn(u32, u32) -> bool) -> Option<SizeLimit> {
    let (width, height) = SIZE_LADDER.iter().copied().find(|(w, h)| opens(*w, *h))?;
    if width != height && opens(height, width) {
        Some(SizeLimit {
            max_width: width.max(height),
            max_height: width.max(height),
            max_short_side: width.min(height),
        })
    } else {
        Some(SizeLimit {
            max_width: width,
            max_height: height,
            max_short_side: 0,
        })
    }
}

pub fn decode_accepted(status: i32, image_present: bool, dropped: bool) -> bool {
    status == 0 && image_present && !dropped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_successful_callback_with_an_image_is_accepted() {
        assert!(decode_accepted(0, true, false));
    }

    #[test]
    fn a_callback_without_an_image_is_refused() {
        assert!(!decode_accepted(0, false, false));
    }

    #[test]
    fn a_failed_or_dropped_callback_is_refused() {
        assert!(!decode_accepted(1, true, false));
        assert!(!decode_accepted(0, true, true));
    }

    #[test]
    fn landscape_hit_with_portrait_transpose_does_not_claim_the_square() {
        let opens = |w: u32, h: u32| (w, h) == (4096, 2304) || (w, h) == (2304, 4096);
        let limit = largest_size(opens).expect("a size opens");
        assert_eq!(
            limit,
            SizeLimit {
                max_width: 4096,
                max_height: 4096,
                max_short_side: 2304,
            }
        );
        assert!(limit.max_short_side < 4096);
    }

    #[test]
    fn square_hit_claims_the_square() {
        let opens = |w: u32, h: u32| (w, h) == (4096, 4096);
        let limit = largest_size(opens).expect("a size opens");
        assert_eq!(
            limit,
            SizeLimit {
                max_width: 4096,
                max_height: 4096,
                max_short_side: 0,
            }
        );
    }

    #[test]
    fn no_size_opening_gives_no_limit() {
        assert_eq!(largest_size(|_, _| false), None);
    }
}
