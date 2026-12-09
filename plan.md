# Filter sweep: quality, realism and layering

## Context
The filters work, but several effects look synthetic, and some combinations stack in the wrong order. The last commit fixed one layering bug: grain now sits under the color grade. This sweep fixes the rest, gives each effect a more realistic model, adds a few controls, and retunes the presets.

You chose:
- **Layering** means effects that stack correctly inside one preset. Preset stacking is out of scope.
- **Scope:** rework the existing effects and add a few new sliders. Saved custom presets will look somewhat different afterwards.

First execution step: save this plan to `plan.md` in the project root, replacing the original build plan. git keeps the old one.

## Problems found (shaders/filter.hlsl unless noted)
**Layering**
- Glow is computed from the raw source and added last. It puts the original colors on top of Amber, Green, Night Vision, Invert and Sepia, and it skips vignette and flicker.
- Sharpen and glow share one blur, so turning sharpen on halves the glow radius.
- The sharpen high-pass mixes aberrated R/B with an unaberrated blur, which doubles the fringes.
- Jitter is applied after pixelate, so it breaks the blocks apart.
- Scanlines and the vignette ignore curvature. Scanlines stay straight on a curved tube.
- CRT Amber and CRT Green inherit the RGB aperture grille. Monochrome tubes have no color mask, and pure-primary stripes over amber look wrong.

**Quality**
- Every stage runs in gamma space. Masks, scanlines, glow and vignette should multiply and add in linear light.
- The grille and mask multiply by pure primaries, which cuts brightness to about 1/3. Scanlines halve it, with nothing to compensate.
- The curvature edge and rounded corners are aliased, and the corners stretch into ellipses on non-square windows.
- Saturation above 1 clips, which shifts hues and flattens patches (the Vivid preset). Contrast above 1 hard-clips (Noir).
- Pixelate point-samples, so it shimmers on video.
- Noise uses float hashes of `floor(time*60)`, which lose precision after about an hour, so grain and flicker turn patterned. `params.time` grows without bound (`src/engine/mod.rs:314`).

**Realism**
- Temperature and tint are additive, so they tint black and clip white.
- Sepia uses the 1.35× brightening matrix, which blows out the midtones.
- Grain is uniform 1-pixel white noise. It ignores brightness and resolution, so it looks like digital noise at 1440p and above.
- Jitter is random per 3 output rows, which shreds the image. Real VHS has a smooth timebase wobble and head-switching noise at the bottom of the frame.
- Flicker is uncorrelated per frame at 48 Hz and only ever darkens.
- Aberration is a uniform horizontal R/B split. Lens and convergence error is radial, and VHS color error is chroma bleed.
- Glow is a 4-tap blur 2 texels wide.

## Approach

### 1. Two-pass pipeline (`shaders/filter.hlsl`, `src/engine/renderer.rs`, `src/engine/d3d.rs`)
The order is **signal → grade → stylize → display**. Each stage sees the result of the one before it.
- **Pass 1, `ps_image`:** renders at source size into a new `image` texture. The texture is `R8G8B8A8_UNORM_SRGB` with a full mip chain, `MISC_GENERATE_MIPS`, and RTV + SRV views. The shader outputs linear light and the hardware encodes it, so bilinear sampling and mips blend in linear light for free.
- **Pass 2, `ps_display`:** renders at output size into the swapchain. It samples `image` in linear light, applies the display effects, and encodes sRGB by hand, because the swapchain stays `B8G8R8A8_UNORM`.
- `GenerateMips` runs only when glow > 0.
- Pass 1 is skipped when the source, the pass-1 params and the frame index of any animated pass-1 effect are all unchanged. Example: flicker alone does not re-grade.
- `Renderer` creates and resizes `image` next to `source` (same `SourceTexture` pattern). `draw()` runs both passes. `d3d::shaders()` compiles `ps_image` and `ps_display` in place of `ps_main`. The existing linear mip sampler is reused.
- Noise switches to an integer hash (pcg3d on `uint3`), with frame indices taken as `uint(time*rate)`. The engine wraps time: `elapsed % 3600 s`.
- Remove `source_uv`. It is always the full texture.

