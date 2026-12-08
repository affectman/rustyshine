#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use anyhow::{Context, Result, ensure};
use windows::Win32::{
    Foundation::RECT,
    Graphics::{
        Direct3D11::{ID3D11DeviceContext, ID3D11Texture2D},
        Gdi::*,
    },
    UI::WindowsAndMessaging::*,
};

pub(in crate::platform::windows) fn primary_bounds() -> Result<RECT> {
    let right = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let bottom = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    ensure!(
        right > 0 && bottom > 0,
        "Windows does not report the size of the sign-in screen"
    );
    Ok(RECT {
        left: 0,
        top: 0,
        right,
        bottom,
    })
}

enum DisplayDc {
    Monitor(HDC),
    Desktop(HDC),
}
impl Drop for DisplayDc {
    fn drop(&mut self) {
        unsafe {
            match *self {
                Self::Monitor(dc) => {
                    let _ = DeleteDC(dc);
                }
                Self::Desktop(dc) => {
                    ReleaseDC(None, dc);
                }
            }
        }
    }
}

fn draw_cursor(dc: HDC, rect: RECT) {
    let mut cursor = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    let mut icon = ICONINFO::default();
    unsafe {
        if GetCursorInfo(&mut cursor).is_err()
            || cursor.flags != CURSOR_SHOWING
            || GetIconInfo(HICON(cursor.hCursor.0), &mut icon).is_err()
        {
            return;
        }
        let _ = DrawIconEx(
            dc,
            cursor.ptScreenPos.x - rect.left - icon.xHotspot as i32,
            cursor.ptScreenPos.y - rect.top - icon.yHotspot as i32,
            HICON(cursor.hCursor.0),
            0,
            0,
            0,
            None,
            DI_NORMAL,
        );
        if !icon.hbmColor.is_invalid() {
            let _ = DeleteObject(icon.hbmColor.into());
        }
        if !icon.hbmMask.is_invalid() {
            let _ = DeleteObject(icon.hbmMask.into());
        }
    }
}

pub(in crate::platform::windows) struct DesktopFrames {
    bitmap: HBITMAP,
    bits: std::ptr::NonNull<u8>,
    stride: u32,
    length: usize,
    previous: Vec<u8>,
}
// The DIB is owned exclusively, deselected and flushed before each call returns.
// Only its owner reads the pixels or selects it into a temporary DC.
unsafe impl Send for DesktopFrames {}
impl Drop for DesktopFrames {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}
impl DesktopFrames {
    pub(in crate::platform::windows) fn new(width: u32, height: u32) -> Result<Self> {
        let stride = width.checked_mul(4).context("GDI stride")?;
        let length = (stride as usize)
            .checked_mul(height as usize)
            .context("GDI frame size")?;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width.try_into()?,
                biHeight: -i32::try_from(height)?,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) }?;
        let Some(bits) = std::ptr::NonNull::new(bits.cast()) else {
            unsafe {
                let _ = DeleteObject(bitmap.into());
            }
            anyhow::bail!("GDI bitmap has no pixel buffer");
        };
        Ok(Self {
            bitmap,
            bits,
            stride,
            length,
            previous: Vec::new(),
        })
    }
    pub(in crate::platform::windows) fn capture(
        &mut self,
        rect: RECT,
        name: Option<&str>,
        texture: &ID3D11Texture2D,
        context: &ID3D11DeviceContext,
    ) -> Result<bool> {
        super::service::check_capture_desktop()?;
        unsafe {
            let dc = if let Some(name) = name {
                let device = windows::core::HSTRING::from(name);
                let dc = CreateDCW(windows::core::w!("DISPLAY"), &device, None, None);
                ensure!(!dc.is_invalid(), "GDI display DC unavailable");
                DisplayDc::Monitor(dc)
            } else {
                let dc = GetDC(None);
                ensure!(!dc.is_invalid(), "GDI login desktop DC unavailable");
                DisplayDc::Desktop(dc)
            };
            let screen = match dc {
                DisplayDc::Monitor(dc) | DisplayDc::Desktop(dc) => dc,
            };
            if GetDeviceCaps(Some(screen), HORZRES) != rect.right - rect.left
                || GetDeviceCaps(Some(screen), VERTRES) != rect.bottom - rect.top
            {
                anyhow::bail!("The size of the selected display changed");
            }
            let target = CreateCompatibleDC(Some(screen));
            if target.is_invalid() {
                anyhow::bail!("GDI memory DC unavailable");
            }
            let old = SelectObject(target, self.bitmap.into());
            let copied = if old.is_invalid() {
                Err(windows::core::Error::from_thread())
            } else {
                let copied = BitBlt(
                    target,
                    0,
                    0,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    Some(screen),
                    0,
                    0,
                    SRCCOPY | CAPTUREBLT,
                );
                if copied.is_ok() {
                    draw_cursor(target, rect);
                }
                let flushed = GdiFlush();
                SelectObject(target, old);
                copied.and_then(|()| flushed.ok())
            };
            let _ = DeleteDC(target);
            copied.context("GDI desktop capture")?;
            let pixels = std::slice::from_raw_parts(self.bits.as_ptr(), self.length);
            if self.previous == pixels {
                return Ok(false);
            }
            context.UpdateSubresource(texture, 0, None, self.bits.as_ptr().cast(), self.stride, 0);
            self.previous.clear();
            self.previous.extend_from_slice(pixels);
        }
        Ok(true)
    }
}
