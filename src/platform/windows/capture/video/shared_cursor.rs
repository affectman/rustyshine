//! The pointer for a client that draws it as its own system cursor: the shape DXGI
//! reports, turned into RGBA, and whether it is visible.
use anyhow::{Result, ensure};
use rustyshine_protocol::{
    extensions::CURSOR_SIDE_LIMIT,
    seam::{CursorImage, CursorUpdate},
};

const MONOCHROME: u32 = 1;
const COLOR: u32 = 2;
const MASKED_COLOR: u32 = 4;

/// A pointer shape as DXGI hands it over.
pub(super) struct RawShape<'a> {
    pub kind: u32,
    pub width: u32,
    /// For a monochrome pointer, both masks: twice the pointer's height.
    pub height: u32,
    pub pitch: u32,
    pub hot: (i32, i32),
    pub bytes: &'a [u8],
}

/// What a pixel of the shape does to the screen.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pixel {
    Paint([u8; 4]),
    Invert,
}

/// RGBA for the shape. No system cursor can invert the screen, so inverting pixels (the
/// text beam, for one) become black with a white outline, readable on any background.
pub(super) fn image(shape: &RawShape<'_>) -> Result<CursorImage> {
    let RawShape {
        kind,
        width,
        height,
        pitch,
        hot,
        bytes,
    } = *shape;
    let rows = if kind == MONOCHROME {
        height / 2
    } else {
        height
    };
    let limit = u32::from(CURSOR_SIDE_LIMIT);
    ensure!(
        (1..=limit).contains(&width)
            && (1..=limit).contains(&rows)
            && matches!(kind, MONOCHROME | COLOR | MASKED_COLOR),
        "Unsupported pointer {kind} {width}×{height}"
    );
    let row_bytes = if kind == MONOCHROME {
        width.div_ceil(8)
    } else {
        width * 4
    };
    let planes = if kind == MONOCHROME { 2 } else { 1 };
    ensure!(
        pitch >= row_bytes && u64::from(pitch) * u64::from(rows) * planes <= bytes.len() as u64,
        "Truncated pointer shape"
    );
    let (w, h) = (width as usize, rows as usize);
    let pitch = pitch as usize;
    let mut pixels = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            pixels.push(match kind {
                MONOCHROME => {
                    let bit = 0x80 >> (x % 8);
                    let and = bytes[y * pitch + x / 8] & bit != 0;
                    let xor = bytes[(h + y) * pitch + x / 8] & bit != 0;
                    match (and, xor) {
                        (false, false) => Pixel::Paint([0, 0, 0, 255]),
                        (false, true) => Pixel::Paint([255, 255, 255, 255]),
                        (true, false) => Pixel::Paint([0; 4]),
                        (true, true) => Pixel::Invert,
                    }
                }
                COLOR => {
                    let [b, g, r, a] = bgra(bytes, y * pitch + x * 4);
                    Pixel::Paint([r, g, b, a])
                }
                _ => match bgra(bytes, y * pitch + x * 4) {
                    [b, g, r, 0] => Pixel::Paint([r, g, b, 255]),
                    [0, 0, 0, _] => Pixel::Paint([0; 4]),
                    _ => Pixel::Invert,
                },
            });
        }
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            rgba.extend(match pixels[y * w + x] {
                Pixel::Invert => [0, 0, 0, 255],
                Pixel::Paint(color) if color[3] == 0 && touches_inverted(&pixels, w, h, x, y) => {
                    [255; 4]
                }
                Pixel::Paint(color) => color,
            });
        }
    }
    let clamp = |value: i32, size: usize| value.clamp(0, size as i32 - 1) as u16;
    Ok(CursorImage::new(
        width as u16,
        rows as u16,
        clamp(hot.0, w),
        clamp(hot.1, h),
        rgba,
    ))
}

fn bgra(bytes: &[u8], at: usize) -> [u8; 4] {
    [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]
}

