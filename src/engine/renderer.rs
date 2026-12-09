use std::{mem::size_of, slice};

use anyhow::{Context, Result, ensure};
use windows::{
    Win32::Graphics::{
        Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
        Direct3D11::*,
        Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
    },
    core::s,
};

use super::{
    d3d::{Gpu, compile},
    tracker::Rect,
};
use crate::filters::FilterParams;

struct SourceTexture {
    texture: ID3D11Texture2D,
    view: Option<ID3D11ShaderResourceView>,
    size: [u32; 2],
}

pub fn texture_desc([width, height]: [u32; 2]) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        ..Default::default()
    }
}

pub struct Renderer {
    source: Option<SourceTexture>,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    constants: ID3D11Buffer,
    sampler: ID3D11SamplerState,
}

impl Renderer {
    pub fn new(gpu: &Gpu) -> Result<Self> {
        let vertex_code = compile(s!("vs_main"), s!("vs_5_0"))?;
        let pixel_code = compile(s!("ps_main"), s!("ps_5_0"))?;
        let (mut vertex, mut pixel, mut constants, mut sampler) = (None, None, None, None);
        unsafe {
            gpu.device
                .CreateVertexShader(&vertex_code, None, Some(&mut vertex))?;
            gpu.device
                .CreatePixelShader(&pixel_code, None, Some(&mut pixel))?;
            gpu.device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of::<FilterParams>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut constants),
            )?;
            gpu.device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MaxAnisotropy: 1,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
        }
        Ok(Self {
            source: None,
            vertex: vertex.context("Missing vertex shader")?,
            pixel: pixel.context("Missing pixel shader")?,
            constants: constants.context("Missing filter constants")?,
            sampler: sampler.context("Missing filter sampler")?,
        })
    }

    pub fn capture_region(
        &mut self,
        gpu: &Gpu,
        texture: &ID3D11Texture2D,
        rect: Rect,
    ) -> Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            texture.GetDesc(&mut desc);
        }
        ensure!(
            rect.left >= 0
                && rect.top >= 0
                && rect.right as u32 <= desc.Width
                && rect.bottom as u32 <= desc.Height
                && !rect.size().contains(&0),
            "Capture region extends beyond its source texture"
        );
        ensure!(
            desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM,
            "Capture source is not BGRA8"
        );
        let size = rect.size();
        if self
            .source
            .as_ref()
            .is_none_or(|source| source.size != size)
        {
            let mut desc = texture_desc(size);
            desc.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
            let (mut texture, mut view) = (None, None);
            unsafe {
                gpu.device
                    .CreateTexture2D(&desc, None, Some(&mut texture))?;
            }
            let texture = texture.context("Missing source texture")?;
            unsafe {
                gpu.device
                    .CreateShaderResourceView(&texture, None, Some(&mut view))?;
            }
            self.source = Some(SourceTexture {
                texture,
                view,
                size,
            });
        }
        let source = self.source.as_ref().context("Missing source texture")?;
        let region = D3D11_BOX {
            left: rect.left as u32,
            top: rect.top as u32,
            front: 0,
            right: rect.right as u32,
            bottom: rect.bottom as u32,
            back: 1,
        };
        unsafe {
            gpu.ctx
                .CopySubresourceRegion(&source.texture, 0, 0, 0, 0, texture, 0, Some(&region));
        }
        Ok(())
    }

    pub fn draw(
        &self,
        gpu: &Gpu,
        target: &[Option<ID3D11RenderTargetView>; 1],
        size: [u32; 2],
        mut params: FilterParams,
    ) -> Result<()> {
        let source = self
            .source
            .as_ref()
            .context("Waiting for first capture frame")?;
        params.output_size = size.map(|value| value as f32);
        params.source_size = source.size.map(|value| value as f32);
        unsafe {
            gpu.ctx.UpdateSubresource(
                &self.constants,
                0,
                None,
                bytemuck::bytes_of(&params).as_ptr().cast(),
                0,
                0,
            );
            gpu.ctx
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            gpu.ctx.VSSetShader(&self.vertex, None);
            gpu.ctx.PSSetShader(&self.pixel, None);
            gpu.ctx
                .PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            gpu.ctx
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            gpu.ctx
                .PSSetShaderResources(0, Some(slice::from_ref(&source.view)));
            gpu.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: params.output_size[0],
                Height: params.output_size[1],
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            gpu.ctx.OMSetRenderTargets(Some(target), None);
            gpu.ctx.Draw(3, 0);
            gpu.ctx.OMSetRenderTargets(None, None);
            gpu.ctx.PSSetShaderResources(0, Some(&[None]));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;

    #[test]
    fn warp_checks_filter_pixel_values() -> Result<()> {
        let gpu = Gpu::new(None, D3D_DRIVER_TYPE_WARP)?;
        let mut renderer = Renderer::new(&gpu)?;
        let pixels: [[u8; 4]; 16] =
            std::array::from_fn(|i| [20 + i as u8 * 11, 75 + i as u8 * 7, 190 - i as u8 * 9, 255]);
        let size = [4, 4];
        let mut input = None;
        let mut output = None;
        let mut staging = None;
        let mut view = None;
        unsafe {
            gpu.device.CreateTexture2D(
                &texture_desc(size),
                Some(&D3D11_SUBRESOURCE_DATA {
                    pSysMem: pixels.as_ptr().cast(),
                    SysMemPitch: 16,
                    SysMemSlicePitch: 0,
                }),
                Some(&mut input),
            )?;
            gpu.device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..texture_desc(size)
                },
                None,
                Some(&mut output),
            )?;
            gpu.device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..texture_desc(size)
                },
                None,
                Some(&mut staging),
            )?;
        }
        let input = input.context("WARP input texture missing")?;
        let output = output.context("WARP output texture missing")?;
        let staging = staging.context("WARP staging texture missing")?;
        unsafe {
            gpu.device
                .CreateRenderTargetView(&output, None, Some(&mut view))?;
        }
        let view = [view];
        renderer.capture_region(&gpu, &input, Rect::from_size(0, 0, size))?;

        let neutral = FilterParams::default();
        let cases = [
            ("neutral", neutral),
            (
                "grayscale",
                FilterParams {
                    grayscale: 1.0,
                    ..neutral
                },
            ),
            (
                "invert",
                FilterParams {
                    invert: 1.0,
                    ..neutral
                },
            ),
            (
                "sepia",
                FilterParams {
                    sepia: 1.0,
                    ..neutral
                },
            ),
        ];
        for (name, params) in cases {
            renderer.draw(&gpu, &view, size, params)?;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            let mut actual = [[0_u8; 4]; 16];
            unsafe {
                gpu.ctx.CopyResource(&staging, &output);
                gpu.ctx
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                for row in 0..4 {
                    let ptr = mapped
                        .pData
                        .cast::<[u8; 4]>()
                        .byte_add(row * mapped.RowPitch as usize);
                    actual[row * 4..row * 4 + 4].copy_from_slice(slice::from_raw_parts(ptr, 4));
                }
                gpu.ctx.Unmap(&staging, 0);
            }
            for (position, (actual, input)) in actual.iter().zip(pixels).enumerate() {
                let [b, g, r, _] = input.map(f32::from);
                let expected = match name {
                    "grayscale" => [0.2126 * r + 0.7152 * g + 0.0722 * b; 3],
                    "invert" => [255.0 - b, 255.0 - g, 255.0 - r],
                    "sepia" => [
                        0.272 * r + 0.534 * g + 0.131 * b,
                        0.349 * r + 0.686 * g + 0.168 * b,
                        0.393 * r + 0.769 * g + 0.189 * b,
                    ],
                    _ => [b, g, r],
                };
                for channel in 0..3 {
                    let expected = expected[channel].clamp(0.0, 255.0).round() as u8;
                    assert!(
                        actual[channel].abs_diff(expected) <= 1,
                        "{name} pixel {position}, channel {channel}: {actual:?}, expected channel {expected}"
                    );
                }
                assert_eq!(actual[3], 255);
            }
        }
        Ok(())
    }
}
