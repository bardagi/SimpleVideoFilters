# WindowFilter: live video filters for any window (Rust, Windows)

## Context
You want to put live video filters (CRT, sepia, B/W, more or less saturation and similar) on top of any Windows window, for example a Discord stream window, while the window keeps working normally. The project folder `c:\Users\eirik\Projects\WindowFilter` is empty, so this is a new Rust project. Rust 1.100.1 stable-msvc is installed. The machine runs Windows 10 Pro 19045.

Decisions you made:
- **Output:** a click-through overlay drawn exactly on top of the target window. It follows the window's position, size, minimize state and z-order.
- **Capture:** two backends with automatic selection.
  - **Desktop Duplication (DDA):** used on Win10, because it draws no yellow border.
  - **Windows.Graphics.Capture (WGC):** used on Win11, where the border can be turned off.
  - You can override the choice in the UI.
- **Controls:** an egui control panel (window picker, presets, sliders) plus global hotkeys.

## Architecture
Two threads talk through shared state:
- **Main thread:** the eframe/egui control panel.
- **Engine thread:** owns the D3D11 device, the overlay window, capture, rendering, WinEvent hooks and hotkeys. It runs its own Win32 message loop.

```
Cargo.toml
shaders/filter.hlsl          one "uber-shader": every effect, driven by a constant buffer
src/main.rs                  DPI awareness (PMv2), shared state, spawns engine, runs eframe
src/state.rs                 AppState (Arc<Mutex>): params, preset idx, target, settings, status; dirty AtomicBool
src/filters.rs               FilterParams (#[repr(C)], bytemuck::Pod, 16-byte aligned) + built-in presets
src/config.rs                load/save %APPDATA%\WindowFilter\settings.json (serde_json)
src/winlist.rs               EnumWindows → capturable top-level windows (title + exe name)
src/ui/panel.rs              egui panel
src/engine/mod.rs            engine thread loop, command handling, backend auto-pick + fallback
src/engine/d3d.rs            device creation (BGRA support; on the DDA output's adapter), shader compile
src/engine/overlay.rs        overlay HWND + DirectComposition swapchain, resize, show/hide, display affinity
src/engine/tracker.rs        follows the target: WinEvent hooks + 250 ms safety poll, rect/crop math, z-order
src/engine/renderer.rs       source texture, cbuffer, sampler, full-screen triangle draw, Present
src/engine/hotkeys.rs        RegisterHotKey on the engine thread
src/engine/capture/mod.rs    trait FrameSource { fn poll(&mut self, ctx, dst_region) -> Result<bool> }  (copies the new frame region into the renderer's source texture)
src/engine/capture/wgc.rs    Windows.Graphics.Capture backend
src/engine/capture/dda.rs    DXGI Desktop Duplication backend
```

### Crates (versions checked with `cargo search` today)
- `windows = "0.101"` with these features. Confirm the exact feature names at build time.
  - Win32: `Foundation`, `Graphics_Direct3D`, `Graphics_Direct3D11`, `Graphics_Direct3D_Fxc`, `Graphics_Dxgi`, `Graphics_Dxgi_Common`, `Graphics_DirectComposition`, `Graphics_Dwm`, `Graphics_Gdi`, `UI_WindowsAndMessaging`, `UI_Accessibility`, `UI_HiDpi`, `UI_Input_KeyboardAndMouse`, `System_Threading`, `System_LibraryLoader`, `System_WinRT_Direct3D11`, `System_WinRT_Graphics_Capture`.
  - WinRT: `Graphics_Capture`, `Graphics_DirectX`, `Graphics_DirectX_Direct3D11`, `Foundation`, `Foundation_Metadata`.
- `eframe = "0.38"`, `bytemuck` (derive), `serde` + `serde_json`, `anyhow`, `log` + `env_logger`.
- Shaders are compiled at runtime with `D3DCompile`. `d3dcompiler_47.dll` ships with Win10. The HLSL is embedded with `include_str!`, so there is no build step.

### Engine loop (engine/mod.rs)
- Commands from the UI arrive on an `mpsc` channel. The UI wakes the engine with `PostThreadMessageW(engine_tid, WM_APP)`. Hotkey and WinEvent callbacks run on this thread. Their per-thread state lives in a `thread_local!`.
- When a window is attached, each tick:
  1. Pump messages.
  2. If the state's dirty flag is set, take a new snapshot of params and settings.
  3. `source.poll()`.
  4. If there is a new frame, the params changed, the geometry changed, or an animated effect is on (grain, VHS, flicker), render and `Present(1, 0)`. Present is paced by vsync.
  5. Otherwise call `MsgWaitForMultipleObjectsEx` with a ~4 ms timeout and the WGC frame event.
- When no window is attached, the loop blocks on messages.
- Animated effects reuse the last copied frame. The renderer keeps its own source texture, so the capture frame is released right away.
- Device lost (`DXGI_ERROR_DEVICE_REMOVED`) or DDA `ACCESS_LOST`: rebuild the GPU state and the capture, then reattach.

