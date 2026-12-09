use std::slice;

use anyhow::{Context, Result, anyhow};
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{Direct3D::Fxc::D3DCompile, Direct3D::*, Direct3D11::*, Dxgi::IDXGIAdapter},
    },
    core::{PCSTR, s},
};

pub struct Gpu {
    pub device: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
}

impl Gpu {
    pub fn new(adapter: Option<&IDXGIAdapter>, driver: D3D_DRIVER_TYPE) -> Result<Self> {
        let mut device = None;
        let mut ctx = None;
        unsafe {
            D3D11CreateDevice(
                adapter,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
        }
        .context("Creating D3D11 device")?;
        Ok(Self {
            device: device.context("Missing D3D11 device")?,
            ctx: ctx.context("Missing D3D11 context")?,
        })
    }

    pub fn hardware(adapter: Option<&IDXGIAdapter>) -> Result<Self> {
        let driver = if adapter.is_some() {
            D3D_DRIVER_TYPE_UNKNOWN
        } else {
            D3D_DRIVER_TYPE_HARDWARE
        };
        Self::new(adapter, driver)
    }
}

pub fn compile(entry: PCSTR, profile: PCSTR) -> Result<Vec<u8>> {
    let source = include_bytes!("../../shaders/filter.hlsl");
    let mut bytecode = None;
    let mut diagnostic = None;
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("filter.hlsl"),
            None,
            None,
            entry,
            profile,
            0,
            0,
            &mut bytecode,
            Some(&mut diagnostic),
        )
    };
    if let Err(error) = result {
        let details = diagnostic.as_ref().map(|blob| {
            let bytes = unsafe {
                slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
            };
            String::from_utf8_lossy(bytes)
                .trim_end_matches('\0')
                .trim()
                .to_owned()
        });
        return Err(anyhow!(
            "Compiling filter.hlsl: {error} {}",
            details.unwrap_or_default()
        ));
    }
    let blob = bytecode.context("Missing shader bytecode")?;
    Ok(
        unsafe { slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
            .to_vec(),
    )
}