fn touches_inverted(pixels: &[Pixel], w: usize, h: usize, x: usize, y: usize) -> bool {
    (y.saturating_sub(1)..=(y + 1).min(h - 1)).any(|ny| {
        (x.saturating_sub(1)..=(x + 1).min(w - 1)).any(|nx| pixels[ny * w + nx] == Pixel::Invert)
    })
}

/// The pointer as the client last heard of it, and the current one.
#[derive(Default)]
pub(in crate::platform::windows) struct CursorShare {
    /// The client draws the pointer: the picture leaves it out.
    pub client_draws: bool,
    visible: bool,
    image: Option<CursorImage>,
    /// The last state reported: visible, available, shape.
    reported: Option<(bool, bool, u32)>,
    /// The shape whose image went with the last report.
    reported_image: Option<u32>,
    /// A shape DXGI sent that could not be read, logged once.
    failed: bool,
}

impl CursorShare {
    /// What DXGI said about the pointer with a frame: its visibility with a mouse update,
    /// its shape when that changed.
    pub(super) fn record(&mut self, visible: Option<bool>, shape: Option<RawShape<'_>>) {
        if let Some(visible) = visible {
            self.visible = visible;
        }
        let Some(shape) = shape else { return };
        match image(&shape) {
            Ok(image) => {
                self.image = Some(image);
                self.failed = false;
            }
            Err(error) => {
                if !self.failed {
                    tracing::warn!("Pointer shape for the client: {error:#}");
                }
                self.failed = true;
                self.image = None;
            }
        }
    }

