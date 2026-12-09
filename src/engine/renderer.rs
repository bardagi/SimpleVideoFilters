use std::{mem::size_of, ptr, slice};

use anyhow::{Context, Result, ensure};
use windows::Win32::Graphics::{
    Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
    Direct3D11::*,
    Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_R32_UINT,
        DXGI_SAMPLE_DESC,
    },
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

/// The graded image between the two shader passes, at source size.
/// It holds linear light in an sRGB format, so filtering and mips blend in linear light. The mips feed the glow.
struct ImageTarget {
    render: Option<ID3D11RenderTargetView>,
    view: Option<ID3D11ShaderResourceView>,
    size: [u32; 2],
}

impl ImageTarget {
    fn new(gpu: &Gpu, size: [u32; 2]) -> Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            MipLevels: 0,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
            ..texture_desc(size)
        };
        let (mut texture, mut render, mut view) = (None, None, None);
        unsafe {
            gpu.device
                .CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.as_ref().context("Missing graded image")?;
            gpu.device
                .CreateRenderTargetView(texture, None, Some(&mut render))?;
            gpu.device
                .CreateShaderResourceView(texture, None, Some(&mut view))?;
        }
        Ok(Self { render, view, size })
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

/// Draws one full-screen pass of `shader`, reading `input` and writing `output`.
fn pass(
    gpu: &Gpu,
    shader: &ID3D11PixelShader,
    input: &Option<ID3D11ShaderResourceView>,
    output: &[Option<ID3D11RenderTargetView>],
    [width, height]: [u32; 2],
) {
    unsafe {
        gpu.ctx.PSSetShader(shader, None);
        gpu.ctx
            .PSSetShaderResources(0, Some(slice::from_ref(input)));
        gpu.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
            Width: width as f32,
            Height: height as f32,
            MaxDepth: 1.0,
            ..Default::default()
        }]));
        gpu.ctx.OMSetRenderTargets(Some(output), None);
        gpu.ctx.Draw(3, 0);
        gpu.ctx.OMSetRenderTargets(None, None);
        gpu.ctx.PSSetShaderResources(0, Some(&[None]));
    }
}

pub struct Renderer {
    source: Option<SourceTexture>,
    spare: Option<SourceTexture>,
    image: Option<ImageTarget>,
    /// The parameters the graded image was made with. `None` after the source changes.
    image_key: Option<FilterParams>,
    mips_ready: bool,
    vertex: ID3D11VertexShader,
    grade: ID3D11PixelShader,
    display: ID3D11PixelShader,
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
        let (mut vertex, mut grade, mut display) = (None, None, None);
        let (mut constants, mut sampler) = (None, None);
        let (mut compare, mut difference, mut difference_view, mut readback) =
            (None, None, None, None);
        unsafe {
            gpu.device
                .CreateVertexShader(&code.vertex, None, Some(&mut vertex))?;
            gpu.device
                .CreatePixelShader(&code.image, None, Some(&mut grade))?;
            gpu.device
                .CreatePixelShader(&code.display, None, Some(&mut display))?;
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
            image: None,
            image_key: None,
            mips_ready: false,
            vertex: vertex.context("Missing vertex shader")?,
            grade: grade.context("Missing image shader")?,
            display: display.context("Missing display shader")?,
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
        self.image_key = None;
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
            self.image_key = None;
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

    /// Grades the source into the intermediate image, unless it already holds this grade,
    /// then draws it through the display effects into `target`.
    pub fn draw(
        &mut self,
        gpu: &Gpu,
        target: &[Option<ID3D11RenderTargetView>; 1],
        size: [u32; 2],
        mut params: FilterParams,
    ) -> Result<()> {
        let source = self
            .source
            .as_ref()
            .context("Waiting for first capture frame")?;
        let (source_size, source_view) = (source.size, source.view.clone());
        params.output_size = size.map(|value| value as f32);
        params.source_size = source_size.map(|value| value as f32);
        if self
            .image
            .as_ref()
            .is_none_or(|image| image.size != source_size)
        {
            self.image = None;
            self.image = Some(ImageTarget::new(gpu, source_size)?);
            self.image_key = None;
        }
        let image = self.image.as_ref().context("Missing graded image")?;
        let key = params.image_key();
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
            gpu.ctx
                .PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            gpu.ctx
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        }
        if self.image_key != Some(key) {
            pass(
                gpu,
                &self.grade,
                &source_view,
                slice::from_ref(&image.render),
                source_size,
            );
            self.image_key = Some(key);
            self.mips_ready = false;
        }
        if params.glow > 0.0 && !self.mips_ready {
            if let Some(view) = &image.view {
                unsafe {
                    gpu.ctx.GenerateMips(view);
                }
            }
            self.mips_ready = true;
        }
        pass(gpu, &self.display, &image.view, target, size);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, env, fs, path::PathBuf};

    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;

