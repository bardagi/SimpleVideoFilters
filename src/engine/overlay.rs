use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        Graphics::{
            Direct3D11::{ID3D11RenderTargetView, ID3D11Texture2D},
            DirectComposition::{
                DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget,
                IDCompositionVisual,
            },
            Dxgi::{Common::*, *},
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::{Interface, w},
};

use super::{
    d3d::Gpu,
    tracker::{Rect, topmost},
};

const CLASS: windows::core::PCWSTR = w!("WindowFilter.Overlay");

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

pub fn register_class() -> Result<()> {
    let module = unsafe { GetModuleHandleW(None) }?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: HINSTANCE(module.0),
        lpszClassName: CLASS,
        ..Default::default()
    };
    ensure!(
        unsafe { RegisterClassW(&class) } != 0,
        "Registering overlay window: {}",
        windows::core::Error::from_thread()
    );
    Ok(())
}

struct OverlayWindow(HWND);

impl OverlayWindow {
    fn new(composition: bool, [width, height]: [u32; 2]) -> Result<Self> {
        let mut style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if composition {
            style |= WS_EX_NOREDIRECTIONBITMAP;
        }
        let hwnd = unsafe {
            let module = GetModuleHandleW(None)?;
            CreateWindowExW(
                style,
                CLASS,
                w!("WindowFilter Overlay"),
                WS_POPUP,
                0,
                0,
                width as i32,
                height as i32,
                None,
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
        }
        .context("Creating click-through window")?;
        let window = Self(hwnd);
        unsafe { SetLayeredWindowAttributes(hwnd, Default::default(), 255, LWA_ALPHA) }
            .context("Setting overlay opacity")?;
        Ok(window)
    }
}

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

struct Composition {
    _visual: IDCompositionVisual,
    _target: IDCompositionTarget,
    _device: IDCompositionDevice,
}

pub struct Overlay {
    view: [Option<ID3D11RenderTargetView>; 1],
    _composition: Option<Composition>,
    swap: IDXGISwapChain1,
    window: OverlayWindow,
    size: [u32; 2],
    visible: Option<Rect>,
    excluded: Option<bool>,
}

impl Overlay {
    pub fn new(gpu: &Gpu, size: [u32; 2]) -> Result<Self> {
        let device: IDXGIDevice = gpu.device.cast()?;
        let adapter = unsafe { device.GetAdapter() }?;
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent() }?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size[0],
            Height: size[1],
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            ..Default::default()
        };

        let composition = || -> Result<_> {
            let window = OverlayWindow::new(true, size)?;
            let swap = unsafe { factory.CreateSwapChainForComposition(&gpu.device, &desc, None) }?;
            let device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&device) }?;
            let target = unsafe { device.CreateTargetForHwnd(window.0, true) }?;
            let visual = unsafe {
                let visual = device.CreateVisual()?;
                visual.SetContent(&swap)?;
                target.SetRoot(&visual)?;
                device.Commit()?;
                visual
            };
            Ok((
                window,
                swap,
                Some(Composition {
                    _visual: visual,
                    _target: target,
                    _device: device,
                }),
            ))
        };
        let (window, swap, composition) = match composition() {
            Ok(result) => result,
            Err(error) => {
                log::warn!(
                    "DirectComposition initialization failed: {error:#}. Trying an HWND swap chain."
                );
                let window = OverlayWindow::new(false, size)?;
                let swap = unsafe {
                    factory.CreateSwapChainForHwnd(&gpu.device, window.0, &desc, None, None)
                }
                .context("Creating backup HWND swap chain")?;
                (window, swap, None)
            }
        };

        unsafe { factory.MakeWindowAssociation(window.0, DXGI_MWA_NO_ALT_ENTER) }?;
        let mut overlay = Self {
            view: [None],
            _composition: composition,
            swap,
            window,
            size,
            visible: None,
            excluded: None,
        };
        overlay.create_view(gpu)?;
        Ok(overlay)
    }

    fn create_view(&mut self, gpu: &Gpu) -> Result<()> {
        let backbuffer: ID3D11Texture2D = unsafe { self.swap.GetBuffer(0) }?;
        unsafe {
            gpu.device
                .CreateRenderTargetView(&backbuffer, None, Some(&mut self.view[0]))
        }?;
        Ok(())
    }

    pub fn view(
        &mut self,
        gpu: &Gpu,
        size: [u32; 2],
    ) -> Result<&[Option<ID3D11RenderTargetView>; 1]> {
        if size != self.size {
            self.view[0] = None;
            unsafe {
                self.swap.ResizeBuffers(
                    0,
                    size[0],
                    size[1],
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
            }?;
            self.create_view(gpu)?;
            self.size = size;
        }
        Ok(&self.view)
    }

    pub fn present(&self) -> Result<bool> {
        let status = unsafe { self.swap.Present(1, DXGI_PRESENT(0)) };
        status.ok().context("Presenting filtered frame")?;
        Ok(status == windows::Win32::Foundation::S_OK)
    }

    pub fn set_exclusion(&mut self, exclude: bool) -> Result<()> {
        if self.excluded == Some(exclude) {
            return Ok(());
        }
        let affinity = if exclude {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        let mut actual = 0;
        unsafe {
            SetWindowDisplayAffinity(self.window.0, affinity)?;
            GetWindowDisplayAffinity(self.window.0, &mut actual)?;
        }
        ensure!(
            actual == affinity.0,
            "Windows did not apply the requested capture exclusion"
        );
        self.excluded = Some(exclude);
        Ok(())
    }

    pub fn hide(&mut self) {
        if self.visible.take().is_some() {
            unsafe {
                let _ = ShowWindow(self.window.0, SW_HIDE);
            }
        }
    }

    pub fn place(&mut self, target: HWND, rect: Rect, pin: bool) -> Result<()> {
        let hwnd = self.window.0;
        let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        let should_be_topmost = pin || topmost(target);
        if topmost(hwnd) != should_be_topmost {
            unsafe {
                SetWindowPos(
                    hwnd,
                    Some(if should_be_topmost {
                        HWND_TOPMOST
                    } else {
                        HWND_NOTOPMOST
                    }),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | flags,
                )?;
            }
        }
        let previous = unsafe { GetWindow(target, GW_HWNDPREV) }.ok();
        let already_positioned = if pin {
            unsafe { GetWindow(hwnd, GW_HWNDPREV) }.is_err()
        } else {
            previous == Some(hwnd)
        };
        let insert_after = if already_positioned {
            flags |= SWP_NOZORDER;
            HWND_TOP
        } else if pin {
            HWND_TOPMOST
        } else {
            previous
                .filter(|&w| topmost(w) == should_be_topmost)
                .unwrap_or(if should_be_topmost {
                    HWND_TOPMOST
                } else {
                    HWND_TOP
                })
        };

        if self.visible == Some(rect) && already_positioned {
            return Ok(());
        }
        if self.visible.is_none() {
            flags |= SWP_SHOWWINDOW;
        }
        let [width, height] = rect.size();
        unsafe {
            SetWindowPos(
                hwnd,
                Some(insert_after),
                rect.left,
                rect.top,
                width as i32,
                height as i32,
                flags,
            )
        }
        .context("Positioning overlay")?;
        self.visible = Some(rect);
        Ok(())
    }
}