    /// The change since the last report. `available`: the capture can leave the pointer
    /// out of the picture now.
    pub(super) fn take_update(&mut self, available: bool) -> Option<CursorUpdate> {
        let shape = self.image.as_ref().map_or(0, |image| image.id);
        let state = (self.visible && self.image.is_some(), available, shape);
        if self.reported == Some(state) {
            return None;
        }
        self.reported = Some(state);
        let image = (self.reported_image != Some(shape))
            .then(|| self.image.clone())
            .flatten();
        if image.is_some() {
            self.reported_image = Some(shape);
        } else if self.image.is_none() {
            // No shape now: none yet, or DXGI's could not be read. The protocol keeps only
            // the image of the latest shape, so the one reported before may be gone if
            // this update overtook it. The next shape, even that one, brings its image.
            self.reported_image = None;
        }
        Some(CursorUpdate {
            visible: state.0,
            available,
            shape,
            image,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(kind: u32, width: u32, height: u32, pitch: u32, bytes: &[u8]) -> RawShape<'_> {
        RawShape {
            kind,
            width,
            height,
            pitch,
            hot: (0, 0),
            bytes,
        }
    }

    fn pixel(image: &CursorImage, x: usize, y: usize) -> [u8; 4] {
        let at = (y * usize::from(image.width) + x) * 4;
        image.rgba[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn monochrome_masks_become_rgba_and_inverted_pixels_get_an_outline() {
        // 8×3: AND rows then XOR rows. Column 0 black, 1 white, 2..8 transparent,
        // and the middle row inverts column 4.
        let and = [0b0011_1111, 0b0011_1111, 0b0011_1111];
        let xor = [0b0100_0000, 0b0100_1000, 0b0100_0000];
        let bytes: Vec<u8> = and.into_iter().chain(xor).collect();
        let image = image(&raw(MONOCHROME, 8, 6, 1, &bytes)).unwrap();
        assert_eq!((image.width, image.height), (8, 3));
        assert_eq!(pixel(&image, 0, 0), [0, 0, 0, 255]);
        assert_eq!(pixel(&image, 1, 0), [255, 255, 255, 255]);
        assert_eq!(pixel(&image, 4, 1), [0, 0, 0, 255], "inverted");
        for (x, y) in [(3, 0), (5, 2), (3, 1), (5, 1)] {
            assert_eq!(pixel(&image, x, y), [255; 4], "outline at {x},{y}");
        }
        assert_eq!(pixel(&image, 7, 0), [0; 4]);
    }

    #[test]
    fn color_and_masked_color_keep_their_pixels() {
        let color = image(&raw(COLOR, 1, 1, 4, &[1, 2, 3, 128])).unwrap();
        assert_eq!(color.rgba, [3, 2, 1, 128]);
        // Masked: alpha 0 paints, alpha 255 with black is transparent, else inverts.
        let bytes = [1, 2, 3, 0, 0, 0, 0, 255, 9, 9, 9, 255];
        let masked = image(&raw(MASKED_COLOR, 3, 1, 12, &bytes)).unwrap();
        assert_eq!(pixel(&masked, 0, 0), [3, 2, 1, 255]);
        assert_eq!(pixel(&masked, 1, 0), [255; 4], "next to the inverted pixel");
        assert_eq!(pixel(&masked, 2, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn invalid_shapes_are_refused() {
        assert!(image(&raw(COLOR, 2, 1, 7, &[0; 8])).is_err(), "pitch");
        assert!(image(&raw(COLOR, 1, 2, 4, &[0; 4])).is_err(), "truncated");
        assert!(
            image(&raw(MONOCHROME, 8, 1, 1, &[0; 2])).is_err(),
            "half a mask"
        );
        assert!(image(&raw(3, 1, 1, 4, &[0; 4])).is_err(), "kind");
        assert!(
            image(&raw(COLOR, 257, 1, 1028, &[0; 1028])).is_err(),
            "size"
        );
    }

    #[test]
    fn hot_spot_stays_inside_the_shape() {
        let mut shape = raw(COLOR, 2, 2, 8, &[0; 16]);
        shape.hot = (5, -3);
        let image = image(&shape).unwrap();
        assert_eq!((image.hot_x, image.hot_y), (1, 0));
    }

    #[test]
    fn updates_carry_a_shape_once_and_only_on_change() {
        let mut share = CursorShare::default();
        assert_eq!(
            share.take_update(true),
            Some(CursorUpdate {
                visible: false,
                available: true,
                shape: 0,
                image: None
            }),
            "no shape yet: nothing to draw"
        );
        let arrow: [u8; 4] = [10, 20, 30, 255];
        share.record(Some(true), Some(raw(COLOR, 1, 1, 4, &arrow)));
        let first = share.take_update(true).unwrap();
        assert!(first.visible && first.image.as_ref().unwrap().id == first.shape);
        assert_eq!(share.take_update(true), None, "nothing changed");
        share.record(Some(false), None);
        let hidden = share.take_update(true).unwrap();
        assert!(!hidden.visible && hidden.image.is_none() && hidden.shape == first.shape);
        share.record(None, None);
        assert_eq!(
            share.take_update(true),
            None,
            "a shape-only report keeps visibility"
        );
        share.record(Some(true), Some(raw(COLOR, 1, 1, 4, &arrow)));
        let shown = share.take_update(false).unwrap();
        assert!(shown.visible && !shown.available && shown.image.is_none());
        share.record(None, Some(raw(COLOR, 1, 1, 4, &[1, 1, 1, 255])));
        assert!(share.take_update(false).unwrap().image.is_some());
        share.record(None, Some(raw(COLOR, 1, 1, 4, &arrow)));
        let back = share.take_update(false).unwrap();
        assert_eq!(back.shape, first.shape);
        assert!(
            back.image.is_some(),
            "every change of shape carries its image"
        );
    }

    #[test]
    fn a_shape_that_could_not_be_read_makes_the_next_one_carry_its_image() {
        let mut share = CursorShare::default();
        let arrow: [u8; 4] = [10, 20, 30, 255];
        share.record(Some(true), Some(raw(COLOR, 1, 1, 4, &arrow)));
        let first = share.take_update(true).unwrap();
        assert!(first.image.is_some());
        share.record(None, Some(raw(3, 1, 1, 4, &[0; 4])));
        let unreadable = share.take_update(true).unwrap();
        assert!(unreadable.shape == 0 && unreadable.image.is_none());
        share.record(None, Some(raw(COLOR, 1, 1, 4, &arrow)));
        let back = share.take_update(true).unwrap();
        assert_eq!(back.shape, first.shape);
        assert_eq!(
            back.image, first.image,
            "the same shape brings its image again"
        );
    }
}
