use eframe::egui::{
    self, Button, CentralPanel, ComboBox, Frame, Label, RichText, ScrollArea, Ui, vec2,
};

use super::controls::{FilterTab, capture_settings, filters};
use crate::{
    config,
    engine::{Command, Engine},
    filters::Preset,
    state::{AppState, Backend, Shared, Status},
    winlist::{self, Window},
};

pub struct Panel {
    shared: Shared,
    engine: Engine,
    windows: Vec<Window>,
    selected: Option<(isize, u32)>,
    attached: Option<isize>,
    attached_label: Option<String>,
    filter_tab: FilterTab,
    preset_name: Option<String>,
    config_message: String,
    save_on_exit: bool,
}

impl Panel {
    pub fn new(shared: Shared, engine: Engine, load_error: Option<String>) -> Self {
        Self {
            shared,
            engine,
            windows: winlist::list(),
            selected: None,
            attached: None,
            attached_label: None,
            filter_tab: FilterTab::default(),
            preset_name: None,
            save_on_exit: load_error.is_none(),
            config_message: load_error.unwrap_or_default(),
        }
    }

    fn refresh_windows(&mut self) {
        self.windows = winlist::list();
        if !self
            .windows
            .iter()
            .any(|window| self.selected == Some((window.id, window.pid)))
        {
            self.selected = None;
        }
    }

    fn sync_attached_window(&mut self, attached: Option<isize>) {
        if self.attached == attached {
            return;
        }
        self.attached = attached;
        self.attached_label = attached.and_then(|id| {
            let window = winlist::describe(winlist::hwnd(id))
                .or_else(|| self.windows.iter().find(|window| window.id == id).cloned())?;
            let key = (window.id, window.pid);
            let label = window.label();
            if !self
                .windows
                .iter()
                .any(|window| (window.id, window.pid) == key)
            {
                self.windows.push(window);
            }
            self.selected = Some(key);
            Some(label)
        });
    }

    fn save(&mut self) {
        let prefs = self.shared.lock().prefs.clone();
        match config::save(&prefs) {
            Ok(()) => {
                self.save_on_exit = true;
                self.config_message.clear();
            }
            Err(error) => {
                log::error!("Saving settings: {error:#}");
                self.config_message = format!("Could not save settings. {error:#}");
            }
        }
    }

    fn window_controls(&mut self, ui: &mut Ui, status: &Status, mut bypass: bool) {
        let heading = ui.heading("Target window");
        let selected = self
            .windows
            .iter()
            .find(|window| self.selected == Some((window.id, window.pid)));
        let label = selected.map_or_else(
            || {
                if self.windows.is_empty() {
                    "No available windows".into()
                } else {
                    "Select a window".into()
                }
            },
            Window::label,
        );
        ComboBox::from_id_salt("target")
            .selected_text(&label)
            .width(ui.available_width())
            .truncate()
            .show_ui(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for window in &self.windows {
                    let label = window.label();
                    ui.selectable_value(&mut self.selected, Some((window.id, window.pid)), &label)
                        .on_hover_text(label);
                }
            })
            .response
            .labelled_by(heading.id)
            .on_hover_text(label);

        let mut command = None;
        let selected_is_attached = self
            .selected
            .map(|(id, _)| id)
            .is_some_and(|id| self.attached == Some(id));
        ui.horizontal_wrapped(|ui| {
            let can_attach =
                self.selected.is_some() && (!selected_is_attached || status.backend.is_none());
            let label = if self.attached.is_some() && !selected_is_attached {
                "Switch window"
            } else {
                "Attach"
            };
            let attach =
                Button::new(RichText::new(label).strong()).fill(ui.visuals().selection.bg_fill);
            if ui
                .add_enabled(can_attach, attach)
                .on_hover_text("Ctrl+Alt+F attaches to the foreground window")
                .clicked()
                && let Some((id, pid)) = self.selected
            {
                command = Some(Command::Attach { id, pid });
            }
            if ui
                .add_enabled(self.attached.is_some(), Button::new("Detach"))
                .on_hover_text("Ctrl+Alt+D")
                .clicked()
            {
                command = Some(Command::Detach);
            }
            if ui
                .button("Refresh")
                .on_hover_text("Refresh the window list")
                .clicked()
            {
                self.refresh_windows();
            }
            if ui
                .add_enabled(
                    self.attached.is_some(),
                    egui::Checkbox::new(&mut bypass, "Bypass filter"),
                )
                .on_hover_text("Ctrl+Alt+B")
                .changed()
            {
                self.shared.lock().bypass = bypass;
                self.shared.mark_dirty();
                self.engine.wake();
            }
        });

