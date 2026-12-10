use anyhow::{Result, ensure};
use arboard::{Clipboard, ImageData};
use aws_lc_rs::digest::{Context, Digest, SHA256};
use image::{DynamicImage, ExtendedColorType, ImageEncoder, ImageFormat, ImageReader, Limits};
use rustyshine_protocol::clipboard::{ClipboardUpload, PNG_LIMIT};
use std::{
    borrow::Cow,
    io::{self, Cursor, Write},
    sync::{Arc, Mutex},
};

const PIXELS_BYTES: usize = 32 * 1024 * 1024 * 4;
const MAX_AXIS: usize = 8192;

#[derive(Default)]
pub(super) struct ImageClipboard(Mutex<Option<Digest>>);

impl ImageClipboard {
    pub(super) fn read(&self) -> Result<Option<Vec<u8>>> {
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let pixels = match Clipboard::new()?.get_image() {
            Ok(pixels) => pixels,
            Err(arboard::Error::ContentNotAvailable) => {
                *last = None;
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        let digest = pixel_digest(pixels.width, pixels.height, &pixels.bytes)?;
        if last
            .as_ref()
            .is_some_and(|last| last.as_ref() == digest.as_ref())
        {
            return Ok(None);
        }
        let mut output = Bounded::new(PNG_LIMIT.try_into()?);
        image::codecs::png::PngEncoder::new(&mut output).write_image(
            &pixels.bytes,
            pixels.width.try_into()?,
            pixels.height.try_into()?,
            ExtendedColorType::Rgba8,
        )?;
        *last = Some(digest);
        Ok(Some(output.bytes))
    }

    fn write(&self, pixels: image::RgbaImage, check: &dyn Fn() -> Result<()>) -> Result<()> {
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (width, height) = (pixels.width() as usize, pixels.height() as usize);
        let digest = pixel_digest(width, height, &pixels)?;
        let mut clipboard = Clipboard::new()?;
        check()?;
        if last
            .as_ref()
            .is_some_and(|prior| prior.as_ref() == digest.as_ref())
            && let Ok(current) = clipboard.get_image()
            && pixel_digest(current.width, current.height, &current.bytes)
                .is_ok_and(|current| current.as_ref() == digest.as_ref())
        {
            return Ok(());
        }
        check()?;
        clipboard.set_image(ImageData {
            width,
            height,
            bytes: Cow::Owned(pixels.into_raw()),
        })?;
        *last = Some(digest);
        Ok(())
    }
}

fn pixel_digest(width: usize, height: usize, pixels: &[u8]) -> Result<Digest> {
    ensure!(
        (1..=MAX_AXIS).contains(&width)
            && (1..=MAX_AXIS).contains(&height)
            && pixels.len() <= PIXELS_BYTES
            && width
                .checked_mul(height)
                .and_then(|area| area.checked_mul(4))
                == Some(pixels.len()),
        "The image exceeds the limit"
    );
    let mut digest = Context::new(&SHA256);
    digest.update(&(width as u64).to_le_bytes());
    digest.update(&(height as u64).to_le_bytes());
    digest.update(pixels);
    Ok(digest.finish())
}

fn decode(bytes: &[u8]) -> Result<image::RgbaImage> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_alloc = Some(PIXELS_BYTES as u64);
    limits.max_image_width = Some(MAX_AXIS as u32);
    limits.max_image_height = Some(MAX_AXIS as u32);
    reader.limits(limits);
    let decoder = reader.into_decoder()?;
    use image::ImageDecoder;
    let (width, height) = decoder.dimensions();
    ensure!(
        u64::from(width) * u64::from(height) * 4 <= PIXELS_BYTES as u64,
        "The image exceeds the limit"
    );
    // Limit decoder allocations and the normalized RGBA output independently.
    let decoded = DynamicImage::from_decoder(decoder)?;
    Ok(decoded.into_rgba8())
}

struct Bounded {
    bytes: Vec<u8>,
    limit: usize,
}

impl Bounded {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }
}

impl Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.bytes.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "PNG exceeds limit",
            ));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) struct Upload {
    clipboard: Arc<ImageClipboard>,
    body: Bounded,
}

impl Upload {
    pub(super) fn new(clipboard: Arc<ImageClipboard>, size: u64) -> Result<Self> {
        ensure!(size <= PNG_LIMIT, "PNG exceeds limit");
        Ok(Self {
            clipboard,
            body: Bounded::new(size.try_into()?),
        })
    }
}

impl Write for Upload {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.body.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.body.flush()
    }
}

impl ClipboardUpload for Upload {
    fn commit(self: Box<Self>, check_active: &dyn Fn() -> Result<()>) -> Result<()> {
        ensure!(self.body.bytes.len() == self.body.limit, "Incomplete PNG");
        check_active()?;
        let pixels = decode(&self.body.bytes)?;
        self.clipboard.write(pixels, check_active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_png_and_normalizes_digest() -> Result<()> {
        let rgba = [0, 127, 255, 128];
        let mut encoded = Vec::new();
        image::codecs::png::PngEncoder::new(&mut encoded).write_image(
            &rgba,
            1,
            1,
            ExtendedColorType::Rgba8,
        )?;
        let decoded = decode(&encoded)?;
        assert_eq!(decoded.as_raw(), &rgba);
        assert_eq!(
            pixel_digest(1, 1, decoded.as_raw())?.as_ref(),
            pixel_digest(1, 1, &rgba)?.as_ref()
        );
        assert!(decode(&encoded[..20]).is_err());
        let mut buffer = Bounded::new(2);
        assert!(buffer.write_all(&[0, 1, 2]).is_err());
        assert!(buffer.bytes.is_empty());
        Ok(())
    }
}
