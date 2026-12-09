use std::path::Path;

use windows::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM, TRUE},
    System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    },
    UI::WindowsAndMessaging::*,
};
use windows::core::{BOOL, PWSTR};

use crate::engine::tracker::{cloaked, target_pid};

#[derive(Clone)]
pub struct Window {
    pub id: isize,
    pub pid: u32,
    pub title: String,
    pub exe: String,
}

impl Window {
    pub fn label(&self) -> String {
        if self.exe.is_empty() {
            self.title.clone()
        } else {
            format!("{}  ·  {}", self.title, self.exe)
        }
    }
}

pub fn hwnd(id: isize) -> HWND {
    HWND(id as *mut _)
}

pub fn describe(hwnd: HWND) -> Option<Window> {
    let pid = target_pid(hwnd)?;
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
            || cloaked(hwnd)
        {
            return None;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return None;
        }
        let mut buffer = vec![0; len as usize + 1];
        let len = GetWindowTextW(hwnd, &mut buffer);
        let title = String::from_utf16_lossy(&buffer[..len as usize])
            .trim()
            .to_owned();
        if title.is_empty() {
            return None;
        }
        Some(Window {
            id: hwnd.0 as isize,
            pid,
            title,
            exe: process_name(pid).unwrap_or_default(),
        })
    }
}

fn process_name(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut path = vec![0_u16; 32_768];
        let mut len = path.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.ok()?;
        let path = String::from_utf16_lossy(&path[..len as usize]);
        Some(Path::new(&path).file_name()?.to_string_lossy().into_owned())
    }
}

pub fn list() -> Vec<Window> {
    unsafe extern "system" fn collect(hwnd: HWND, param: LPARAM) -> BOOL {
        if let Some(window) = describe(hwnd) {
            unsafe { &mut *(param.0 as *mut Vec<Window>) }.push(window);
        }
        TRUE
    }

    let mut windows: Vec<Window> = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(collect),
            LPARAM(&mut windows as *mut Vec<Window> as isize),
        );
    }
    windows.sort_by_key(|window| window.title.to_lowercase());
    windows
}
