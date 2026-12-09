use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use windows::{
    Foundation::{Metadata::ApiInformation, TypedEventHandler},
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus,
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, S_OK},
        Graphics::{
            Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Multithread, ID3D11Texture2D},
            Dxgi::IDXGIDevice,
        },
        System::{
            Threading::{CreateEventW, SetEvent},
            WinRT::{
                Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
                Graphics::Capture::IGraphicsCaptureItemInterop,
            },
        },
    },
    core::{Interface, factory, h},
};
use windows_future::{AsyncStatus, IAsyncOperation};

use super::{FrameSource, Region};
use crate::engine::{
    d3d::Gpu,
    renderer::Renderer,
    tracker::{Geometry, Rect},
};

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;

pub fn has_border_control() -> bool {
    has_capture_property(h!("IsBorderRequired"))
}

fn has_capture_property(name: &windows::core::HSTRING) -> bool {
    ApiInformation::IsPropertyPresent(h!("Windows.Graphics.Capture.GraphicsCaptureSession"), name)
        .unwrap_or(false)
}

struct FrameEvent(isize);

impl FrameEvent {
    fn handle(&self) -> HANDLE {
        HANDLE(self.0 as *mut _)
    }
}

impl Drop for FrameEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle());
        }
    }
}

struct Frame(Direct3D11CaptureFrame);

impl Drop for Frame {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

pub struct Wgc {
    device: IDirect3DDevice,
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    token: i64,
    event: Arc<FrameEvent>,
    pool_size: SizeInt32,
    border_access: Option<IAsyncOperation<AppCapabilityAccessStatus>>,
    /// The window area in the renderer's source texture, if it came from this capture.
    copied: Option<Rect>,
}

impl Wgc {
    pub fn new(gpu: &Gpu, target: HWND) -> Result<Self> {
        ensure!(
            GraphicsCaptureSession::IsSupported().context("Checking Window Capture support")?,
            "Windows Graphics Capture is unavailable"
        );
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .context("Loading window capture interop")?;
        let item: GraphicsCaptureItem =
            unsafe { interop.CreateForWindow(target) }.context("Creating window capture item")?;
        let pool_size = item.Size().context("Reading capture item dimensions")?;
        ensure!(
            pool_size.Width > 0 && pool_size.Height > 0,
            "Window capture item has no area"
        );
        let dxgi: IDXGIDevice = gpu.device.cast()?;
        let multithread: ID3D11Multithread =
            gpu.ctx.cast().context("Enabling D3D11 thread protection")?;
        unsafe {
            let _ = multithread.SetMultithreadProtected(true);
        }
        let device: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .context("Creating Windows Runtime D3D11 device")?
            .cast()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, FORMAT, 2, pool_size)
            .context("Creating window capture frame pool")?;
        let session = pool
            .CreateCaptureSession(&item)
            .context("Creating window capture session")?;
        if has_capture_property(h!("IsCursorCaptureEnabled")) {
            session.SetIsCursorCaptureEnabled(false)?;
        }
        let border_access = if has_border_control() {
            match GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless) {
                Ok(operation) => Some(operation),
                Err(error) => {
                    log::info!("Window capture border permission unavailable: {error}");
                    None
                }
            }
        } else {
            None
        };
        let event = Arc::new(FrameEvent(
            unsafe { CreateEventW(None, false, false, None) }?.0 as isize,
        ));
        let signal = event.clone();
        let token = pool.FrameArrived(&TypedEventHandler::new(move |_, _| unsafe {
            SetEvent(signal.handle())
        }))?;
        let mut capture = Self {
            device,
            session,
            pool,
            token,
            event,
            pool_size,
            border_access,
            copied: None,
        };
        capture.update_border_permission();
        capture
            .session
            .StartCapture()
            .context("Starting window capture")?;
        Ok(capture)
    }

    fn update_border_permission(&mut self) {
        let Some(access) = &self.border_access else {
            return;
        };
        if access
            .Status()
            .is_ok_and(|status| status == AsyncStatus::Started)
        {
            return;
        }
        if access
            .GetResults()
            .is_ok_and(|status| status == AppCapabilityAccessStatus::Allowed)
        {
            if let Err(error) = self.session.SetIsBorderRequired(false) {
                log::info!("Could not disable window capture border: {error}");
            }
        } else {
            log::info!("Windows retained its window capture border");
        }
        self.border_access = None;
    }
}

impl FrameSource for Wgc {
    fn region(&self, geometry: Geometry) -> Option<Region> {
        Some(Region {
            screen: geometry.area,
            source: geometry.area.relative_to(geometry.frame),
        })
    }

    fn poll(&mut self, gpu: &Gpu, renderer: &mut Renderer, region: Region) -> Result<bool> {
        self.update_border_permission();
        let mut newest = None;
        // The pool has two buffers. Release superseded frames immediately.
        for _ in 0..2 {
            match self.pool.TryGetNextFrame() {
                Ok(frame) => newest = Some(Frame(frame)),
                // windows-core 0.101 represents a successful null WinRT interface as Error::empty().
                Err(error) if error.code() == S_OK => break,
                Err(error) => return Err(error).context("Reading window capture frame"),
            }
        }
        let Some(frame) = newest else {
            return Ok(false);
        };
        let size = frame.0.ContentSize()?;
        if size.Width <= 0 || size.Height <= 0 {
            return Ok(false);
        }
        if size != self.pool_size {
            drop(frame);
            self.pool
                .Recreate(&self.device, FORMAT, 2, size)
                .context("Resizing window capture pool")?;
            self.pool_size = size;
            return Ok(false);
        }
        let surface: IDirect3DDxgiInterfaceAccess = frame.0.Surface()?.cast()?;
        let texture: ID3D11Texture2D = unsafe { surface.GetInterface() }?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            texture.GetDesc(&mut desc);
        }
        // During a resize, WGC can report the new content size on an older allocation.
        let bounds = Rect::from_size(
            0,
            0,
            [
                (size.Width as u32).min(desc.Width),
                (size.Height as u32).min(desc.Height),
            ],
        );
        let Some(crop) = region.source.intersect(bounds) else {
            return Ok(false);
        };
        let changed = if self.copied == Some(region.source) {
            // Windows 10 delivers frames at the display rate even when the window has not changed.
            renderer.capture_changed_region(gpu, &texture, crop)?
        } else {
            renderer.capture_region(gpu, &texture, crop)?;
            true
        };
        self.copied = Some(region.source);
        Ok(changed)
    }

    fn event(&self) -> Option<HANDLE> {
        Some(self.event.handle())
    }
}

impl Drop for Wgc {
    fn drop(&mut self) {
        let _ = self.pool.RemoveFrameArrived(self.token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