### 2. Pass 1: signal and film (per source pixel; sizes scale with `source_h / 1080`)
1. **Gate weave** (from `dust`): a small smooth whole-frame offset that changes per 24 fps film frame.
2. **VHS timebase** (`jitter`): a horizontal offset per VHS line (source_h/240). It combines a smooth value-noise wobble over y and time, a small per-line noise, and a head-switching skew in the bottom ~2 % of the frame. It runs **before** pixelate.
3. **Pixelate:** a block average using up to a 4×4 grid of bilinear taps placed between texels, instead of one point sample.
4. **Color bleed** (new `bleed`): in YIQ, a slight horizontal blur on luma, a wide horizontal blur on I/Q, and a rightward chroma delay.
5. **Sharpen:** contrast-adaptive (CAS-style cross min/max), which avoids halos and clipping. The tap offset is `max(1, pixelate)`, so it sharpens at block scale.
6. **Tape noise** (new `noise`): horizontal streaks one VHS line tall, randomized at 60 Hz, plus sparse bright dropout dashes, mostly on luma.
7. **Grain:** roughly Gaussian (sum of hashes), strongest in the midtones with a floor in the shadows, mostly luma with a little per-channel variation. Cell size scales with resolution, using smooth value noise. It stays at 60 Hz and before the grade, so the existing grain tests keep their intent.
8. **Dust and scratches** (new `dust`): one cell-grid lookup per pixel for dark and bright specks per film frame, plus 0–2 thin vertical scratches that drift slowly and persist across frames. They sit before the grade, so sepia tones them.

### 3. Pass 1: grade and stylize (gamma space unless noted)
- **Brightness:** unchanged.
- **Contrast:** above 1, a symmetric S-curve around 0.5 with slope k at the pivot that never clips. Below 1, the current linear fade toward gray. Both meet at 1, which is the identity.
- **Gamma:** unchanged.
- **Saturation:** gamut-aware. The boost is limited per pixel so a color stops at the gamut edge, with a soft knee, instead of clipping and shifting hue.
- **Hue:** YIQ rotation, unchanged.
- **Temperature and tint:** multiplicative white-balance gains in linear light, normalized to keep Rec.709 luminance. Black stays black.
- **Grayscale and invert:** unchanged. The WARP test formulas stay valid.
- **Sepia:** luminance-preserving toning along a 3-stop gradient: deep brown shadows, warm midtones, cream highlights. It blends by the slider amount.
- **Posterize, plus dither** (new `dither`): a Bayer 8×8 threshold in block-aligned pixel space, also used between the 4-shade palette levels.
- **Palette:** Amber and Green use phosphor color × intensity in linear light. Duotone is unchanged.
- **Colorblind simulation:** unchanged.
- **Output:** decoded to linear for the sRGB render target.

### 4. Pass 2: display (linear light)
1. **Curvature:** aspect-corrected barrel warp. The edge and rounded corners are anti-aliased with `fwidth` coverage, and the corners stay circular on any aspect ratio.
2. **Aberration:** radial. R is sampled outward and B inward, scaled by distance from the center, with the slider in edge pixels.
3. **Scanlines:** in warped UV, so they follow the curvature. The period is `max(2, output_h/360)` px. Each channel has a Gaussian beam whose width grows with that channel's brightness, so the gaps show in dark areas and fill in highlights, with mean brightness roughly kept.
4. **Aperture grille and shadow mask:** brightness-neutral patterns. The lit phosphor is boosted and the others dimmed, so each channel averages ≈1. The shadow mask becomes a staggered slot mask. Each phosphor is 1 px wide, or 2 px on outputs taller than 1800 px.
5. **Glow:** bloom and halation from `image` mips (about 3 weighted levels, soft-knee threshold), sampled at the warped UV. It is added after the mask (scattered light is not masked) and before vignette and flicker.
6. **Vignette:** cos⁴ falloff on the aspect-corrected radius, in warped coordinates.
7. **Flicker:** a brightness multiplier that averages 1. It combines a per-frame jump at 24 fps with a slow smooth drift.
8. **Encode** to sRGB.

