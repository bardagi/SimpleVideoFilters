pub mod tracker;

mod capture;
mod d3d;
mod hotkeys;
mod overlay;
mod renderer;

use std::{
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use eframe::egui;
use windows::Win32::{
    Foundation::{HANDLE, HWND, WAIT_FAILED},
    Graphics::{Dxgi::*, Gdi::HMONITOR},
    System::{
        Threading::{GetCurrentThreadId, INFINITE},
        WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    },
    UI::WindowsAndMessaging::*,
};

use self::{
    capture::{
        FrameSource, Region,
        dda::{Dda, Output},
        wgc::{Wgc, has_border_control},
    },
    d3d::Gpu,
    hotkeys::*,
    overlay::Overlay,
    renderer::Renderer,
    tracker::{Geometry, Tracker, geometry, target_pid},
};
use crate::{
    filters::FilterParams,
    state::{Backend, Settings, Shared},
    winlist,
};

const TRACK_INTERVAL: Duration = Duration::from_millis(250);
const RETRY_INTERVAL: Duration = Duration::from_millis(750);
/// Longest time to block on Desktop Duplication, which cannot also wake for hotkeys or UI changes.
const DESKTOP_WAIT_MS: u32 = 16;

pub enum Command {
    Attach { id: isize, pid: u32 },
    Detach,
    Quit,
}

pub struct Engine {
    tx: Sender<Command>,
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(shared: Shared, ui: egui::Context) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("WindowFilter engine".into())
            .spawn(move || {
                let mut msg = MSG::default();
                unsafe {
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                }
                let _ = ready_tx.send(unsafe { GetCurrentThreadId() });
                if let Err(error) = run(&rx, shared.clone(), ui.clone()) {
                    log::error!("Engine stopped: {error:#}");
                    shared.lock().status.message = format!("Capture engine stopped. {error:#}");
                    ui.request_repaint();
                }
            })?;
        Ok(Self {
            tx,
            thread_id: ready_rx.recv().context("Capture thread startup")?,
            worker: Some(worker),
        })
    }

    pub fn send(&self, command: Command) -> Result<()> {
        self.tx.send(command).context("Capture thread stopped")?;
        self.wake();
        Ok(())
    }

    pub fn wake(&self) {
        if let Err(error) = unsafe {
            PostThreadMessageW(
                self.thread_id,
                WM_APP,
                Default::default(),
                Default::default(),
            )
        } {
            log::warn!("Waking capture thread: {error}");
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.send(Command::Quit);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Apartment;

impl Apartment {
    fn initialize() -> Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.context("Initializing Windows Runtime")?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            RoUninitialize();
        }
    }
}

enum Capture {
    Desktop(Dda),
    Window(Wgc),
}

impl Capture {
    fn source(&mut self) -> &mut dyn FrameSource {
        match self {
            Self::Desktop(source) => source,
            Self::Window(source) => source,
        }
    }

    /// Restarts capture so the next poll delivers a complete frame, even from a static window.
    fn restart(&mut self, gpu: &Gpu, hwnd: HWND) -> Result<()> {
        match self {
            Self::Desktop(dda) => dda.restart(gpu),
            Self::Window(wgc) => {
                *wgc = Wgc::new(gpu, hwnd)?;
                Ok(())
            }
        }
    }
}

struct Session {
    backend: Backend,
    overlay: Overlay,
    capture: Capture,
    renderer: Renderer,
    gpu: Gpu,
    last_region: Option<Region>,
    started: Instant,
    fps_since: Instant,
    frames: u32,
    notice: String,
}

impl Session {
    fn new(backend: Backend, hwnd: HWND, geometry: Geometry, settings: Settings) -> Result<Self> {
        let (gpu, desktop) = if backend == Backend::DesktopDuplication {
            let output = Output::find(geometry.monitor)?;
            let gpu = Gpu::hardware(Some(&output.adapter))?;
            (gpu, Some(output))
        } else {
            (Gpu::hardware(None)?, None)
        };
        let size = geometry.area.size();
        let mut overlay = Overlay::new(&gpu, size)?;
        let notice = match overlay.set_exclusion(desktop.is_some() || settings.exclude) {
            Ok(()) => String::new(),
            Err(error) if desktop.is_some() => {
                return Err(error)
                    .context("Desktop Duplication requires overlay capture exclusion");
            }
            Err(error) => format!("Capture exclusion unavailable. {error:#}"),
        };
        let renderer = Renderer::new(&gpu)?;
        let capture = if let Some(output) = desktop {
            Capture::Desktop(Dda::new(&gpu, output)?)
        } else {
            Capture::Window(Wgc::new(&gpu, hwnd)?)
        };
        let now = Instant::now();
        Ok(Self {
            backend,
            overlay,
            capture,
            renderer,
            gpu,
            last_region: None,
            started: now,
            fps_since: now,
            frames: 0,
            notice,
        })
    }

    fn open(
        preferred: Backend,
        hwnd: HWND,
        geometry: Geometry,
        settings: Settings,
    ) -> Result<Self> {
        let backup = if preferred == Backend::DesktopDuplication {
            Backend::WindowCapture
        } else {
            Backend::DesktopDuplication
        };
        match Self::new(preferred, hwnd, geometry, settings) {
            Ok(session) => Ok(session),
            Err(first) => {
                log::warn!("{} could not start: {first:#}", preferred.label());
                match Self::new(backup, hwnd, geometry, settings) {
                    Ok(mut session) => {
                        let fallback = format!("{} unavailable. {first:#}", preferred.label());
                        session.notice = [fallback, session.notice]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ");
                        Ok(session)
                    }
                    Err(second) => {
                        let message = format!(
                            "{} failed. {first:#}\n{} failed. {second:#}",
                            preferred.label(),
                            backup.label()
                        );
                        // Keep a transient HRESULT in the error chain so the engine can retry.
                        Err(if recoverable(&first) { first } else { second }.context(message))
                    }
                }
            }
        }
    }

    fn switch_monitor(&mut self, monitor: HMONITOR) -> Result<bool> {
        let Capture::Desktop(dda) = &mut self.capture else {
            return Ok(false);
        };
        if dda.output.monitor == monitor {
            return Ok(true);
        }
        let output = Output::find(monitor)?;
        let current = unsafe { dda.output.adapter.GetDesc1()? }.AdapterLuid;
        let next = unsafe { output.adapter.GetDesc1()? }.AdapterLuid;
        if current != next {
            return Ok(false);
        }
        self.overlay.hide();
        *dda = Dda::new(&self.gpu, output)?;
        self.last_region = None;
        Ok(true)
    }

    fn restart_capture(&mut self, hwnd: HWND) -> Result<()> {
        self.capture.restart(&self.gpu, hwnd)?;
        self.last_region = None;
        Ok(())
    }

    fn update_exclusion(&mut self, exclude: bool) {
        if self.backend == Backend::WindowCapture {
            self.notice = match self.overlay.set_exclusion(exclude) {
                Ok(()) => String::new(),
                Err(error) => format!("Capture exclusion unavailable. {error:#}"),
            };
        }
    }

    fn tick(
        &mut self,
        hwnd: HWND,
        geometry: Geometry,
        settings: Settings,
        params: FilterParams,
        dirty: bool,
        restack: bool,
    ) -> Result<Tick> {
        let source = self.capture.source();
        let Some(region) = source.region(geometry) else {
            self.overlay.hide();
            return Ok(Tick::OutsideMonitor);
        };
        let copied = source.poll(&self.gpu, &mut self.renderer, region)?;
        let ready = copied
            || self
                .last_region
                .is_some_and(|last| last.source == region.source);
        if !ready {
            self.overlay.hide();
            return Ok(Tick::Waiting);
        }
        let region_changed = self.last_region != Some(region);
        if copied {
            self.frames = self.frames.saturating_add(1);
        }
        let mut presented = false;
        if copied || dirty || region_changed || params.animated() {
            let mut params = params;
            // Wrapping keeps frame counts exact in the shader's 32-bit floats.
            params.time = (self.started.elapsed().as_secs_f64() % 3600.0) as f32;
            let view = self.overlay.view(&self.gpu, region.screen.size())?;
            self.renderer
                .draw(&self.gpu, view, region.screen.size(), params)?;
            presented = self.overlay.present()?;
        }
        if dirty || restack || region_changed {
            self.overlay.place(hwnd, region.screen, settings.pin)?;
        }
        self.last_region = Some(region);
        Ok(Tick::Active {
            size: region.source.size(),
            presented,
        })
    }

    fn fps(&mut self, now: Instant) -> Option<f32> {
        let elapsed = now.duration_since(self.fps_since);
        (elapsed >= Duration::from_secs(1)).then(|| {
            self.fps_since = now;
            std::mem::take(&mut self.frames) as f32 / elapsed.as_secs_f32()
        })
    }
}

enum Tick {
    Waiting,
    OutsideMonitor,
    Active { size: [u32; 2], presented: bool },
}

/// What the engine waits for before its next tick, for at most the given number of milliseconds.
enum Wait {
    Messages(u32),
    Frame(HANDLE, u32),
    Desktop(u32),
}

struct Attachment {
    tracker: Tracker,
    session: Option<Session>,
    geometry: Option<Geometry>,
    monitor: Option<HMONITOR>,
    retry_at: Option<Instant>,
    attempted: bool,
    /// Restart capture before the next session tick.
    refresh: bool,
}

struct Runtime {
    shared: Shared,
    ui: egui::Context,
    attachment: Option<Attachment>,
    settings: Settings,
    params: FilterParams,
    bypass: bool,
    auto_backend: Backend,
    next_track: Instant,
}

impl Runtime {
    fn status(&self, message: String, backend: Option<Backend>, size: [u32; 2], fps: Option<f32>) {
        let mut app = self.shared.lock();
        let status = &mut app.status;
        let fps = fps.unwrap_or(if status.backend == backend && status.size == size {
            status.fps
        } else {
            0.0
        });
        if status.message != message
            || status.backend != backend
            || status.size != size
            || status.fps != fps
        {
            status.message = message;
            status.backend = backend;
            status.size = size;
            status.fps = fps;
            drop(app);
            self.ui.request_repaint();
        }
    }

    fn attach(&mut self, hwnd: HWND, pid: u32) {
        if target_pid(hwnd) != Some(pid) {
            self.status(
                "This window is no longer available.".into(),
                None,
                [0; 2],
                None,
            );
            return;
        }
        if self.attachment.as_ref().is_some_and(|current| {
            current.tracker.hwnd == hwnd && current.tracker.pid == pid && current.session.is_some()
        }) {
            return;
        }
        self.attachment = None;
        self.attachment = Some(Attachment {
            tracker: Tracker::new(hwnd, pid),
            session: None,
            geometry: None,
            monitor: None,
            retry_at: None,
            attempted: false,
            refresh: false,
        });
        {
            let mut app = self.shared.lock();
            app.target = Some(hwnd.0 as isize);
            app.bypass = false;
        }
        self.shared.mark_dirty();
        self.next_track = Instant::now();
        self.status("Starting capture…".into(), None, [0; 2], None);
    }

    fn detach(&mut self, message: &str) {
        self.attachment = None;
        {
            let mut app = self.shared.lock();
            app.target = None;
            app.bypass = false;
        }
        self.shared.mark_dirty();
        self.status(message.into(), None, [0; 2], None);
    }

    fn hotkey(&mut self, id: usize) {
        match id {
            ATTACH_FOREGROUND => {
                let hwnd = unsafe { GetForegroundWindow() };
                if self
                    .attachment
                    .as_ref()
                    .is_some_and(|current| current.tracker.hwnd == hwnd)
                {
                    self.detach("Detached.");
                } else if let Some(window) = winlist::describe(hwnd) {
                    self.attach(hwnd, window.pid);
                }
            }
            DETACH => self.detach("Detached."),
            BYPASS | NEXT | PREVIOUS => {
                let mut app = self.shared.lock();
                match id {
                    BYPASS if app.target.is_some() => app.bypass = !app.bypass,
                    NEXT => {
                        let next = (app.prefs.preset_index + 1) % app.presets.len();
                        app.select_preset(next);
                    }
                    PREVIOUS => {
                        let previous =
                            (app.prefs.preset_index + app.presets.len() - 1) % app.presets.len();
                        app.select_preset(previous);
                    }
                    _ => {}
                }
                self.shared.mark_dirty();
                self.ui.request_repaint();
            }
            _ => {}
        }
    }

    fn tick(&mut self) -> Wait {
        let dirty = self.shared.take_dirty();
        let previous = self.settings;
        let was_bypassed = self.bypass;
        if dirty {
            let app = self.shared.lock();
            self.settings = app.prefs.settings;
            self.params = app.prefs.params;
            self.bypass = app.bypass;
        }

        let Some(attachment) = &mut self.attachment else {
            return Wait::Messages(INFINITE);
        };
        let now = Instant::now();
        let track =
            attachment.tracker.take_change() || now >= self.next_track || previous != self.settings;
        let hwnd = attachment.tracker.hwnd;
        if track {
            self.next_track = now + TRACK_INTERVAL;
            if !attachment.tracker.alive() {
                self.detach("The target window closed.");
                return Wait::Messages(INFINITE);
            }
            match geometry(hwnd, self.settings) {
                Ok(geometry) => attachment.geometry = geometry,
                Err(error) => {
                    log::warn!("Tracking window: {error:#}");
                    attachment.geometry = None;
                }
            }
        }

        let previous_geometry = attachment.monitor;
        let geometry_settings_changed =
            previous.area != self.settings.area || previous.crop != self.settings.crop;
        if previous.backend != self.settings.backend {
            attachment.session = None;
        }
        if previous.backend != self.settings.backend || geometry_settings_changed {
            // A static window sends no frame after a crop edit. Restarting capture delivers one
            // without rebuilding the device and overlay.
            attachment.refresh = true;
            attachment.attempted = false;
            attachment.retry_at = None;
        }

        let want = if self.settings.backend == Backend::Auto {
            self.auto_backend
        } else {
            self.settings.backend
        };
        let geometry = match attachment.geometry.filter(|_| !self.bypass) {
            Some(geometry) => geometry,
            None => {
                let backend = attachment.session.as_mut().map(|session| {
                    session.overlay.hide();
                    session.backend
                });
                let message = if self.bypass {
                    "Filter bypassed."
                } else {
                    "Target window is hidden or minimized."
                };
                self.status(message.into(), backend, [0; 2], None);
                return Wait::Messages(250);
            }
        };

        if previous_geometry.is_some_and(|monitor| monitor != geometry.monitor) {
            let keep = match &mut attachment.session {
                Some(session) if session.backend == Backend::WindowCapture => {
                    want == Backend::WindowCapture
                }
                Some(session) => session
                    .switch_monitor(geometry.monitor)
                    .unwrap_or_else(|error| {
                        log::warn!("Switching duplication monitor: {error:#}");
                        false
                    }),
                None => false,
            };
            if !keep {
                attachment.session = None;
                attachment.attempted = false;
                attachment.retry_at = None;
            }
        }
        attachment.monitor = Some(geometry.monitor);

        let retry = attachment.retry_at.is_some_and(|at| now >= at);
        if attachment.session.is_none() && (!attachment.attempted || retry) {
            attachment.attempted = true;
            attachment.retry_at = None;
            match Session::open(want, hwnd, geometry, self.settings) {
                Ok(session) => {
                    attachment.session = Some(session);
                    attachment.refresh = false;
                }
                Err(error) => {
                    log::warn!("No capture backend available: {error:#}");
                    // A mode switch, locked desktop or GPU reset can temporarily disable both APIs.
                    if retry || recoverable(&error) {
                        attachment.retry_at = Some(Instant::now() + RETRY_INTERVAL);
                    }
                    self.status(error.to_string(), None, [0; 2], None);
                    return Wait::Messages(250);
                }
            }
        }

        let Some(session) = &mut attachment.session else {
            return Wait::Messages(250);
        };
        if previous.exclude != self.settings.exclude {
            session.update_exclusion(self.settings.exclude);
        }
        let backend = session.backend;
        let restart = if std::mem::take(&mut attachment.refresh) {
            session.restart_capture(hwnd)
        } else {
            Ok(())
        };
        let tick = restart.and_then(|()| {
            session.tick(
                hwnd,
                geometry,
                self.settings,
                self.params,
                dirty || was_bypassed,
                track,
            )
        });
        let until_track = self
            .next_track
            .saturating_duration_since(Instant::now())
            .as_millis() as u32
            + 1;
        let next_frame = match session.capture.source().event() {
            Some(event) => Wait::Frame(event, until_track),
            None => Wait::Desktop(until_track.min(DESKTOP_WAIT_MS)),
        };
        let (message, size, wait) = match tick {
            Ok(Tick::Active {
                size,
                presented: true,
            }) => ("Filtering.", size, Wait::Messages(0)),
            Ok(Tick::Active { size, .. }) => ("Filtering.", size, next_frame),
            Ok(Tick::Waiting) => ("Waiting for a capture frame…", [0; 2], next_frame),
            Ok(Tick::OutsideMonitor) => (
                "The selected area is outside the capture monitor.",
                [0; 2],
                Wait::Messages(until_track),
            ),
            Err(error) => {
                log::warn!("Capture interrupted: {error:#}");
                attachment.session = None;
                attachment.retry_at = Some(Instant::now() + RETRY_INTERVAL);
                self.status(
                    format!("Capture interrupted. Reconnecting… {error:#}"),
                    Some(backend),
                    [0; 2],
                    None,
                );
                return Wait::Messages(250);
            }
        };
        let fps = session.fps(Instant::now());
        let message = if session.notice.is_empty() {
            message.into()
        } else {
            format!("{message} {}", session.notice)
        };
        self.status(message, Some(backend), size, fps);
        wait
    }

    fn wait(&mut self, wait: Wait) -> Result<()> {
        let (timeout, event) = match wait {
            Wait::Messages(timeout) => (timeout, None),
            Wait::Frame(event, timeout) => (timeout, Some(event)),
            Wait::Desktop(timeout) => {
                // Desktop Duplication has no wait handle, so block in it only while no message is queued.
                let queued = unsafe { GetQueueStatus(QS_ALLINPUT) } >> 16 != 0;
                if !queued
                    && let Some(Session {
                        capture: Capture::Desktop(dda),
                        ..
                    }) = self
                        .attachment
                        .as_mut()
                        .and_then(|attachment| attachment.session.as_mut())
                    && dda.wait(timeout)
                {
                    return Ok(());
                }
                (timeout, None)
            }
        };
        let wait = unsafe {
            MsgWaitForMultipleObjectsEx(
                Some(event.as_slice()),
                timeout,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if wait == WAIT_FAILED {
            return Err(windows::core::Error::from_thread())
                .context("Waiting for capture messages");
        }
        Ok(())
    }
}

fn recoverable(error: &anyhow::Error) -> bool {
    error
        .chain()
        .filter_map(|error| error.downcast_ref::<windows::core::Error>())
        .any(|error| {
            matches!(
                error.code(),
                DXGI_ERROR_ACCESS_LOST
                    | DXGI_ERROR_DEVICE_REMOVED
                    | DXGI_ERROR_DEVICE_RESET
                    | DXGI_ERROR_MODE_CHANGE_IN_PROGRESS
            )
        })
}

fn run(rx: &Receiver<Command>, shared: Shared, ui: egui::Context) -> Result<()> {
    let _apartment = Apartment::initialize()?;
    overlay::register_class()?;
    let (_hotkeys, hotkey_status) = Hotkeys::new();
    shared.lock().status.hotkeys = hotkey_status;
    ui.request_repaint();
    let auto_backend = if has_border_control() {
        Backend::WindowCapture
    } else {
        Backend::DesktopDuplication
    };
    let mut runtime = Runtime {
        shared,
        ui,
        attachment: None,
        auto_backend,
        settings: Settings::default(),
        params: FilterParams::default(),
        bypass: false,
        next_track: Instant::now(),
    };

    let mut msg = MSG::default();
    loop {
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            match msg.message {
                WM_QUIT => return Ok(()),
                WM_HOTKEY => runtime.hotkey(msg.wParam.0),
                _ => unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                },
            }
        }
        loop {
            match rx.try_recv() {
                Ok(Command::Attach { id, pid }) => runtime.attach(winlist::hwnd(id), pid),
                Ok(Command::Detach) => runtime.detach("Detached."),
                Ok(Command::Quit) | Err(TryRecvError::Disconnected) => return Ok(()),
                Err(TryRecvError::Empty) => break,
            }
        }

        let wait = runtime.tick();
        runtime.wait(wait)?;
    }
}
