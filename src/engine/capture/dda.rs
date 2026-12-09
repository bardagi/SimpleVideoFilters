use std::mem::{size_of, size_of_val};

use anyhow::{Context, Result, bail, ensure};
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct3D11::ID3D11Texture2D,
            Dxgi::{Common::*, *},
            Gdi::HMONITOR,
        },
    },
    core::Interface,
};

use super::{FrameSource, Region};
use crate::engine::{
    d3d::Gpu,
    renderer::Renderer,
    tracker::{Geometry, Rect},
};

pub struct Output {
    pub adapter: IDXGIAdapter1,
    output: IDXGIOutput5,
    bounds: Rect,
    pub monitor: HMONITOR,
}

impl Output {
    pub fn find(monitor: HMONITOR) -> Result<Self> {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }?;
        for adapter_index in 0.. {
            let adapter = match unsafe { factory.EnumAdapters1(adapter_index) } {
                Ok(value) => value,
                Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(error) => return Err(error).context("Enumerating graphics adapters"),
            };
            for output_index in 0.. {
                let output = match unsafe { adapter.EnumOutputs(output_index) } {
                    Ok(value) => value,
                    Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(error) => return Err(error).context("Enumerating display outputs"),
                };
                let desc = unsafe { output.GetDesc() }?;
                if desc.Monitor != monitor || !desc.AttachedToDesktop.as_bool() {
                    continue;
                }
                ensure!(
                    desc.Rotation == DXGI_MODE_ROTATION_IDENTITY,
                    "Desktop Duplication requires a non-rotated display"
                );
                return Ok(Self {
                    adapter,
                    output: output.cast()?,
                    bounds: desc.DesktopCoordinates.into(),
                    monitor,
                });
            }
        }
        bail!("Desktop Duplication could not find the target monitor")
    }
}

struct Frame {
    info: DXGI_OUTDUPL_FRAME_INFO,
    resource: Option<IDXGIResource>,
}

pub struct Dda {
    // Declared before the duplication so a held frame is dropped first.
    held: Option<Frame>,
    duplication: Option<IDXGIOutputDuplication>,
    pub output: Output,
    /// A new duplication delivers blank pointer-only frames until its first desktop image.
    has_image: bool,
    /// The output area in the renderer's source texture, if it came from this duplication.
    copied: Option<Rect>,
    moves: Vec<DXGI_OUTDUPL_MOVE_RECT>,
    dirty: Vec<RECT>,
}

impl Dda {
    pub fn new(gpu: &Gpu, output: Output) -> Result<Self> {
        let mut dda = Self {
            held: None,
            duplication: None,
            output,
            has_image: false,
            copied: None,
            moves: Vec::new(),
            dirty: Vec::new(),
        };
        dda.restart(gpu)?;
        Ok(dda)
    }

    /// Starts a new duplication. Its first image contains the whole output, even if the desktop is static.
    pub fn restart(&mut self, gpu: &Gpu) -> Result<()> {
        // Windows allows one duplication per output in a process, so release the current one first.
        self.held = None;
        self.duplication = None;
        self.has_image = false;
        self.copied = None;
        self.duplication = Some(
            unsafe {
                self.output
                    .output
                    .DuplicateOutput1(&gpu.device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM])
            }
            .context("Starting desktop duplication")?,
        );
        Ok(())
    }

    fn duplication(&self) -> Result<&IDXGIOutputDuplication> {
        self.duplication
            .as_ref()
            .context("Desktop duplication stopped")
    }

    /// Holds the next frame if one arrives within `timeout` milliseconds.
    fn acquire(&mut self, timeout: u32) -> Result<()> {
        if self.held.is_some() {
            return Ok(());
        }
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        match unsafe {
            self.duplication()?
                .AcquireNextFrame(timeout, &mut info, &mut resource)
        } {
            Ok(()) => {
                self.held = Some(Frame { info, resource });
                Ok(())
            }
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => Ok(()),
            Err(error) => Err(error).context("Acquiring desktop frame"),
        }
    }

    /// Blocks until the output updates or `timeout` milliseconds pass, and keeps the frame for the next poll.
    /// Returns false without waiting if a frame is already held or the duplication failed.
    pub fn wait(&mut self, timeout: u32) -> bool {
        if self.held.is_some() {
            return false;
        }
        // The next poll reports a failure again; DXGI keeps a lost duplication invalid.
        self.acquire(timeout).is_ok()
    }

    /// Whether the frame's metadata shows a change inside `area`.
    fn touches(&mut self, info: &DXGI_OUTDUPL_FRAME_INFO, area: Rect) -> bool {
        if info.LastPresentTime == 0 {
            // Only the pointer moved.
            return false;
        }
        let size = info.TotalMetadataBufferSize as usize;
        let Some(duplication) = &self.duplication else {
            return true;
        };
        if size == 0 {
            return true;
        }
        let mut used = 0;
        self.moves.resize(
            size.div_ceil(size_of::<DXGI_OUTDUPL_MOVE_RECT>()),
            Default::default(),
        );
        if unsafe {
            duplication.GetFrameMoveRects(
                size_of_val(self.moves.as_slice()) as u32,
                self.moves.as_mut_ptr(),
                &mut used,
            )
        }
        .is_err()
        {
            return true;
        }
        let moves = &self.moves[..used as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>()];
        if moves
            .iter()
            .any(|moved| Rect::from(moved.DestinationRect).intersect(area).is_some())
        {
            return true;
        }
        self.dirty
            .resize(size.div_ceil(size_of::<RECT>()), RECT::default());
        if unsafe {
            duplication.GetFrameDirtyRects(
                size_of_val(self.dirty.as_slice()) as u32,
                self.dirty.as_mut_ptr(),
                &mut used,
            )
        }
        .is_err()
        {
            return true;
        }
        self.dirty[..used as usize / size_of::<RECT>()]
            .iter()
            .any(|&dirty| Rect::from(dirty).intersect(area).is_some())
    }

    fn copy(
        &mut self,
        gpu: &Gpu,
        renderer: &mut Renderer,
        area: Rect,
        frame: Frame,
    ) -> Result<bool> {
        self.has_image |= frame.info.LastPresentTime != 0;
        if !self.has_image {
            return Ok(false);
        }
        let moved = self.copied != Some(area);
        if !moved && !self.touches(&frame.info, area) {
            return Ok(false);
        }
        let texture: ID3D11Texture2D = frame
            .resource
            .context("Desktop frame has no resource")?
            .cast()?;
        let changed = if moved {
            renderer.capture_region(gpu, &texture, area)?;
            true
        } else {
            // Presenting the overlay marks the area under it as changed, even though it is excluded from capture.
            renderer.capture_changed_region(gpu, &texture, area)?
        };
        self.copied = Some(area);
        Ok(changed)
    }
}

impl FrameSource for Dda {
    fn region(&self, geometry: Geometry) -> Option<Region> {
        self.output
            .bounds
            .intersect(geometry.area)
            .map(|screen| Region {
                screen,
                source: screen.relative_to(self.output.bounds),
            })
    }

    fn poll(&mut self, gpu: &Gpu, renderer: &mut Renderer, region: Region) -> Result<bool> {
        self.acquire(0)?;
        let Some(frame) = self.held.take() else {
            return Ok(false);
        };
        let copied = self.copy(gpu, renderer, region.source, frame);
        let released = unsafe { self.duplication()?.ReleaseFrame() };
        let copied = copied?;
        released.context("Releasing desktop frame")?;
        Ok(copied)
    }
}