### 5. Params and UI (`src/filters.rs`, `src/ui/controls.rs`)
- `FilterParams` gains one cbuffer row `[bleed, noise, dust, dither]`, all defaulting to 0. `#[serde(default)]` keeps old `settings.json` files loading. With `source_uv` removed, the size stays 144 bytes: the new row sits at offset 112 and `output_size` moves to 128. Update `constant_buffer_layout` and the HLSL cbuffer to match.
- `animated()` adds `noise` and `dust`.
- Film / VHS tab: add **Color bleed**, **Tape noise** and **Dust & scratches** (0–1).
- Stylize tab: add **Dither** (0–1), with hover text saying it applies to posterize and the 4-shade palette.
- Re-check slider ranges for the new models: aberration in edge px, jitter in px at 1080p.

### 6. Preset retune (`builtins()`; starting values, to be tuned against preview renders)
- **CRT:** curvature ~0.10, rounded ~0.04, scanlines ~0.6, grille ~0.5, aberration ~1, glow ~0.35, vignette ~0.25.
- **CRT Amber / CRT Green:** CRT with grille and mask at 0, and stronger glow (about 0.5).
- **VHS:** jitter ~2.5, bleed ~0.7, noise ~0.25, saturation ~0.85, sharpen ~0.3 (deck sharpening halos), small flicker, aberration 0.
- **Old Film:** sepia ~0.85, grain ~0.3, flicker ~0.25, vignette ~0.5, dust ~0.5, contrast ~1.15.
- **Night Vision:** Green palette, grain ~0.35, glow ~0.6, strong vignette.
- **4-Shade Green Handheld:** add dither ~0.5.
- **Noir, Warm, Cool and Vivid:** re-check against the new contrast, white-balance and saturation models.

## Files
- `shaders/filter.hlsl`: most of the work. Split into `ps_image` and `ps_display`, with shared helpers for hashing, sRGB conversion and YIQ. `vs_main` and `cs_compare` stay.
- `src/engine/renderer.rs`: the `image` target with mips, the two-pass `draw`, the pass-1 skip, and tests.
- `src/engine/d3d.rs`: compile the new entry points.
- `src/engine/mod.rs:314`: wrap time.
- `src/filters.rs`: new fields, layout test, `animated()`, presets.
- `src/ui/controls.rs`: new sliders.
- `README.md`: the tests line, and one line about the new controls.

## Verification
- `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`.
- Fold the three WARP setups in `renderer.rs` into one `render(pixels, size, params)` helper (extending `render_gray`).
- **Existing tests, updated:**
  - Neutral stays identity within ±1 through both passes. This checks the sRGB round trip.
  - Grayscale and invert are unchanged.
  - Sepia expects the new toning formula, mirrored in Rust.
  - The grain-under-palette test checks the new Amber/Green curve.
  - Layout offsets.
- **New WARP tests:**
  - Glow over a colorful source with the Green palette stays on the palette's hue. This is the regression test for the layering bug.
  - Mid-gray through scanlines 1 or grille 1 keeps mean linear luminance within about 10 %.
  - Temperature ±1 keeps black at 0.
  - Saturation 3 keeps each pixel's channel order and does not clip saturated inputs.
  - Contrast 2 is monotonic and does not reach 0 or 255 for inner values.
  - Posterize 2 plus dither 1 on mid-gray gives both levels in roughly equal shares.
  - Grain at time ≈ 3599 s still has many distinct values (precision guard).
  - `animated()` covers the new animated fields.
- **Preview renders:** an `#[ignore]` test (`cargo test -- --ignored preview`) renders every built-in preset on WARP to BMP files in the scratchpad. It uses a synthetic test card (ramps, color bars, a skin-tone patch, fine lines, a highlight on black), or a 32-bit BMP given in `WINDOWFILTER_PREVIEW`. Convert the BMPs to PNG with PowerShell and look at each one while tuning the presets.
- **Live check:** run `cargo run --release` against a browser video. Use Window Capture with "Hide overlay from screen capture" off, so screenshots show the filter. Cycle the presets with Ctrl+Alt+→. Check that the curved edges are smooth, that the mono CRTs show no color stripes, and that VHS wobbles instead of shredding. Task Manager should show modest GPU use at 1080p60 for Old Film plus CRT.
