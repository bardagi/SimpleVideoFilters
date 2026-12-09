use std::{mem::size_of, ptr, slice};

use anyhow::{Context, Result, ensure};
use windows::Win32::Graphics::{
    Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
    Direct3D11::*,
    Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32_UINT, DXGI_SAMPLE_DESC},
};

use super::{
    d3d::{Gpu, shaders},
    tracker::Rect,
};
use crate::filters::FilterParams;

struct SourceTexture {
    texture: ID3D11Texture2D,
    view: Option<ID3D11ShaderResourceView>,
    size: [u32; 2],
}

impl SourceTexture {
    fn new(gpu: &Gpu, size: [u32; 2]) -> Result<Self> {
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
        Ok(Self {
            texture,
            view,
            size,
        })
    }

    fn copy(&self, gpu: &Gpu, texture: &ID3D11Texture2D, rect: Rect) {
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
                .CopySubresourceRegion(&self.texture, 0, 0, 0, 0, texture, 0, Some(&region));
        }
    }
}

fn check_region(texture: &ID3D11Texture2D, rect: Rect) -> Result<()> {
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
    Ok(())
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
    spare: Option<SourceTexture>,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    constants: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    compare: ID3D11ComputeShader,
    difference: ID3D11Buffer,
    difference_view: Option<ID3D11UnorderedAccessView>,
    readback: ID3D11Buffer,
}

