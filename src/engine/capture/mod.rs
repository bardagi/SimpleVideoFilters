pub mod dda;
pub mod wgc;

use anyhow::Result;
use windows::Win32::Foundation::HANDLE;

use super::{
    d3d::Gpu,
    renderer::Renderer,
    tracker::{Geometry, Rect},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub screen: Rect,
    pub source: Rect,
}

pub trait FrameSource {
    fn region(&self, geometry: Geometry) -> Option<Region>;

    fn poll(&mut self, gpu: &Gpu, renderer: &mut Renderer, region: Region) -> Result<bool>;

    fn event(&self) -> Option<HANDLE> {
        None
    }
}