### Overlay (engine/overlay.rs)
- The overlay is a `WS_POPUP` window with `WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`.
- `SetLayeredWindowAttributes(255, LWA_ALPHA)` makes it fully opaque and click-through. Mouse and keyboard input go to Discord or whatever window is underneath.
- Drawing uses DirectComposition: `DCompositionCreateDevice`, then `CreateTargetForHwnd`, then a visual whose content is a swapchain from `CreateSwapChainForComposition` (FLIP_SEQUENTIAL, B8G8R8A8, alpha IGNORE). On a size change it calls `ResizeBuffers`.
- **Backup plan:** if the DirectComposition setup does not stay click-through, use a `CreateSwapChainForHwnd` flip swapchain on the same layered window. Milestone 1 tests this first.
- `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`:
  - Always on in DDA mode. Without it, the overlay would capture itself in a feedback loop.
  - Optional in WGC mode. It decides whether your own screen shares show the filter.
  - If the call fails in DDA mode, fall back to WGC.

### Target tracking (engine/tracker.rs)
- **Hooks** use `SetWinEventHook(..., WINEVENT_OUTOFCONTEXT)`:
  - Scoped to the target's process: `EVENT_OBJECT_LOCATIONCHANGE` (only where `OBJID_WINDOW` and hwnd == target), `EVENT_SYSTEM_MINIMIZESTART/END`, `EVENT_OBJECT_SHOW/HIDE/DESTROY`, `EVENT_OBJECT_CLOAKED/UNCLOAKED`, `EVENT_SYSTEM_MOVESIZESTART/END`.
  - Global: `EVENT_SYSTEM_FOREGROUND`, for z-order changes.
  - A 250 ms safety poll also checks `IsWindow`, `IsIconic`, `DWMWA_CLOAKED`, and the z-order position.
- **Rect:** take `DWMWA_EXTENDED_FRAME_BOUNDS` for the whole window, or `GetClientRect` + `ClientToScreen` for the client area. Then subtract the user's crop insets, which let you filter only the video inside Discord.
- **Z-order:**
  - Default: `SetWindowPos(overlay, GetWindow(target, GW_HWNDPREV) or HWND_TOP, rect, SWP_NOACTIVATE|SWP_SHOWWINDOW)` keeps the overlay directly above the target. Windows above the target stay above the overlay. If the overlay is already directly above the target, the call uses `SWP_NOZORDER`.
  - "Pin on top" toggle: uses `HWND_TOPMOST` instead.
- The overlay hides while the target is minimized, cloaked (another virtual desktop) or hidden. If the target is destroyed, the engine detaches and reports it in the status.
- No cross-process owner window is used. That trick attaches input queues and can hang the target.

### Capture backends
- **WGC (wgc.rs)**
  - Create the item with `IGraphicsCaptureItemInterop::CreateForWindow`.
  - Create the frame pool with `Direct3D11CaptureFramePool::CreateFreeThreaded` (BGRA8, 2 buffers). `FrameArrived` only signals an event. The engine thread calls `TryGetNextFrame` until it has the newest frame.
  - `IsCursorCaptureEnabled = false`.
  - `IsBorderRequired = false`, after `GraphicsCaptureAccess::RequestAccessAsync(Borderless)`, but only when `ApiInformation::IsPropertyPresent` says it exists (Win11).
  - When the content size changes, call `Recreate`.
  - Crop: the frame matches the extended frame bounds, so the source offset is `crop_rect − frame_bounds`.
- **DDA (dda.rs)**
  - Find the `IDXGIOutput` whose `Desc.Monitor` matches `MonitorFromWindow(target)`. The D3D device is created on that output's adapter.
  - Use `IDXGIOutput5::DuplicateOutput1` (BGRA). PMv2 DPI awareness is required for it.
  - Each tick, call `AcquireNextFrame(0)`:
    - On `WAIT_TIMEOUT`, there is no new frame.
    - On `ACCESS_LOST`, recreate the duplication.
    - Otherwise, `CopySubresourceRegion` copies only the crop rect into the source texture. Then call `ReleaseFrame`.
  - When the target moves to a different monitor, recreate the duplication. If that monitor is on a different adapter, rebuild the whole GPU state.
- **Auto-pick:** if WGC's `IsBorderRequired` exists, use WGC. Otherwise use DDA. If the chosen backend fails to start, fall back to the other one. The panel shows which backend is active.

### Shader and filters (shaders/filter.hlsl, src/filters.rs)
- The vertex shader draws a full-screen triangle from `SV_VertexID`. The pixel shader reads the source texture through a linear sampler.
- The pixel shader applies these stages in order:
  1. **UV mapping:** crop or scale.
  2. **Geometry:** CRT barrel curvature (black outside the screen, rounded corners), pixelate, VHS line jitter (driven by time).
  3. **Sampling:** chromatic aberration (R/B offset) and a 5-tap unsharp-mask sharpen.
  4. **Color:** brightness, contrast, gamma, saturation (lerp to Rec.709 luma), hue rotation (YIQ), temperature/tint, then mixes for grayscale, sepia and invert, then posterize levels, a duotone/palette map, and colorblind-simulation matrices.
  5. **Overlay:** scanlines (from the output pixel's y), aperture grille or shadow mask (from the output pixel's x), vignette, film grain (hash noise with time), flicker, and a light glow.
