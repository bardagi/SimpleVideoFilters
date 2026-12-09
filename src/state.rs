use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::filters::{FilterParams, Preset, builtins};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Backend {
    #[default]
    Auto,
    DesktopDuplication,
    WindowCapture,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::DesktopDuplication => "Desktop Duplication",
            Self::WindowCapture => "Window Capture",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Area {
    #[default]
    WholeWindow,
    ClientArea,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Crop {
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
    pub left: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub backend: Backend,
    pub area: Area,
    pub crop: Crop,
    pub pin: bool,
    pub exclude: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub settings: Settings,
    pub params: FilterParams,
    pub preset_index: usize,
    pub custom_presets: Vec<Preset>,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub message: String,
    pub backend: Option<Backend>,
    pub fps: f32,
    pub size: [u32; 2],
    pub hotkeys: String,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            message: "Choose a window to attach.".into(),
            backend: None,
            fps: 0.0,
            size: [0; 2],
            hotkeys: String::new(),
        }
    }
}

pub struct AppState {
    pub prefs: Preferences,
    pub presets: Vec<Preset>,
    pub target: Option<isize>,
    pub bypass: bool,
    pub status: Status,
}

impl AppState {
    pub fn select_preset(&mut self, index: usize) {
        if let Some(preset) = self.presets.get(index) {
            self.prefs.preset_index = index;
            self.prefs.params = preset.params;
        }
    }
}

#[derive(Clone)]
pub struct Shared(Arc<SharedState>);

struct SharedState {
    state: Mutex<AppState>,
    dirty: AtomicBool,
}

impl Shared {
    pub fn new(mut prefs: Preferences) -> Self {
        let mut presets = builtins();
        presets.extend(prefs.custom_presets.iter().cloned());
        prefs.preset_index = prefs.preset_index.min(presets.len() - 1);
        Self(Arc::new(SharedState {
            state: Mutex::new(AppState {
                prefs,
                presets,
                target: None,
                bypass: false,
                status: Status::default(),
            }),
            dirty: AtomicBool::new(true),
        }))
    }

    pub fn lock(&self) -> MutexGuard<'_, AppState> {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub fn mark_dirty(&self) {
        self.0.dirty.store(true, Ordering::Release);
    }

    pub fn take_dirty(&self) -> bool {
        self.0.dirty.swap(false, Ordering::AcqRel)
    }
}
