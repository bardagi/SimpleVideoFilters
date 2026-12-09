use anyhow::{Context, Result, bail, ensure};
use windows::{
    Win32::Graphics::{
        Direct3D11::ID3D11Texture2D,
        Dxgi::{Common::*, *},
        Gdi::HMONITOR,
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

pub struct Dda {
    duplication: IDXGIOutputDuplication,
    pub output: Output,
}

impl Dda {
    pub fn new(gpu: &Gpu, output: Output) -> Result<Self> {
        let duplication = unsafe {
            output
                .output
                .DuplicateOutput1(&gpu.device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM])
        }
        .context("Starting desktop duplication")?;
        Ok(Self {
            duplication,
            output,
        })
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
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        match unsafe {
            self.duplication
                .AcquireNextFrame(0, &mut info, &mut resource)
        } {
            Ok(()) => {}
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
            Err(error) => return Err(error).context("Acquiring desktop frame"),
        }
        let copied = (|| -> Result<()> {
            let texture: ID3D11Texture2D =
                resource.context("Desktop frame has no resource")?.cast()?;
            renderer.capture_region(gpu, &texture, region.source)
        })();
        let released = unsafe { self.duplication.ReleaseFrame() };
        copied?;
        released.context("Releasing desktop frame")?;
        Ok(true)
    }
}
