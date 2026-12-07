//! Where the captured screen sits in the encoded picture when the two differ in shape.
//!
//! The encoder fits the screen into the client's frame without changing its proportions, as
//! large as fits and centred, with black bars on the free sides, as Sunshine does. Input maps
//! the client's positions back through the same placement, so a click on a bar lands on the
//! nearest screen edge.

/// The screen's rectangle inside a `frame`-sized picture, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Shapes closer than this fill the frame: a 1366×768 panel in a 1920×1080 stream stretches by
/// 0.05 %, where bars of a pixel would only add an edge to encode.
const SAME_SHAPE: u64 = 100;

impl Placement {
    pub(crate) fn fit(source: (u32, u32), frame: (u32, u32)) -> Self {
        let (sw, sh) = (u64::from(source.0), u64::from(source.1));
        let (fw, fh) = (u64::from(frame.0), u64::from(frame.1));
        let full = Self {
            x: 0,
            y: 0,
            width: frame.0,
            height: frame.1,
        };
        if sw == 0 || sh == 0 || fw == 0 || fh == 0 {
            return full;
        }
        // Width over height, cross-multiplied: the source is wider when `wide` exceeds `tall`.
        let (wide, tall) = (sw * fh, sh * fw);
        if wide.abs_diff(tall) * SAME_SHAPE < wide.max(tall) {
            return full;
        }
        // Even sizes and offsets keep every 4:2:0 chroma sample inside or outside the picture.
        let even = |value: u64| value.div_ceil(2) * 2;
        let half_even = |free: u64| free / 2 / 2 * 2;
        if wide > tall {
            let height = even(fw * sh / sw).min(fh);
            Self {
                y: half_even(fh - height) as u32,
                height: height as u32,
                ..full
            }
        } else {
            let width = even(fh * sw / sh).min(fw);
            Self {
                x: half_even(fw - width) as u32,
                width: width as u32,
                ..full
            }
        }
    }

    pub(crate) fn fills(&self, frame: (u32, u32)) -> bool {
        (self.x, self.y, self.width, self.height) == (0, 0, frame.0, frame.1)
    }

    /// A position given as a fraction of the frame, as a fraction of the screen. Positions on
    /// a bar go to the nearest screen edge.
    pub(crate) fn to_screen(self, frame: (u32, u32), fx: f64, fy: f64) -> (f64, f64) {
        let along = |fraction: f64, frame: u32, start: u32, size: u32| {
            ((fraction * f64::from(frame) - f64::from(start)) / f64::from(size.max(1)))
                .clamp(0.0, 1.0)
        };
        (
            along(fx, frame.0, self.x, self.width),
            along(fy, frame.1, self.y, self.height),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Placement;

    #[test]
    fn same_shape_fills_the_frame() {
        let frame = (1920, 1080);
        for source in [(1920, 1080), (2560, 1440), (3840, 2160), (1366, 768)] {
            assert!(Placement::fit(source, frame).fills(frame), "{source:?}");
        }
    }

    #[test]
    fn narrower_screen_gets_bars_left_and_right() {
        let placed = Placement::fit((1024, 768), (1280, 720));
        assert_eq!(
            placed,
            Placement {
                x: 160,
                y: 0,
                width: 960,
                height: 720
            }
        );
        // The owner's case: a 16:10 Mac requests its own mode from a 16:9 monitor.
        let mac = Placement::fit((2560, 1440), (3024, 1964));
        assert_eq!((mac.x, mac.width, mac.y, mac.height), (0, 3024, 130, 1702));
    }

    #[test]
    fn wider_screen_gets_bars_above_and_below() {
        let placed = Placement::fit((2560, 1080), (1920, 1080));
        assert_eq!((placed.x, placed.width), (0, 1920));
        assert_eq!((placed.y, placed.height), (134, 810));
    }

    #[test]
    fn offsets_and_sizes_stay_even() {
        for source in [
            (1024, 768),
            (1280, 1024),
            (3440, 1440),
            (1600, 1200),
            (1080, 1920),
        ] {
            for frame in [(1280, 720), (1920, 1080), (3024, 1964), (2732, 2048)] {
                let p = Placement::fit(source, frame);
                assert!(
                    [p.x, p.y, p.width, p.height]
                        .iter()
                        .all(|v| v.is_multiple_of(2)),
                    "{source:?} in {frame:?}: {p:?}"
                );
                assert!(p.x + p.width <= frame.0 && p.y + p.height <= frame.1);
                let (shown, screen) = (
                    f64::from(p.width) / f64::from(p.height),
                    f64::from(source.0) / f64::from(source.1),
                );
                assert!(
                    (shown / screen - 1.0).abs() < 0.01,
                    "{source:?} in {frame:?}"
                );
            }
        }
    }

    #[test]
    fn positions_map_through_the_bars() {
        let frame = (1280, 720);
        let placed = Placement::fit((1024, 768), frame);
        assert_eq!(placed.to_screen(frame, 0.5, 0.5), (0.5, 0.5));
        // The left bar is 160 of 1280 pixels: its inner edge is the screen's left edge.
        assert_eq!(placed.to_screen(frame, 0.125, 0.0), (0.0, 0.0));
        assert_eq!(placed.to_screen(frame, 0.01, 1.0), (0.0, 1.0));
        assert_eq!(placed.to_screen(frame, 0.99, 0.25), (1.0, 0.25));
        let (x, y) = Placement::fit(frame, frame).to_screen(frame, 0.3, 0.7);
        assert!((x - 0.3).abs() < 1e-12 && (y - 0.7).abs() < 1e-12);
    }
}