    use super::*;
    use crate::filters::builtins;

    fn input_texture(gpu: &Gpu, pixels: &[[u8; 4]], size: [u32; 2]) -> Result<ID3D11Texture2D> {
        assert_eq!(pixels.len(), (size[0] * size[1]) as usize);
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
    }

    /// A render target with a CPU-readable copy.
    struct Output {
        texture: ID3D11Texture2D,
        staging: ID3D11Texture2D,
        view: [Option<ID3D11RenderTargetView>; 1],
        size: [u32; 2],
    }

    impl Output {
        fn new(gpu: &Gpu, size: [u32; 2]) -> Result<Self> {
            let (mut texture, mut staging, mut view) = (None, None, None);
            unsafe {
                gpu.device.CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                        ..texture_desc(size)
                    },
                    None,
                    Some(&mut texture),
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
            let texture = texture.context("WARP output texture missing")?;
            unsafe {
                gpu.device
                    .CreateRenderTargetView(&texture, None, Some(&mut view))?;
            }
            Ok(Self {
                texture,
                staging: staging.context("WARP staging texture missing")?,
                view: [view],
                size,
            })
        }

        /// Returns the BGRA pixels, row by row.
        fn read(&self, gpu: &Gpu) -> Result<Vec<[u8; 4]>> {
            let [width, height] = self.size.map(|value| value as usize);
            let mut pixels = Vec::with_capacity(width * height);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                gpu.ctx.CopyResource(&self.staging, &self.texture);
                gpu.ctx
                    .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                for row in 0..height {
                    let start = mapped
                        .pData
                        .cast::<[u8; 4]>()
                        .byte_add(row * mapped.RowPitch as usize);
                    pixels.extend_from_slice(slice::from_raw_parts(start, width));
                }
                gpu.ctx.Unmap(&self.staging, 0);
            }
            Ok(pixels)
        }
    }

    /// Filters BGRA `pixels` on WARP and returns the BGRA output at the same size.
    fn render(pixels: &[[u8; 4]], size: [u32; 2], params: FilterParams) -> Result<Vec<[u8; 4]>> {
        let gpu = Gpu::new(None, D3D_DRIVER_TYPE_WARP)?;
        let mut renderer = Renderer::new(&gpu)?;
        let input = input_texture(&gpu, pixels, size)?;
        renderer.capture_region(&gpu, &input, Rect::from_size(0, 0, size))?;
        let output = Output::new(&gpu, size)?;
        renderer.draw(&gpu, &output.view, size, params)?;
        output.read(&gpu)
    }

    const GRAY_SIZE: [u32; 2] = [32, 32];

    /// Filters a uniform mid-gray source.
    fn render_gray(params: FilterParams) -> Result<Vec<[u8; 4]>> {
        let pixels = vec![[128, 128, 128, 255]; (GRAY_SIZE[0] * GRAY_SIZE[1]) as usize];
        render(&pixels, GRAY_SIZE, params)
    }

    /// A 32×32 source of varied colors: hue across, brightness down.
    fn colorful() -> Vec<[u8; 4]> {
        (0..32 * 32)
            .map(|i| {
                let (x, y) = ((i % 32) as f32 / 31.0, (i / 32) as f32 / 31.0);
                let channel = |phase: f32| {
                    let wave = 0.5 + 0.5 * (std::f32::consts::TAU * (x + phase)).cos();
                    (255.0 * (0.1 + 0.8 * wave) * (0.25 + 0.75 * y)).round() as u8
                };
                [channel(2.0 / 3.0), channel(1.0 / 3.0), channel(0.0), 255]
            })
            .collect()
    }

    fn linear(value: u8) -> f32 {
        let c = f32::from(value) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    /// Encodes linear light as an sRGB value from 0 to 255.
    fn encode(linear: f32) -> f32 {
        let c = linear.clamp(0.0, 1.0);
        255.0
            * if c <= 0.0031308 {
                c * 12.92
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            }
    }

    fn luminance([b, g, r, _]: [u8; 4]) -> f32 {
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    /// Mirrors `sepia_tone` in filter.hlsl.
    fn sepia_tone(y: f32) -> [f32; 3] {
        let (shadow, middle, light) = ([1.45, 0.90, 0.52], [1.30, 0.94, 0.60], [1.06, 1.00, 0.85]);
        let (from, to, t) = if y < 0.5 {
            (shadow, middle, y * 2.0)
        } else {
            (middle, light, y * 2.0 - 1.0)
        };
        std::array::from_fn(|i| (y * (from[i] + (to[i] - from[i]) * t)).clamp(0.0, 1.0))
    }

    #[test]
    fn warp_checks_filter_pixel_values() -> Result<()> {
        let pixels: [[u8; 4]; 16] =
            std::array::from_fn(|i| [20 + i as u8 * 11, 75 + i as u8 * 7, 190 - i as u8 * 9, 255]);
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
            let actual = render(&pixels, [4, 4], params)?;
            for (position, (actual, input)) in actual.iter().zip(pixels).enumerate() {
                let [b, g, r, _] = input.map(f32::from);
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                let expected = match name {
                    "grayscale" => [luma; 3],
                    "invert" => [255.0 - b, 255.0 - g, 255.0 - r],
                    "sepia" => {
                        let [r, g, b] = sepia_tone(luma / 255.0).map(|c| c * 255.0);
                        [b, g, r]
                    }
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
    fn warp_grain_stays_random_after_an_hour() -> Result<()> {
        let frame = |time: f32| FilterParams {
            grain: 0.5,
            time,
            ..FilterParams::default()
        };
        let first = render_gray(frame(3599.0))?;
        let second = render_gray(frame(3599.0 + 1.0 / 60.0))?;
        let values: BTreeSet<_> = first.iter().map(|pixel| pixel[1]).collect();
        assert!(values.len() > 40, "only {} distinct values", values.len());
        let changed = first.iter().zip(&second).filter(|(a, b)| a != b).count();
        assert!(changed > first.len() / 2, "only {changed} pixels changed");
        Ok(())
    }

    /// Asserts that every pixel has the green phosphor's color, so its brightness comes from the palette.
    fn assert_green_phosphor(output: &[[u8; 4]]) {
        let phosphor = [0.133, 1.0, 0.095];
        for (position, &[b, g, r, _]) in output.iter().enumerate() {
            if g == 255 {
                continue;
            }
            let level = linear(g) / phosphor[1];
            for (channel, actual, index) in [("red", r, 0), ("blue", b, 2)] {
                let expected = encode(phosphor[index] * level);
                assert!(
                    (f32::from(actual) - expected).abs() <= 2.0,
                    "pixel {position}: {channel} {actual}, expected {expected:.1} for green {g}"
                );
            }
        }
    }

    #[test]
    fn warp_grain_is_graded_with_the_image() -> Result<()> {
        // Grain added before the palette takes the phosphor's color; grain added after it would not.
        let output = render_gray(FilterParams {
            grain: 0.5,
            palette: 3.0,
            time: 1.0,
            ..FilterParams::default()
        })?;
        assert_green_phosphor(&output);
        let greens: BTreeSet<_> = output.iter().map(|pixel| pixel[1]).collect();
        assert!(greens.len() > 10, "grain is missing: {greens:?}");
        Ok(())
    }

    #[test]
    fn warp_glow_keeps_the_palette_color() -> Result<()> {
        // Glow comes from the graded image, so it cannot bring back the source's colors.
        let output = render(
            &colorful(),
            [32, 32],
            FilterParams {
                palette: 3.0,
                glow: 1.0,
                ..FilterParams::default()
            },
        )?;
        assert_green_phosphor(&output);
        let plain = render(
            &colorful(),
            [32, 32],
            FilterParams {
                palette: 3.0,
                ..FilterParams::default()
            },
        )?;
        let brighter = output
            .iter()
            .zip(&plain)
            .filter(|(a, b)| a[1] > b[1])
            .count();
        assert!(
            brighter > output.len() / 2,
            "glow added light to only {brighter} pixels"
        );
        Ok(())
    }

    #[test]
    fn warp_screen_effects_keep_average_brightness() -> Result<()> {
        let input = linear(128);
        for (name, params) in [
            (
                "scanlines",
                FilterParams {
                    scanlines: 1.0,
                    ..FilterParams::default()
                },
            ),
            (
                "grille",
                FilterParams {
                    grille: 1.0,
                    ..FilterParams::default()
                },
            ),
            (
                "mask",
                FilterParams {
                    mask: 1.0,
                    ..FilterParams::default()
                },
            ),
        ] {
            let output = render_gray(params)?;
            let mean = output.iter().copied().map(luminance).sum::<f32>() / output.len() as f32;
            assert!(
                (mean / input - 1.0).abs() < 0.1,
                "{name}: mean luminance {mean:.4}, input {input:.4}"
            );
            let darkest = output.iter().copied().map(luminance).fold(1.0, f32::min);
            assert!(darkest < input * 0.8, "{name} left no visible pattern");
        }
        Ok(())
    }

    #[test]
    fn warp_white_balance_keeps_black_and_brightness() -> Result<()> {
        let pixels = [
            [0, 0, 0, 255],
            [128, 128, 128, 255],
            [0, 0, 0, 255],
            [128, 128, 128, 255],
        ];
        for temperature in [-1.0, 1.0] {
            let output = render(
                &pixels,
                [2, 2],
                FilterParams {
                    temperature,
                    ..FilterParams::default()
                },
            )?;
            assert_eq!(
                output[0],
                [0, 0, 0, 255],
                "temperature {temperature} tinted black"
            );
            let [b, _, r, _] = output[1];
            assert!(
                (r > b) == (temperature > 0.0),
                "temperature {temperature}: {:?}",
                output[1]
            );
            let ratio = luminance(output[1]) / linear(128);
            assert!(
                (ratio - 1.0).abs() < 0.04,
                "temperature {temperature} changed brightness by {ratio}"
            );
        }
        Ok(())
    }

    #[test]
    fn warp_saturation_boost_keeps_hue() -> Result<()> {
        let pixels = colorful();
        let output = render(
            &pixels,
            [32, 32],
            FilterParams {
                saturation: 3.0,
                ..FilterParams::default()
            },
        )?;
        for (position, (input, output)) in pixels.iter().zip(&output).enumerate() {
            let spread = |p: &[u8; 4]| {
                let channels = &p[..3];
                f32::from(*channels.iter().max().unwrap())
                    - f32::from(*channels.iter().min().unwrap())
            };
            if spread(input) < 40.0 {
                continue;
            }
            assert!(
                spread(output) > spread(input),
                "pixel {position} was not boosted"
            );
            // The boost scales each channel's distance from gray, so their proportions stay.
            for (a, b) in [(0, 1), (1, 2), (0, 2)] {
                let before = (f32::from(input[a]) - f32::from(input[b])) / spread(input);
                let after = (f32::from(output[a]) - f32::from(output[b])) / spread(output);
                assert!(
                    (before - after).abs() < 0.06,
                    "pixel {position}: {input:?} became {output:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn warp_contrast_curve_rolls_off_instead_of_clipping() -> Result<()> {
        let ramp: Vec<[u8; 4]> = (0..=255).map(|v| [v, v, v, 255]).collect();
        let output = render(
            &ramp,
            [256, 1],
            FilterParams {
                contrast: 2.0,
                ..FilterParams::default()
            },
        )?;
        let levels: Vec<u8> = output.iter().map(|pixel| pixel[1]).collect();
        assert!(
            levels.windows(2).all(|pair| pair[0] <= pair[1]),
            "{levels:?}"
        );
        assert!(
            levels[128].abs_diff(128) <= 1,
            "mid-gray moved to {}",
            levels[128]
        );
        assert!(levels[32] > 0 && levels[223] < 255, "{levels:?}");
        let slope = (f32::from(levels[140]) - f32::from(levels[116])) / 24.0;
        assert!((slope - 2.0).abs() < 0.2, "mid-tone slope {slope}");
        Ok(())
    }

    #[test]
    fn warp_dither_mixes_posterize_levels() -> Result<()> {
        let posterize = |dither| FilterParams {
            posterize: 2.0,
            dither,
            ..FilterParams::default()
        };
        let plain = render_gray(posterize(0.0))?;
        assert!(plain.iter().all(|pixel| pixel[1] == 255));
        let dithered = render_gray(posterize(1.0))?;
        assert!(
            dithered
                .iter()
                .all(|pixel| pixel[1] == 0 || pixel[1] == 255)
        );
        let light = dithered.iter().filter(|pixel| pixel[1] == 255).count();
        assert_eq!(light, dithered.len() / 2);
        Ok(())
    }

    #[test]
    fn warp_curved_edge_is_antialiased() -> Result<()> {
        let size = [64, 48];
        let white = vec![[255, 255, 255, 255]; 64 * 48];
        let output = render(
            &white,
            size,
            FilterParams {
                curvature: 0.3,
                rounded: 0.1,
                ..FilterParams::default()
            },
        )?;
        assert_eq!(
            output[0],
            [0, 0, 0, 255],
            "corner should be outside the screen"
        );
        assert_eq!(output[24 * 64 + 32], [255, 255, 255, 255]);
        let partial = output
            .iter()
            .filter(|pixel| (8..248).contains(&pixel[1]))
            .count();
        assert!(partial > 20, "only {partial} edge pixels are blended");
        Ok(())
    }

    #[test]
    fn warp_reuses_the_graded_image_only_while_valid() -> Result<()> {
        let gpu = Gpu::new(None, D3D_DRIVER_TYPE_WARP)?;
        let mut renderer = Renderer::new(&gpu)?;
        let size = [32, 32];
        let first = input_texture(&gpu, &colorful(), size)?;
        let second = input_texture(&gpu, &vec![[90, 140, 30, 255]; 32 * 32], size)?;
        let output = Output::new(&gpu, size)?;
        let draw = |renderer: &mut Renderer, params| -> Result<Vec<[u8; 4]>> {
            renderer.draw(&gpu, &output.view, size, params)?;
            output.read(&gpu)
        };
        let neutral = FilterParams::default();
        let sepia = FilterParams {
            sepia: 1.0,
            ..neutral
        };
        renderer.capture_region(&gpu, &first, Rect::from_size(0, 0, size))?;
        let original = draw(&mut renderer, neutral)?;
        assert_ne!(draw(&mut renderer, sepia)?, original);
        // Display-only changes keep the graded image, and the output still matches.
        let vignetted = draw(
            &mut renderer,
            FilterParams {
                vignette: 0.5,
                ..neutral
            },
        )?;
        assert_ne!(vignetted, original);
        assert_eq!(draw(&mut renderer, neutral)?, original);
        renderer.capture_region(&gpu, &second, Rect::from_size(0, 0, size))?;
        assert_eq!(draw(&mut renderer, neutral)?[0], [90, 140, 30, 255]);
        Ok(())
    }

    /// Mirrors `hash3` in filter.hlsl.
    fn hash3([x, y]: [i32; 2], frame: u32, salt: u32, seed: f32) -> [f32; 3] {
        let mut v = [
            x as u32,
            y as u32,
            frame.wrapping_mul(0x9E37_79B9)
                ^ salt.wrapping_add((seed as u32).wrapping_mul(0x85EB_CA6B)),
        ];
        let mix = |v: &mut [u32; 3]| {
            v[0] = v[0].wrapping_add(v[1].wrapping_mul(v[2]));
            v[1] = v[1].wrapping_add(v[2].wrapping_mul(v[0]));
            v[2] = v[2].wrapping_add(v[0].wrapping_mul(v[1]));
        };
        for value in &mut v {
            *value = value.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        }
        mix(&mut v);
        for value in &mut v {
            *value ^= *value >> 16;
        }
        mix(&mut v);
        v.map(|value| (value >> 8) as f32 / 16_777_216.0)
    }

    /// When the first bad patch starts, following the schedule in `ps_image`.
    fn first_bad_patch(params: FilterParams) -> f32 {
        let span = params.glitch_length;
        let window = params.glitch_every.max(span + 1.0);
        hash3([0, 0], 0, 71, params.seed)[0] * (window - span)
    }

    #[test]
    fn warp_bad_patch_comes_and_goes() -> Result<()> {
        let params = FilterParams {
            glitch_every: 10.0,
            glitch_length: 4.0,
            ..FilterParams::default()
        };
        let start = first_bad_patch(params);
        let calm = if start > 1.0 {
            start - 0.5
        } else {
            start + params.glitch_length + 0.5
        };
        let pixels = colorful();
        let original = render(&pixels, [32, 32], FilterParams::default())?;
        let before = render(
            &pixels,
            [32, 32],
            FilterParams {
                time: calm,
                ..params
            },
        )?;
        assert_eq!(
            before, original,
            "the picture changed outside the bad patch"
        );
        let during = render(
            &pixels,
            [32, 32],
            FilterParams {
                time: start + params.glitch_length * 0.5,
                ..params
            },
        )?;
        let damaged = during
            .iter()
            .zip(&original)
            .filter(|(a, b)| (0..3).any(|channel| a[channel].abs_diff(b[channel]) > 24))
            .count();
        assert!(
            damaged > during.len() / 3,
            "only {damaged} pixels were damaged"
        );
        Ok(())
    }

    #[test]
    fn warp_comparison_ignores_identical_captures() -> Result<()> {
        let gpu = Gpu::new(None, D3D_DRIVER_TYPE_WARP)?;
        let mut renderer = Renderer::new(&gpu)?;
        let size = [5, 3];
        let mut pixels = [[40, 80, 120, 255]; 15];
        let original = input_texture(&gpu, &pixels, size)?;
        pixels[14] = [41, 80, 120, 255];
        let edited = input_texture(&gpu, &pixels, size)?;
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
        let output = Output::new(&gpu, [2, 2])?;
        renderer.draw(&gpu, &output.view, [2, 2], FilterParams::default())?;
        assert_eq!(output.read(&gpu)?[3], [41, 80, 120, 255]);
        Ok(())
    }

    /// A small outdoor scene above a gray ramp and color bars, as BGRA.
    fn test_card([width, height]: [u32; 2]) -> Vec<[u8; 4]> {
        let aspect = width as f32 / height as f32;
        let mix = |a: [f32; 3], b: [f32; 3], t: f32| -> [f32; 3] {
            std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t.clamp(0.0, 1.0))
        };
        let scene = |u: f32, v: f32| -> [f32; 3] {
            let roof = 0.46 - (0.11 - (u - 0.25).abs()) * 0.9;
            if (0.14..0.36).contains(&u) && v < 0.46 && v > roof {
                return [0.62, 0.12, 0.10];
            }
            if (0.16..0.34).contains(&u) && (0.46..0.74).contains(&v) {
                if (0.2..0.25).contains(&u) && (0.52..0.6).contains(&v) {
                    return [1.0, 0.82, 0.45];
                }
                return [0.85, 0.78, 0.62];
            }
            let horizon = 0.58 + 0.05 * (u * 7.0).sin() + 0.03 * (u * 17.0 + 1.0).sin();
            let sun = ((u - 0.74) * aspect).hypot(v - 0.2);
            if v < horizon {
                let sky = mix([0.18, 0.36, 0.72], [0.78, 0.86, 0.95], v / horizon);
                if sun < 0.06 {
                    return [1.0, 0.98, 0.9];
                }
                return mix([1.0, 0.92, 0.75], sky, (sun - 0.06) / 0.12);
            }
            if (0.44..0.66).contains(&u) && (0.62..0.8).contains(&v) {
                // A sign with lines of small "text".
                let row = ((v - 0.62) * height as f32) as u32;
                let column = ((u - 0.44) * width as f32) as u32;
                let ink =
                    row % 6 < 2 && !(row / 6 + column / 7).is_multiple_of(5) && column % 7 < 5;
                return if ink {
                    [0.08, 0.08, 0.1]
                } else {
                    [0.95, 0.95, 0.92]
                };
            }
            let face = ((u - 0.86) * aspect).hypot(v - 0.72);
            if face < 0.09 {
                let shade = 1.0 - face * 2.5;
                return [0.87 * shade, 0.66 * shade, 0.54 * shade];
            }
            let ripple = 0.5 + 0.5 * (u * 90.0 + (v * 40.0).sin() * 3.0).sin();
            mix(
                [0.10, 0.30, 0.08],
                [0.32, 0.55, 0.20],
                ripple * 0.5 + (1.0 - v) * 0.8,
            )
        };
        let bars = [
            [0.75, 0.75, 0.75],
            [0.75, 0.75, 0.0],
            [0.0, 0.75, 0.75],
            [0.0, 0.75, 0.0],
            [0.75, 0.0, 0.75],
            [0.75, 0.0, 0.0],
            [0.0, 0.0, 0.75],
        ];
        (0..width * height)
            .map(|i| {
                let u = ((i % width) as f32 + 0.5) / width as f32;
                let v = ((i / width) as f32 + 0.5) / height as f32;
                let rgb = if v > 0.86 {
                    if u < 0.5 {
                        [u * 2.0; 3]
                    } else {
                        bars[(((u - 0.5) * 14.0) as usize).min(6)]
                    }
                } else {
                    scene(u, v / 0.86)
                };
                let [r, g, b] = rgb.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
                [b, g, r, 255]
            })
            .collect()
    }

    fn write_bmp(
        path: &std::path::Path,
        [width, height]: [u32; 2],
        pixels: &[[u8; 4]],
    ) -> Result<()> {
        let data = width * height * 4;
        let mut bytes = Vec::with_capacity(54 + data as usize);
        bytes.extend(b"BM");
        bytes.extend((54 + data).to_le_bytes());
        bytes.extend([0; 4]);
        bytes.extend(54_u32.to_le_bytes());
        bytes.extend(40_u32.to_le_bytes());
        bytes.extend((width as i32).to_le_bytes());
        // A negative height stores rows from the top.
        bytes.extend((-(height as i32)).to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(32_u16.to_le_bytes());
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(data.to_le_bytes());
        bytes.extend([0; 16]);
        bytes.extend(pixels.iter().flatten());
        fs::write(path, bytes).with_context(|| format!("Writing {}", path.display()))
    }

    /// Reads an uncompressed 24- or 32-bit BMP as BGRA.
    fn read_bmp(path: &std::path::Path) -> Result<([u32; 2], Vec<[u8; 4]>)> {
        let bytes = fs::read(path).with_context(|| format!("Reading {}", path.display()))?;
        let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let offset = u32_at(10) as usize;
        let width = u32_at(18) as i32;
        let height = u32_at(22) as i32;
        let depth = u16::from_le_bytes([bytes[28], bytes[29]]) as usize / 8;
        ensure!(
            &bytes[..2] == b"BM"
                && width > 0
                && matches!(depth, 3 | 4)
                && matches!(u32_at(30), 0 | 3),
            "Unsupported BMP: use an uncompressed 24- or 32-bit file"
        );
        let (width, rows) = (width as usize, height.unsigned_abs() as usize);
        let stride = (width * depth).div_ceil(4) * 4;
        let mut pixels = Vec::with_capacity(width * rows);
        for row in 0..rows {
            let stored = if height > 0 { rows - 1 - row } else { row };
            let line = &bytes[offset + stored * stride..][..width * depth];
            pixels.extend(line.chunks(depth).map(|p| [p[0], p[1], p[2], 255]));
        }
        Ok(([width as u32, rows as u32], pixels))
    }

    /// Renders every built-in preset to BMP files for review.
    /// WINDOWFILTER_PREVIEW names a 24- or 32-bit BMP to filter instead of the built-in test card.
    /// WINDOWFILTER_PREVIEW_DIR sets the output folder, target/preview by default.
    #[test]
    #[ignore = "writes preview images for manual review"]
    fn preview_presets() -> Result<()> {
        let directory = env::var_os("WINDOWFILTER_PREVIEW_DIR")
            .map_or_else(|| PathBuf::from("target/preview"), PathBuf::from);
        fs::create_dir_all(&directory)?;
        let (size, pixels) = match env::var_os("WINDOWFILTER_PREVIEW") {
            Some(path) => read_bmp(path.as_ref())?,
            None => ([960, 540], test_card([960, 540])),
        };
        write_bmp(&directory.join("00 source.bmp"), size, &pixels)?;
        for (index, preset) in builtins().into_iter().enumerate() {
            let params = FilterParams {
                time: 12.34,
                ..preset.params
            };
            let output = render(&pixels, size, params)?;
            let name = format!("{:02} {}", index + 1, preset.name.replace('&', "and"));
            write_bmp(&directory.join(format!("{name}.bmp")), size, &output)?;
            if params.glitch_every > 0.0 {
                // Three moments in the first bad patch.
                let start = first_bad_patch(params);
                for (part, at) in [("start", 0.2), ("middle", 0.5), ("end", 0.8)] {
                    let time = start + params.glitch_length * at;
                    let output = render(&pixels, size, FilterParams { time, ..params })?;
                    let file = format!("{name} bad patch {part}.bmp");
                    write_bmp(&directory.join(file), size, &output)?;
                }
            }
        }
        Ok(())
    }
}