        ui.separator();
        if !selected_is_attached && let Some(label) = &self.attached_label {
            ui.add(Label::new(format!("Attached to {label}")).truncate())
                .on_hover_text(label);
        }
        ui.label(&status.message);
        if let Some(backend) = status.backend {
            ui.horizontal_wrapped(|ui| {
                ui.strong(backend.label());
                if status.size != [0, 0] {
                    ui.weak(format!(
                        "{} × {}  ·  {:.1} capture fps",
                        status.size[0], status.size[1], status.fps
                    ));
                }
            });
        }
        if !status.hotkeys.is_empty() {
            ui.label(&status.hotkeys);
        }
        if let Some(command) = command
            && let Err(error) = self.engine.send(command)
        {
            self.shared.lock().status.message = format!("Capture engine unavailable. {error:#}");
            ui.ctx().request_repaint();
        }
    }

    fn preset_controls(&mut self, ui: &mut Ui, app: &mut AppState) -> bool {
        let heading = ui.heading("Filter preset");
        let mut active = app.prefs.preset_index;
        let custom_start = app.presets.len() - app.prefs.custom_presets.len();
        let name = &app.presets[active].name;
        ComboBox::from_id_salt("preset")
            .selected_text(name)
            .width(ui.available_width())
            .truncate()
            .height(330.0)
            .show_ui(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for (index, preset) in app.presets.iter().enumerate() {
                    if index == custom_start {
                        ui.separator();
                        ui.weak("Custom presets");
                    }
                    ui.selectable_value(&mut active, index, &preset.name)
                        .on_hover_text(&preset.name);
                }
            })
            .response
            .labelled_by(heading.id)
            .on_hover_text(name);
        if active != app.prefs.preset_index {
            app.select_preset(active);
        }

        let mut open_save = false;
        ui.horizontal_wrapped(|ui| {
            let count = app.presets.len();
            if ui
                .button("Previous")
                .on_hover_text("Ctrl+Alt+Left")
                .clicked()
            {
                app.select_preset((app.prefs.preset_index + count - 1) % count);
            }
            if ui.button("Next").on_hover_text("Ctrl+Alt+Right").clicked() {
                app.select_preset((app.prefs.preset_index + 1) % count);
            }

            let edited = app.prefs.params != app.presets[app.prefs.preset_index].params;
            if ui
                .add_enabled(edited, Button::new("Reset"))
                .on_hover_text("Restore the selected preset’s values")
                .clicked()
            {
                app.select_preset(app.prefs.preset_index);
            }
            if self.preset_name.is_none() && ui.button("Save as preset…").clicked() {
                self.preset_name = Some(String::new());
                open_save = true;
            }
        });

        let mut saved = false;
        if let Some(name) = &mut self.preset_name {
            let caption = ui.label("Preset name");
            let field = ui
                .add(egui::TextEdit::singleline(name).desired_width(ui.available_width()))
                .labelled_by(caption.id);
            if open_save {
                field.request_focus();
            }

            let name = name.trim();
            let duplicate = app
                .presets
                .iter()
                .any(|preset| preset.name.eq_ignore_ascii_case(name));
            if duplicate {
                ui.label("A preset with this name already exists.");
            }
            let submit =
                field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let mut cancel = ui.input(|input| input.key_pressed(egui::Key::Escape));
            ui.horizontal(|ui| {
                let valid = !name.is_empty() && !duplicate;
                if (ui.add_enabled(valid, Button::new("Save preset")).clicked() || submit) && valid
                {
                    let preset = Preset {
                        name: name.to_owned(),
                        params: app.prefs.params,
                    };
                    app.presets.push(preset.clone());
                    app.prefs.custom_presets.push(preset);
                    app.prefs.preset_index = app.presets.len() - 1;
                    saved = true;
                }
                cancel |= ui.button("Cancel").clicked();
            });
            if saved || cancel {
                self.preset_name = None;
            }
        }
        if !self.config_message.is_empty() {
            ui.label(&self.config_message);
        }
        saved
    }

    fn content(&mut self, ui: &mut Ui) {
        let (target, bypass, status) = {
            let app = self.shared.lock();
            (app.target, app.bypass, app.status.clone())
        };
        self.sync_attached_window(target);
        section(ui, |ui| self.window_controls(ui, &status, bypass));
        ui.add_space(6.0);

        let shared = self.shared.clone();
        let (changed, save) = {
            let mut app = shared.lock();
            let previous = (app.prefs.settings, app.prefs.params, app.prefs.preset_index);
            let save = section(ui, |ui| self.preset_controls(ui, &mut app));
            ui.add_space(6.0);
            section(ui, |ui| {
                ui.heading("Capture settings");
                let desktop_active = status.backend == Some(Backend::DesktopDuplication);
                capture_settings(ui, &mut app.prefs.settings, desktop_active);
            });
            ui.add_space(6.0);
            section(ui, |ui| {
                filters(ui, &mut self.filter_tab, &mut app.prefs.params)
            });
            ui.add_space(6.0);

            section(ui, |ui| {
                ui.collapsing("Keyboard shortcuts", |ui| {
                    for (key, action) in [
                        ("Ctrl+Alt+F", "Toggle attachment to the foreground window"),
                        ("Ctrl+Alt+Left / Right", "Previous or next preset"),
                        ("Ctrl+Alt+B", "Toggle bypass"),
                        ("Ctrl+Alt+D", "Detach"),
                    ] {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(key);
                            ui.label(action);
                        });
                    }
                });
            });
            let current = (app.prefs.settings, app.prefs.params, app.prefs.preset_index);
            (current != previous, save)
        };
        if changed {
            self.shared.mark_dirty();
            self.engine.wake();
        }
        if save {
            self.save();
            ui.ctx().request_repaint();
        }
    }
}

fn section<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::group(ui.style())
        .inner_margin(egui::Margin::same(12))
        .corner_radius(9.0)
        .fill(ui.visuals().faint_bg_color)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui)
        })
        .inner
}

impl eframe::App for Panel {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        CentralPanel::default()
            .frame(Frame::central_panel(ui.style()).inner_margin(egui::Margin::same(14)))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 7.0);
                ui.spacing_mut().interact_size.y = 27.0;
                ui.spacing_mut().button_padding = vec2(9.0, 4.0);
                ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .show(ui, |ui| {
                        let width = ui.available_width().min(624.0);
                        ui.vertical_centered(|ui| {
                            ui.allocate_ui_with_layout(
                                vec2(width, 0.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_width(width);
                                    self.content(ui);
                                },
                            );
                        });
                    });
            });
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        if self.save_on_exit {
            self.save();
        }
    }
}
