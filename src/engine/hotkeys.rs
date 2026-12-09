use windows::Win32::UI::Input::KeyboardAndMouse::*;

pub const ATTACH_FOREGROUND: usize = 1;
pub const PREVIOUS: usize = 2;
pub const NEXT: usize = 3;
pub const BYPASS: usize = 4;
pub const DETACH: usize = 5;

pub struct Hotkeys {
    ids: Vec<i32>,
}

impl Hotkeys {
    pub fn new() -> (Self, String) {
        let modifiers = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
        let choices = [
            (ATTACH_FOREGROUND, b'F'.into(), "Ctrl+Alt+F"),
            (PREVIOUS, VK_LEFT.0 as u32, "Ctrl+Alt+Left"),
            (NEXT, VK_RIGHT.0 as u32, "Ctrl+Alt+Right"),
            (BYPASS, b'B'.into(), "Ctrl+Alt+B"),
            (DETACH, b'D'.into(), "Ctrl+Alt+D"),
        ];
        let mut ids = Vec::new();
        let mut failed = Vec::new();
        for (id, key, label) in choices {
            match unsafe { RegisterHotKey(None, id as i32, modifiers, key) } {
                Ok(()) => ids.push(id as i32),
                Err(error) => {
                    log::warn!("Registering {label}: {error}");
                    failed.push(label);
                }
            }
        }
        let status = if failed.is_empty() {
            String::new()
        } else {
            format!("Unavailable shortcuts: {}", failed.join(", "))
        };
        (Self { ids }, status)
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        for &id in &self.ids {
            unsafe {
                let _ = UnregisterHotKey(None, id);
            }
        }
    }
}
