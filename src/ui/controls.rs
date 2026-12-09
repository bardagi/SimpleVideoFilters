use std::ops::RangeInclusive;

use eframe::egui::{self, ComboBox, DragValue, Response, Slider, Ui, vec2};

use crate::{
    filters::FilterParams,
    state::{Area, Backend, Crop, Settings},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum FilterTab {
    #[default]
    Color,
    Crt,
    Film,
    Stylize,
}

pub fn filters(ui: &mut Ui, tab: &mut FilterTab, params: &mut FilterParams) {
    ui.heading("Adjustments");
    ui.horizontal_wrapped(|ui| {
        for (value, label) in [
            (FilterTab::Color, "Color"),
            (FilterTab::Crt, "CRT"),
            (FilterTab::Film, "Film / VHS"),
            (FilterTab::Stylize, "Stylize"),
        ] {
            ui.selectable_value(tab, value, label);
        }
    });
    ui.weak("Scroll over a slider or number to fine-tune it.");
    ui.separator();

    ui.spacing_mut().slider_width = (ui.available_width() * 0.35).clamp(76.0, 215.0);
    egui::Grid::new(("filter controls", *tab as u8))
        .num_columns(2)
        .spacing(vec2(12.0, 5.0))
        .show(ui, |ui| match tab {
            FilterTab::Color => {
                slider(ui, "Brightness", &mut params.brightness, -1.0..=1.0, 0.01);
                slider(ui, "Contrast", &mut params.contrast, 0.0..=3.0, 0.01);
                slider(ui, "Gamma", &mut params.gamma, 0.1..=4.0, 0.01);
                slider(ui, "Saturation", &mut params.saturation, 0.0..=3.0, 0.01);
                slider(ui, "Hue", &mut params.hue, -180.0..=180.0, 0.5);
                slider(ui, "Temperature", &mut params.temperature, -1.0..=1.0, 0.01);
                slider(ui, "Tint", &mut params.tint, -1.0..=1.0, 0.01);
                slider(ui, "Grayscale", &mut params.grayscale, 0.0..=1.0, 0.01);
                slider(ui, "Sepia", &mut params.sepia, 0.0..=1.0, 0.01);
                slider(ui, "Invert", &mut params.invert, 0.0..=1.0, 0.01);
            }
            FilterTab::Crt => {
                slider(ui, "Curvature", &mut params.curvature, 0.0..=0.45, 0.01);
                slider(ui, "Rounded corners", &mut params.rounded, 0.0..=0.5, 0.01);
                slider(ui, "Scanlines", &mut params.scanlines, 0.0..=1.0, 0.01);
                slider(ui, "Aperture grille", &mut params.grille, 0.0..=1.0, 0.01);
                slider(ui, "Shadow mask", &mut params.mask, 0.0..=1.0, 0.01);
                slider(ui, "Glow", &mut params.glow, 0.0..=1.0, 0.01);
            }
            FilterTab::Film => {
                slider(ui, "Line jitter", &mut params.jitter, 0.0..=30.0, 0.1)
                    .on_hover_text("VHS tracking wobble, in pixels at 1080p");
                slider(ui, "Color bleed", &mut params.bleed, 0.0..=1.0, 0.01)
                    .on_hover_text("Soft, smeared and delayed VHS color");
                slider(ui, "Tape noise", &mut params.tape_noise, 0.0..=1.0, 0.01);
                seconds(ui, "Bad patch every", &mut params.glitch_every, 0.0..=300.0, 1.0, 0)
                    .on_hover_text(
                        "Average time between bad stretches of tape, where tracking and                          vertical hold fail and the picture rolls. 0 turns them off.",
                    );
                seconds(ui, "Bad patch length", &mut params.glitch_length, 0.5..=15.0, 0.1, 1)
                    .on_hover_text("How long each bad stretch of tape lasts");
                slider(ui, "Grain", &mut params.grain, 0.0..=1.0, 0.01);
                slider(ui, "Dust & scratches", &mut params.dust, 0.0..=1.0, 0.01)
                    .on_hover_text("Film specks and scratches, with gate weave");
                slider(ui, "Flicker", &mut params.flicker, 0.0..=1.0, 0.01);
                slider(
                    ui,
                    "Chromatic aberration",
                    &mut params.aberration,
                    0.0..=8.0,
                    0.1,
                )
                .on_hover_text("Color fringes that grow toward the edges, in pixels at 1080p");
                slider(ui, "Vignette", &mut params.vignette, 0.0..=1.0, 0.01);
            }
            FilterTab::Stylize => {
                slider(ui, "Sharpen", &mut params.sharpen, 0.0..=2.0, 0.01);
                slider(ui, "Pixel size", &mut params.pixelate, 1.0..=64.0, 1.0);

                let label = ui.label("Posterize levels");
                let range = 1.0..=16.0;
                let response = ui
                    .add(
                        Slider::new(&mut params.posterize, range.clone())
                            .integer()
                            .custom_formatter(|value, _| {
                                if value < 2.0 {
                                    "Off".into()
                                } else {
                                    value.to_string()
                                }
                            }),
                    )
                    .labelled_by(label.id);
                adjust(ui, &response, &mut params.posterize, range, 1.0);
                ui.end_row();
                slider(ui, "Dither", &mut params.dither, 0.0..=1.0, 0.01).on_hover_text(
                    "Ordered dithering between posterize levels and 4-shade palette shades",
                );

                selector(
                    ui,
                    "Palette",
                    &mut params.palette,
                    &["Off", "Duotone", "Amber", "Green", "4-Shade Green"],
                );
                selector(
                    ui,
                    "Colorblind simulation",
                    &mut params.colorblind,
                    &["Off", "Protanopia", "Deuteranopia", "Tritanopia"],
                );
            }
        });
}

fn slider(
    ui: &mut Ui,
    name: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    step: f32,
) -> Response {
    let label = ui.label(name);
    let slider = Slider::new(value, range.clone());
    let slider = if step == 1.0 {
        slider.integer()
    } else {
        slider
    };
    let response = ui.add(slider).labelled_by(label.id);
    adjust(ui, &response, value, range, step);
    ui.end_row();
    response
}

/// A slider in seconds, showing `decimals` places. Zero reads "Off".
fn seconds(
    ui: &mut Ui,
    name: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    step: f32,
    decimals: usize,
) -> Response {
    let label = ui.label(name);
    let response = ui
        .add(
            Slider::new(value, range.clone())
                .step_by(f64::from(step))
                .custom_formatter(move |value, _| {
                    if value <= 0.0 {
                        "Off".into()
                    } else {
                        format!("{value:.decimals$} s")
                    }
                })
                .custom_parser(|text| {
                    let text = text.trim();
                    if text.eq_ignore_ascii_case("off") {
                        Some(0.0)
                    } else {
                        text.trim_end_matches('s').trim().parse().ok()
                    }
                }),
        )
        .labelled_by(label.id);
    adjust(ui, &response, value, range, step);
    ui.end_row();
    response
}

fn selector(ui: &mut Ui, name: &str, value: &mut f32, choices: &[&str]) {
    let label = ui.label(name);
    ComboBox::from_id_salt(name)
        .width(132.0)
        .truncate()
        .selected_text(choices.get(*value as usize).copied().unwrap_or("Off"))
        .show_ui(ui, |ui| {
            for (index, &name) in choices.iter().enumerate() {
                ui.selectable_value(value, index as f32, name);
            }
        })
        .response
        .labelled_by(label.id);
    ui.end_row();
}

pub fn capture_settings(ui: &mut Ui, settings: &mut Settings, desktop_active: bool) {
    if ui.available_width() >= 510.0 {
        ui.columns_const(|[options, crop]| {
            capture_options(options, settings, desktop_active);
            crop_insets(crop, &mut settings.crop);
        });
    } else {
        capture_options(ui, settings, desktop_active);
        ui.add_space(4.0);
        crop_insets(ui, &mut settings.crop);
    }
}

fn capture_options(ui: &mut Ui, settings: &mut Settings, desktop_active: bool) {
    ui.horizontal_wrapped(|ui| {
        let label = ui.label("Backend");
        ComboBox::from_id_salt("backend")
            .width(164.0)
            .truncate()
            .selected_text(settings.backend.label())
            .show_ui(ui, |ui| {
                for backend in [
                    Backend::Auto,
                    Backend::DesktopDuplication,
                    Backend::WindowCapture,
                ] {
                    ui.selectable_value(&mut settings.backend, backend, backend.label());
                }
            })
            .response
            .labelled_by(label.id);
    });
    ui.horizontal_wrapped(|ui| {
        ui.radio_value(&mut settings.area, Area::WholeWindow, "Whole window");
        ui.radio_value(&mut settings.area, Area::ClientArea, "Client area");
    });

    ui.checkbox(&mut settings.pin, "Pin on top");
    if desktop_active {
        ui.add_enabled(
            false,
            egui::Checkbox::new(&mut true, "Hide overlay from screen capture"),
        )
        .on_disabled_hover_text("Desktop Duplication requires this setting.");
    } else {
        ui.checkbox(&mut settings.exclude, "Hide overlay from screen capture");
    }
}

fn crop_insets(ui: &mut Ui, crop: &mut Crop) {
    ui.strong("Crop insets (px)");
    egui::Grid::new("crop")
        .num_columns(4)
        .spacing(vec2(9.0, 5.0))
        .show(ui, |ui| {
            crop_value(ui, "Top", &mut crop.top);
            crop_value(ui, "Right", &mut crop.right);
            ui.end_row();
            crop_value(ui, "Bottom", &mut crop.bottom);
            crop_value(ui, "Left", &mut crop.left);
            ui.end_row();
        });
}

fn crop_value(ui: &mut Ui, name: &str, value: &mut u32) {
    let label = ui.label(name);
    let response = ui
        .add(DragValue::new(value).range(0..=u32::MAX))
        .labelled_by(label.id);
    let steps = wheel_steps(ui, &response);
    if steps != 0 {
        *value = value.saturating_add_signed(steps);
        ui.ctx().request_repaint();
    }
    response.on_hover_text("Scroll to adjust by 1 px");
}

fn adjust(ui: &Ui, response: &Response, value: &mut f32, range: RangeInclusive<f32>, step: f32) {
    let steps = wheel_steps(ui, response);
    if steps != 0 {
        *value = (*value + steps as f32 * step).clamp(*range.start(), *range.end());
        ui.ctx().request_repaint();
    }
}

fn wheel_steps(ui: &Ui, response: &Response) -> i32 {
    let id = response.id.with("fine scroll");
    if !response.hovered() || !ui.input(|input| input.modifiers.is_none()) {
        ui.data_mut(|data| data.remove::<f32>(id));
        return 0;
    }

    let delta = ui.input_mut(|input| {
        // Use raw wheel events to keep one mouse notch equal to one adjustment.
        // Consume vertical momentum so the containing panel stays in place.
        input.smooth_scroll_delta.y = 0.0;
        input
            .events
            .iter()
            .filter_map(|event| match event {
                egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } if modifiers.is_none() => Some(match unit {
                    egui::MouseWheelUnit::Point => delta.y / 24.0,
                    egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => delta.y,
                }),
                _ => None,
            })
            .sum::<f32>()
    });
    if delta == 0.0 {
        return 0;
    }
    ui.data_mut(|data| {
        let total = data.get_temp::<f32>(id).unwrap_or_default() + delta;
        let steps = total.trunc();
        data.insert_temp(id, total - steps);
        steps as i32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_changes_only_the_hovered_value_and_preserves_other_scrolling() {
        let ctx = egui::Context::default();
        let outside = egui::pos2(300.0, 200.0);
        let mut value = 0.99;
        let mut slider_pos = egui::Pos2::ZERO;
        let mut draw = |pointer, event| {
            let mut events = vec![egui::Event::PointerMoved(pointer)];
            events.extend(event);
            let mut remaining_scroll = 0.0;
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.add(Slider::new(&mut value, 0.0..=1.0));
                    slider_pos = response.rect.center();
                    adjust(ui, &response, &mut value, 0.0..=1.0, 0.01);
                    remaining_scroll = ui.input(|input| input.smooth_scroll_delta.y);
                },
            )
            .drop_without_applying_deltas();
            (slider_pos, value, remaining_scroll)
        };
        let wheel = |unit, y| {
            Some(egui::Event::MouseWheel {
                unit,
                delta: vec2(0.0, y),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            })
        };
        let (over, _, _) = draw(outside, None);
        let (_, unchanged, remaining) = draw(outside, wheel(egui::MouseWheelUnit::Line, 1.0));
        assert_eq!(unchanged, 0.99);
        assert!(remaining > 0.0);

        let (_, clamped, remaining) = draw(over, wheel(egui::MouseWheelUnit::Line, 2.0));
        assert_eq!(clamped, 1.0);
        assert_eq!(remaining, 0.0);

        let (_, first_half, _) = draw(over, wheel(egui::MouseWheelUnit::Point, -12.0));
        assert_eq!(first_half, 1.0);
        let (_, adjusted, remaining) = draw(over, wheel(egui::MouseWheelUnit::Point, -12.0));
        assert_eq!(adjusted, 0.99);
        assert_eq!(remaining, 0.0);
    }
}