impl Renderer {
    pub fn new(gpu: &Gpu) -> Result<Self> {
        let code = shaders()?;
        let (mut vertex, mut pixel, mut constants, mut sampler) = (None, None, None, None);
        let (mut compare, mut difference, mut difference_view, mut readback) =
            (None, None, None, None);
        unsafe {
            gpu.device
                .CreateVertexShader(&code.vertex, None, Some(&mut vertex))?;
            gpu.device
                .CreatePixelShader(&code.pixel, None, Some(&mut pixel))?;
            gpu.device
                .CreateComputeShader(&code.compare, None, Some(&mut compare))?;
            let flag = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<u32>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
                ..Default::default()
            };
            gpu.device
                .CreateBuffer(&flag, None, Some(&mut difference))?;
            gpu.device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..flag
                },
                None,
                Some(&mut readback),
            )?;
            gpu.device.CreateUnorderedAccessView(
                difference.as_ref().context("Missing comparison buffer")?,
                Some(&D3D11_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_UINT,
                    ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
                    Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Buffer: D3D11_BUFFER_UAV {
                            FirstElement: 0,
                            NumElements: 1,
                            Flags: 0,
                        },
                    },
                }),
                Some(&mut difference_view),
            )?;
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
            spare: None,
            vertex: vertex.context("Missing vertex shader")?,
            pixel: pixel.context("Missing pixel shader")?,
            constants: constants.context("Missing filter constants")?,
            sampler: sampler.context("Missing filter sampler")?,
            compare: compare.context("Missing comparison shader")?,
            difference: difference.context("Missing comparison buffer")?,
            difference_view,
            readback: readback.context("Missing comparison readback")?,
        })
    }

    pub fn capture_region(
        &mut self,
        gpu: &Gpu,
        texture: &ID3D11Texture2D,
        rect: Rect,
    ) -> Result<()> {
        check_region(texture, rect)?;
        let size = rect.size();
        if self
            .source
            .as_ref()
            .is_none_or(|source| source.size != size)
        {
            self.source = Some(SourceTexture::new(gpu, size)?);
        }
        self.source
            .as_ref()
            .context("Missing source texture")?
            .copy(gpu, texture, rect);
        Ok(())
    }

    /// Copies `rect` like `capture_region` and reports whether any pixel differs from the current source.
    /// This waits for the GPU, so use it only when the capture API cannot tell whether the region changed.
    pub fn capture_changed_region(
        &mut self,
        gpu: &Gpu,
        texture: &ID3D11Texture2D,
        rect: Rect,
    ) -> Result<bool> {
        let size = rect.size();
        let Some(source) = self.source.as_ref().filter(|source| source.size == size) else {
            self.capture_region(gpu, texture, rect)?;
            return Ok(true);
        };
        check_region(texture, rect)?;
        if self.spare.as_ref().is_none_or(|spare| spare.size != size) {
            self.spare = Some(SourceTexture::new(gpu, size)?);
        }
        let spare = self.spare.as_ref().context("Missing comparison texture")?;
        spare.copy(gpu, texture, rect);
        let changed = self.differs(gpu, spare, source)?;
        if changed {
            std::mem::swap(&mut self.source, &mut self.spare);
        }
        Ok(changed)
    }

    fn differs(&self, gpu: &Gpu, a: &SourceTexture, b: &SourceTexture) -> Result<bool> {
        let view = self
            .difference_view
            .as_ref()
            .context("Missing comparison view")?;
        let unbound: Option<ID3D11UnorderedAccessView> = None;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            gpu.ctx.ClearUnorderedAccessViewUint(view, &[0; 4]);
            gpu.ctx.CSSetShader(&self.compare, None);
            gpu.ctx
                .CSSetShaderResources(0, Some(&[a.view.clone(), b.view.clone()]));
            gpu.ctx.CSSetUnorderedAccessViews(
                0,
                1,
                Some(ptr::from_ref(&self.difference_view)),
                None,
            );
            gpu.ctx
                .Dispatch(a.size[0].div_ceil(8), a.size[1].div_ceil(8), 1);
            gpu.ctx
                .CSSetUnorderedAccessViews(0, 1, Some(ptr::from_ref(&unbound)), None);
            gpu.ctx.CSSetShaderResources(0, Some(&[None, None]));
            gpu.ctx.CopyResource(&self.readback, &self.difference);
            gpu.ctx
                .Map(&self.readback, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("Reading capture comparison")?;
            let difference = mapped.pData.cast::<u32>().read();
            gpu.ctx.Unmap(&self.readback, 0);
            Ok(difference != 0)
        }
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

    const GRAY_SIZE: [u32; 2] = [32, 32];

    /// Filters a uniform mid-gray source on WARP and returns the BGRA output.
    fn render_gray(params: FilterParams) -> Result<Vec<[u8; 4]>> {
        let gpu = Gpu::new(None, D3D_DRIVER_TYPE_WARP)?;
        let mut renderer = Renderer::new(&gpu)?;
        let count = (GRAY_SIZE[0] * GRAY_SIZE[1]) as usize;
        let pixels = vec![[128_u8, 128, 128, 255]; count];
        let (mut input, mut output, mut staging, mut view) = (None, None, None, None);
        unsafe {
            gpu.device.CreateTexture2D(
                &texture_desc(GRAY_SIZE),
                Some(&D3D11_SUBRESOURCE_DATA {
                    pSysMem: pixels.as_ptr().cast(),
                    SysMemPitch: GRAY_SIZE[0] * 4,
                    SysMemSlicePitch: 0,
                }),
                Some(&mut input),
            )?;
            gpu.device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..texture_desc(GRAY_SIZE)
                },
                None,
                Some(&mut output),
            )?;
            gpu.device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..texture_desc(GRAY_SIZE)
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
        renderer.capture_region(&gpu, &input, Rect::from_size(0, 0, GRAY_SIZE))?;
        renderer.draw(&gpu, &[view], GRAY_SIZE, params)?;
        let mut result = Vec::with_capacity(count);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            gpu.ctx.CopyResource(&staging, &output);
            gpu.ctx
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            for row in 0..GRAY_SIZE[1] as usize {
                let ptr = mapped
                    .pData
                    .cast::<[u8; 4]>()
                    .byte_add(row * mapped.RowPitch as usize);
                result.extend_from_slice(slice::from_raw_parts(ptr, GRAY_SIZE[0] as usize));
            }
            gpu.ctx.Unmap(&staging, 0);
        }
        Ok(result)
    }

    #[test]
    fn warp_grain_changes_between_frames_without_scrolling() -> Result<()> {
        let frame = |index: f32| FilterParams {
            grain: 0.5,
            time: (index + 0.5) / 60.0,
            ..FilterParams::default()
        };
        let first = render_gray(frame(100.0))?;
        let second = render_gray(frame(101.0))?;
        let width = GRAY_SIZE[0] as usize;
        let changed = first.iter().zip(&second).filter(|(a, b)| a != b).count();
        assert!(changed > first.len() / 2, "only {changed} pixels changed");
        // Row y of a frame must not repeat row y + 1 of the previous one.
        let compared = first.len() - width;
        let shifted = (0..compared)
            .filter(|&i| second[i] == first[i + width])
            .count();
        assert!(
            shifted < compared / 4,
            "{shifted} of {compared} pixels repeat the previous frame moved up one row"
        );
        Ok(())
    }

    #[test]
    fn warp_grain_is_graded_with_the_image() -> Result<()> {
        // The green palette maps brightness onto a line from dark to light green.
        // Grain added before the palette stays on that line; grain added after it leaves it.
        let output = render_gray(FilterParams {
            grain: 0.5,
            palette: 3.0,
            time: 1.0,
            ..FilterParams::default()
        })?;
        let (dark, light) = ([0.0, 0.035, 0.01], [0.40, 1.0, 0.34]);
        let mut greens = std::collections::BTreeSet::new();
        for (position, &[b, g, r, _]) in output.iter().enumerate() {
            greens.insert(g);
            let t = (f32::from(g) / 255.0 - dark[1]) / (light[1] - dark[1]);
            for (channel, actual, index) in [("red", r, 0), ("blue", b, 2)] {
                let expected = (dark[index] + t * (light[index] - dark[index])) * 255.0;
                assert!(
                    (f32::from(actual) - expected).abs() <= 2.0,
                    "pixel {position}: {channel} {actual}, expected {expected:.1} on the palette line"
                );
            }
        }
        assert!(greens.len() > 10, "grain is missing: {greens:?}");
        Ok(())
    }

    #[test]
    fn warp_comparison_ignores_identical_captures() -> Result<()> {
        let gpu = Gpu::new(None, D3D_DRIVER_TYPE_WARP)?;
        let mut renderer = Renderer::new(&gpu)?;
        let size = [5, 3];
        let texture = |pixels: &[[u8; 4]; 15]| -> Result<ID3D11Texture2D> {
            let mut texture = None;
            unsafe {
                gpu.device.CreateTexture2D(
                    &texture_desc(size),
                    Some(&D3D11_SUBRESOURCE_DATA {
                        pSysMem: pixels.as_ptr().cast(),
                        SysMemPitch: size[0] * 4,
                        SysMemSlicePitch: 0,
                    }),
                    Some(&mut texture),
                )?;
            }
            texture.context("WARP input texture missing")
        };
        let mut pixels = [[40, 80, 120, 255]; 15];
        let original = texture(&pixels)?;
        pixels[14] = [41, 80, 120, 255];
        let edited = texture(&pixels)?;
        let all = Rect::from_size(0, 0, size);
        let corner = Rect::from_size(3, 1, [2, 2]);

        assert!(renderer.capture_changed_region(&gpu, &original, all)?);
        assert!(!renderer.capture_changed_region(&gpu, &original, all)?);
        assert!(renderer.capture_changed_region(&gpu, &edited, all)?);
        assert!(!renderer.capture_changed_region(&gpu, &edited, all)?);
        // A different size cannot be compared, so it always counts as a change.
        assert!(renderer.capture_changed_region(&gpu, &edited, corner)?);
        assert!(renderer.capture_changed_region(&gpu, &original, corner)?);
        assert!(!renderer.capture_changed_region(&gpu, &original, corner)?);

        // After a change, the renderer draws the new pixels.
        assert!(renderer.capture_changed_region(&gpu, &edited, corner)?);
        let (mut output, mut staging, mut view) = (None, None, None);
        unsafe {
            gpu.device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..texture_desc([2, 2])
                },
                None,
                Some(&mut output),
            )?;
            gpu.device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..texture_desc([2, 2])
                },
                None,
                Some(&mut staging),
            )?;
        }
        let output = output.context("WARP output texture missing")?;
        let staging = staging.context("WARP staging texture missing")?;
        unsafe {
            gpu.device
                .CreateRenderTargetView(&output, None, Some(&mut view))?;
        }
        renderer.draw(&gpu, &[view], [2, 2], FilterParams::default())?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let corner_pixel = unsafe {
            gpu.ctx.CopyResource(&staging, &output);
            gpu.ctx
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pixel = mapped
                .pData
                .cast::<[u8; 4]>()
                .byte_add(mapped.RowPitch as usize)
                .add(1)
                .read();
            gpu.ctx.Unmap(&staging, 0);
            pixel
        };
        assert_eq!(corner_pixel, [41, 80, 120, 255]);
        Ok(())
    }
}