- `FilterParams` holds every slider value, plus `time`, the output size, the source UV rect and a seed. The Rust `#[repr(C)]` struct mirrors the HLSL `cbuffer` exactly. A unit test checks the size and the 16-byte alignment.
- **Built-in presets:**
  - Color: None, Black & White, Noir (high-contrast B/W), Sepia, Vivid (saturation +), Muted (saturation −), Warm, Cool, Invert.
  - Retro and stylized: CRT, CRT Amber, CRT Green, VHS, Old Film (sepia, grain, flicker, vignette), Night Vision, 4-shade green handheld, Pixelate, Posterize.
  - Accessibility: Protanopia, Deuteranopia and Tritanopia simulation.
- Presets only set starting slider values. Every slider can still be changed, and custom presets are saved to config.

### Control panel (src/ui/panel.rs)
- **Window picker:** a list from `winlist.rs`. It shows the title and exe name, has a refresh button, and leaves out our own windows, tool windows, cloaked windows and windows without a title. Below it are the Attach/Detach buttons and a status line (backend, capture fps, source size).
- **Settings:**
  - Backend: Auto, Desktop Duplication or Window Capture.
  - Area: Whole window or Client area.
  - Crop insets (top, right, bottom, left), in pixels.
  - Pin on top.
  - Hide overlay from screen capture (locked on in DDA mode).
- **Presets:** a list, plus Reset and Save as preset.
- **Sliders:** grouped into Color, CRT, Film/VHS and Stylize.
- **Data flow:** every edit writes to `AppState`, sets the dirty flag and posts `WM_APP` to wake the engine. When a hotkey changes something, the engine calls `ctx.request_repaint()` so the sliders update.
- **Startup and exit:** settings load at startup and save when the app exits and when a preset is saved. Release builds use `#![windows_subsystem = "windows"]`.

### Hotkeys (MOD_NOREPEAT)
- `Ctrl+Alt+F`: attach to the foreground window. Pressing it again on the same window detaches.
- `Ctrl+Alt+→` / `Ctrl+Alt+←`: next / previous preset.
- `Ctrl+Alt+B`: turn the filter off and on (the overlay hides).
- `Ctrl+Alt+D`: detach.

## Build order
1. **Proof of concept:** `cargo new`, D3D device, an overlay that clears to a test color, the tracker, and the Ctrl+Alt+F hotkey. Check that it is click-through and that z-order and minimize behave correctly.
2. **WGC capture and a passthrough shader:** filtered output appears on top of a real window.
3. **Uber-shader, FilterParams and presets:** controlled from hotkeys.
4. **DDA backend:** `WDA_EXCLUDEFROMCAPTURE`, auto-pick and fallback.
5. **egui panel:** shared state and config persistence.
6. **Polish:** client-area mode and crop, monitor changes, device lost, `ACCESS_LOST`, the target closing, cloaking.

## Verification
- `cargo build --release` and `cargo clippy -- -D warnings` both pass.
- **Unit tests:**
  - `FilterParams` size and alignment.
  - Presets and settings serialize to JSON and back unchanged.
  - Crop and rect math: client area inside the frame bounds, insets clamped.
- **GPU test:** create a WARP device (`D3D_DRIVER_TYPE_WARP`), render a known 4×4 texture through the shader into a staging texture, and read the pixels back.
  - Grayscale gives r = g = b.
  - Invert gives 1 − x.
  - Saturation 1.0 with all other params neutral gives the input unchanged (within 1/255).
  - Sepia gives the expected values.
- **Manual checks on this Win10 machine:**
  - Attach to Paint showing a colorful image and cycle through all presets.
  - Move, resize, maximize and minimize the target. Alt-Tab other windows on top of it and away again.
  - Clicks and scrolling reach the target.
  - In DDA mode there is no yellow border. Forcing WGC shows the border (expected on Win10).
  - Drag the target to the second monitor, if there is one.
  - Switch virtual desktops (the overlay hides). Close the target (the engine detaches).
  - Open a Discord pop-out stream window, use client area mode with crop insets, and apply CRT.
  - Task Manager shows modest GPU use at 1080p60.

## Known limitations (to document in the README)
- **DDA:** only filters what is visible on screen. A window that spans two monitors is filtered only on the monitor that contains its center. Rotated displays are not supported in v1.
- **WGC on Win10:** the yellow border is always drawn.
- **Exclusive-fullscreen apps:** they cannot be overlaid.
- **DRM-protected video:** it is captured as black.
- **Moving the window:** while you drag or resize it, the overlay lags by about one frame.
