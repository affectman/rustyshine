use anyhow::{Context, Result, ensure};
use std::{
    marker::PhantomData,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Graphics::{
            Direct3D11::{ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D},
            Dxgi::{
                Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT},
                IDXGIDevice,
            },
            Gdi::HMONITOR,
        },
        System::{
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            WinRT::{
                Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
                Graphics::Capture::IGraphicsCaptureItemInterop,
                RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize,
            },
        },
    },
    core::{HRESULT, Interface, factory},
};

struct Apartment(PhantomData<Rc<()>>);

thread_local! {
    static APARTMENT: windows::core::Result<Apartment> = Apartment::new();
}

impl Apartment {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: The guard stays on this thread and balances every successful initialization.
        unsafe {
            match RoInitialize(RO_INIT_MULTITHREADED) {
                Err(error) if error.code() == RPC_E_CHANGED_MODE => {
                    RoInitialize(RO_INIT_SINGLETHREADED)?
                }
                result => result?,
            }
        };
        Ok(Self(PhantomData))
    }

    fn enter() -> windows::core::Result<()> {
        APARTMENT.with(|apartment| apartment.as_ref().map(|_| ()).map_err(Clone::clone))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Apartment is !Send and owns one successful initialization on this thread.
        unsafe { RoUninitialize() };
    }
}

pub(super) struct MonitorCapture {
    session: GraphicsCaptureSession,
    frames: Direct3D11CaptureFramePool,
    item: GraphicsCaptureItem,
    closed_token: i64,
    closed: Arc<AtomicBool>,
    qpc_frequency: i128,
    format: DXGI_FORMAT,
}

fn pool_format(format: DXGI_FORMAT) -> Result<DirectXPixelFormat> {
    match format {
        DXGI_FORMAT_B8G8R8A8_UNORM => Ok(DirectXPixelFormat::B8G8R8A8UIntNormalized),
        DXGI_FORMAT_R16G16B16A16_FLOAT => Ok(DirectXPixelFormat::R16G16B16A16Float),
        _ => anyhow::bail!("Unsupported Windows Graphics Capture surface format"),
    }
}

impl MonitorCapture {
    pub(super) fn open(
        monitor: HMONITOR,
        device: &ID3D11Device,
        format: DXGI_FORMAT,
    ) -> Result<Self> {
        let pixel_format = pool_format(format)?;
        Apartment::enter()?;
        ensure!(
            GraphicsCaptureSession::IsSupported()?,
            "Windows Graphics Capture unavailable"
        );
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        // SAFETY: monitor comes from the selected active IDXGIOutput; the requested interface
        // type matches the class metadata.
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor)? };
        let dxgi: IDXGIDevice = device.cast()?;
        // SAFETY: The initialized D3D11 device supports IDXGIDevice and is shared by the frame pool.
        let graphics: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        // SAFETY: The device is initialized and always has an immediate context.
        let threading: ID3D11Multithread = unsafe { device.GetImmediateContext()? }.cast()?;
        // SAFETY: The frame pool uses the D3D11 device on another thread, so enable serialization.
        let protected = unsafe {
            let _previous = threading.SetMultithreadProtected(true);
            threading.GetMultithreadProtected().as_bool()
        };
        ensure!(protected, "D3D11 multithread protection is unavailable");
        let frames = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &graphics,
            pixel_format,
            2,
            item.Size()?,
        )?;
        let session = frames.CreateCaptureSession(&item)?;
        let mut frequency = 0;
        // SAFETY: The output points to an initialized i64.
        unsafe { QueryPerformanceFrequency(&mut frequency)? };
        ensure!(
            frequency > 0,
            "Windows Graphics Capture needs a performance counter"
        );
        let closed = Arc::new(AtomicBool::new(false));
        let closed_flag = Arc::clone(&closed);
        let closed_token = item.Closed(&TypedEventHandler::new(move |_, _| {
            closed_flag.store(true, Ordering::Release);
            Ok(())
        }))?;
        let capture = Self {
            session,
            frames,
            item,
            closed_token,
            closed,
            qpc_frequency: i128::from(frequency),
            format,
        };
        // Keep the system's capture indicator and its protected-content restrictions.
        capture.session.StartCapture()?;
        Ok(capture)
    }

    pub(super) fn copy_frame(
        &self,
        context: &ID3D11DeviceContext,
        target: &ID3D11Texture2D,
    ) -> Result<Option<Instant>> {
        // The agile WinRT objects move to the video worker after opening on the caller thread.
        Apartment::enter()?;
        ensure!(
            !self.closed.load(Ordering::Acquire),
            "Windows Graphics Capture monitor closed"
        );
        let Some(mut frame) = self.next_frame()? else {
            return Ok(None);
        };
        // Drop the older of the two pool buffers when both are ready.
        if let Some(newer) = self.next_frame()? {
            frame.Close()?;
            frame = newer;
        }
        let captured = i128::from(frame.SystemRelativeTime()?.Duration);
        let mut counter = 0;
        let now = Instant::now();
        // SAFETY: The output points to an initialized i64.
        unsafe { QueryPerformanceCounter(&mut counter)? };
        let elapsed = i128::from(counter) * 10_000_000 / self.qpc_frequency - captured;
        let captured_at = u64::try_from(elapsed * 100)
            .ok()
            .and_then(|ns| now.checked_sub(Duration::from_nanos(ns)))
            .unwrap_or(now);
        let size = frame.ContentSize()?;
        let surface: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        // SAFETY: The capture pool was created on our D3D11 device and returns a D3D11 surface.
        let source: ID3D11Texture2D = unsafe { surface.GetInterface()? };
        let (mut src, mut dst) = (Default::default(), Default::default());
        // SAFETY: Both descriptors are initialized output buffers.
        unsafe {
            source.GetDesc(&mut src);
            target.GetDesc(&mut dst);
        }
        ensure!(
            src.Format == self.format
                && (src.Format, src.Width, src.Height) == (dst.Format, dst.Width, dst.Height)
                && (u32::try_from(size.Width)?, u32::try_from(size.Height)?)
                    == (dst.Width, dst.Height),
            "Windows Graphics Capture format or size changed"
        );
        // SAFETY: Source and target use the same D3D11 device, format and dimensions.
        unsafe { context.CopyResource(target, &source) };
        frame.Close()?;
        Ok(Some(captured_at))
    }

    fn next_frame(&self) -> Result<Option<Direct3D11CaptureFrame>> {
        match self.frames.TryGetNextFrame() {
            Ok(frame) => Ok(Some(frame)),
            // The windows crate maps S_OK with a null frame to Error::empty().
            Err(error) if error.code() == HRESULT(0) => Ok(None),
            Err(error) => Err(error).context("Windows Graphics Capture frame"),
        }
    }
}

impl Drop for MonitorCapture {
    fn drop(&mut self) {
        if let Err(error) = Apartment::enter() {
            tracing::debug!(%error, "Initializing WinRT to close capture");
        }
        for result in [
            self.item.RemoveClosed(self.closed_token),
            self.session.Close(),
            self.frames.Close(),
        ] {
            if let Err(error) = result {
                tracing::debug!(%error, "Closing Windows Graphics Capture");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_pool_and_copy_use_the_same_sdr_or_hdr_format() -> Result<()> {
        assert_eq!(
            pool_format(DXGI_FORMAT_B8G8R8A8_UNORM)?,
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        );
        assert_eq!(
            pool_format(DXGI_FORMAT_R16G16B16A16_FLOAT)?,
            DirectXPixelFormat::R16G16B16A16Float
        );
        assert!(pool_format(windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12).is_err());
        Ok(())
    }
}
