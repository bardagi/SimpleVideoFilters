use std::{cell::Cell, mem::size_of};

use anyhow::{Context, Result, ensure};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::{
        Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        Gdi::{ClientToScreen, HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
    },
    UI::{Accessibility::*, WindowsAndMessaging::*},
};

use crate::state::{Area, Crop, Settings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

impl Rect {
    pub fn size(self) -> [u32; 2] {
        [
            (self.right - self.left).max(0) as u32,
            (self.bottom - self.top).max(0) as u32,
        ]
    }

    pub fn from_size(x: i32, y: i32, [width, height]: [u32; 2]) -> Self {
        Self {
            left: x,
            top: y,
            right: x + width as i32,
            bottom: y + height as i32,
        }
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let rect = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (!rect.size().contains(&0)).then_some(rect)
    }

    pub fn relative_to(self, origin: Self) -> Self {
        Self::from_size(self.left - origin.left, self.top - origin.top, self.size())
    }

    fn inset(self, crop: Crop) -> Self {
        let [width, height] = self.size();
        let left = crop.left.min(width.saturating_sub(1));
        let top = crop.top.min(height.saturating_sub(1));
        let right = crop.right.min(width.saturating_sub(left + 1));
        let bottom = crop.bottom.min(height.saturating_sub(top + 1));
        Self {
            left: self.left + left as i32,
            top: self.top + top as i32,
            right: self.right - right as i32,
            bottom: self.bottom - bottom as i32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub frame: Rect,
    pub area: Rect,
    pub monitor: HMONITOR,
}

pub fn cloaked(hwnd: HWND) -> bool {
    let mut value = 0_u32;
    unsafe {
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut value as *mut u32).cast(),
            size_of::<u32>() as u32,
        );
    }
    value != 0
}

pub fn target_pid(hwnd: HWND) -> Option<u32> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0 && pid != std::process::id()).then_some(pid)
}

pub fn topmost(hwnd: HWND) -> bool {
    unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 }
}

pub fn geometry(hwnd: HWND, settings: Settings) -> Result<Option<Geometry>> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || cloaked(hwnd) {
            return Ok(None);
        }
        let mut frame = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut frame as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
        .is_err()
        {
            GetWindowRect(hwnd, &mut frame).context("Reading window bounds")?;
        }
        let frame = Rect::from(frame);
        if frame.size().contains(&0) {
            return Ok(None);
        }
        let area = match settings.area {
            Area::WholeWindow => frame,
            Area::ClientArea => {
                let mut client = RECT::default();
                GetClientRect(hwnd, &mut client).context("Reading client bounds")?;
                let mut origin = POINT {
                    x: client.left,
                    y: client.top,
                };
                let mut end = POINT {
                    x: client.right,
                    y: client.bottom,
                };
                ensure!(
                    ClientToScreen(hwnd, &mut origin).as_bool()
                        && ClientToScreen(hwnd, &mut end).as_bool(),
                    "Mapping client bounds to the desktop"
                );
                let client = Rect {
                    left: origin.x,
                    top: origin.y,
                    right: end.x,
                    bottom: end.y,
                };
                let Some(client) = client.intersect(frame) else {
                    return Ok(None);
                };
                client
            }
        };
        let monitor = MonitorFromPoint(
            POINT {
                x: frame.left + (frame.right - frame.left) / 2,
                y: frame.top + (frame.bottom - frame.top) / 2,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        Ok(Some(Geometry {
            frame,
            area: area.inset(settings.crop),
            monitor,
        }))
    }
}

thread_local! {
    static TARGET: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static CHANGED: Cell<bool> = const { Cell::new(false) };
    static DESTROYED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        CHANGED.set(true);
    } else if TARGET.get() == hwnd && object == OBJID_WINDOW.0 && child == 0 {
        CHANGED.set(true);
        if event == EVENT_OBJECT_DESTROY {
            DESTROYED.set(true);
        }
    }
}

pub struct Tracker {
    hooks: Vec<HWINEVENTHOOK>,
    pub hwnd: HWND,
    pub pid: u32,
}

impl Tracker {
    pub fn new(hwnd: HWND, pid: u32) -> Self {
        TARGET.set(hwnd);
        CHANGED.set(true);
        DESTROYED.set(false);
        let hooks = [
            (
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                pid,
            ),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, pid),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, pid),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, pid),
            (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND, pid),
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, 0),
        ]
        .into_iter()
        .filter_map(|(start, end, process)| {
            let hook = unsafe {
                SetWinEventHook(
                    start,
                    end,
                    None,
                    Some(event),
                    process,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if hook.0.is_null() {
                log::warn!("Could not register WinEvent hook {start:#x}–{end:#x}");
                None
            } else {
                Some(hook)
            }
        })
        .collect();

        Self { hooks, hwnd, pid }
    }

    pub fn take_change(&self) -> bool {
        CHANGED.replace(false)
    }

    pub fn alive(&self) -> bool {
        !DESTROYED.get() && target_pid(self.hwnd) == Some(self.pid)
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        for &hook in &self.hooks {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        TARGET.set(HWND::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_area_is_clipped_before_cropping() {
        let frame = Rect::from_size(-80, 300, [100, 70]);
        let client = Rect::from_size(-85, 320, [100, 70])
            .intersect(frame)
            .unwrap();
        assert_eq!(client, Rect::from_size(-80, 320, [95, 50]));
        let clipped = client.inset(Crop {
            top: u32::MAX,
            right: 8,
            bottom: 0,
            left: 3,
        });
        assert_eq!(clipped.relative_to(frame), Rect::from_size(3, 69, [84, 1]));
    }

    #[test]
    fn oversize_insets_leave_one_pixel() {
        let frame = Rect::from_size(10, -80, [3, 4]);
        let crop = Crop {
            left: 999,
            right: u32::MAX,
            top: u32::MAX,
            bottom: 99,
        };
        assert_eq!(frame.inset(crop), Rect::from_size(12, -77, [1, 1]));
        assert!(
            frame
                .intersect(Rect::from_size(13, -80, [10, 10]))
                .is_none()
        );
    }
}
