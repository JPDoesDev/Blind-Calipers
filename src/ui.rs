//! The egui window: last reading on the left; live averaging, history and
//! saved averages on the right.

use crate::state::{self, Shared};
use eframe::egui;
use std::time::Duration;

const WHITE: egui::Color32 = egui::Color32::WHITE;
const BLACK: egui::Color32 = egui::Color32::BLACK;
const NOTICE_SECS: u64 = 8;

pub struct App {
    pub state: Shared,
    /// Some(name being typed) while the Save popup is open.
    save_dialog: Option<String>,
    /// Some(path being typed) while the Export popup is open.
    export_dialog: Option<String>,
}

impl App {
    pub fn new(state: Shared) -> Self {
        Self {
            state,
            save_dialog: None,
            export_dialog: None,
        }
    }
}

/// High-contrast button: white outline on black, or inverted when `active`.
fn big_button(
    ui: &mut egui::Ui,
    text: &str,
    size: f32,
    active: bool,
    enabled: bool,
    width: f32,
) -> egui::Response {
    let (fg, bg) = if active {
        (BLACK, WHITE)
    } else {
        (WHITE, BLACK)
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).size(size).color(fg).strong())
            .fill(bg)
            .stroke(egui::Stroke::new(3.0, WHITE))
            .min_size(egui::vec2(width, size * 1.8)),
    )
}

fn txt(s: impl Into<String>, size: f32) -> egui::RichText {
    egui::RichText::new(s).size(size).color(WHITE)
}

/// A modal with a title, one text field and OK/Cancel. Returns
/// Some(true) on confirm, Some(false) on cancel, None while still open.
fn text_prompt(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    ok: &str,
    value: &mut String,
    label: f32,
) -> Option<bool> {
    let mut done = None;
    let resp = egui::Modal::new(egui::Id::unique(id))
        .frame(
            egui::Frame::NONE
                .fill(BLACK)
                .stroke(egui::Stroke::new(3.0, WHITE))
                .inner_margin(24.0),
        )
        .backdrop_color(egui::Color32::from_black_alpha(200))
        .show(ctx, |ui| {
            ui.set_width(label * 22.0);
            ui.label(txt(title, label));
            ui.add_space(8.0);
            let edit = ui.add(
                egui::TextEdit::singleline(value)
                    .font(egui::FontId::proportional(label))
                    .text_color(WHITE)
                    .background_color(BLACK)
                    .desired_width(f32::INFINITY),
            );
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            if edit.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                && !value.trim().is_empty()
            {
                done = Some(true);
            }
            ui.add_space(16.0);
            let bw = (ui.available_width() - 12.0) / 2.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if big_button(ui, ok, label, false, !value.trim().is_empty(), bw).clicked() {
                    done = Some(true);
                }
                if big_button(ui, "Cancel", label, false, true, bw).clicked() {
                    done = Some(false);
                }
            });
        });
    if resp.should_close() && done.is_none() {
        done = Some(false); // Escape / click outside
    }
    done
}

impl App {
    fn dialogs(&mut self, ctx: &egui::Context, label: f32) {
        if let Some(mut name) = self.save_dialog.take() {
            match text_prompt(
                ctx,
                "save_dialog",
                "Save average as:",
                "Save",
                &mut name,
                label,
            ) {
                Some(true) => {
                    let mut s = self.state.lock().unwrap();
                    let name = name.trim().to_string();
                    if s.save_current(&name) {
                        s.editing = Some(name);
                    }
                }
                Some(false) => {}
                None => self.save_dialog = Some(name),
            }
        }
        if let Some(mut path) = self.export_dialog.take() {
            match text_prompt(
                ctx,
                "export_dialog",
                "Export all saved averages to:",
                "Export",
                &mut path,
                label,
            ) {
                Some(true) => {
                    let mut s = self.state.lock().unwrap();
                    let msg = match state::export_saved(&s.saved, &state::expand_path(&path)) {
                        Ok(p) => format!("Exported to {}", p.display()),
                        Err(e) => format!("Export failed: {e}"),
                    };
                    s.set_notice(msg);
                }
                Some(false) => {}
                None => self.export_dialog = Some(path),
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let (
            reading,
            age,
            connected,
            status,
            averaging,
            history,
            avg,
            decimals,
            editing,
            saved,
            request,
            notice,
        ) = {
            let s = self.state.lock().unwrap();
            (
                s.reading.clone(),
                s.at.map(|t| t.elapsed().as_secs()),
                s.connected,
                s.status.clone(),
                s.averaging,
                s.history.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>(),
                s.average(),
                s.decimals(),
                s.editing.clone(),
                s.saved
                    .iter()
                    .map(|x| (x.name.clone(), x.average, x.decimals, x.readings.len()))
                    .collect::<Vec<_>>(),
                s.request
                    .as_ref()
                    .filter(|r| !r.cancelled)
                    .map(|r| (r.prompt.clone(), r.collected.len(), r.count)),
                s.notice
                    .as_ref()
                    .filter(|(_, t)| t.elapsed().as_secs() < NOTICE_SECS)
                    .map(|(m, _)| m.clone()),
            )
        };
        let mut label_size = 20.0;

        let frame = egui::Frame::NONE.fill(BLACK).inner_margin(24.0);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let full = ui.available_rect_before_wrap();
            let gap = 24.0;
            let right_w = full.width() / 3.0;
            let left = egui::Rect::from_min_max(
                full.min,
                egui::pos2(full.max.x - right_w - gap, full.max.y),
            );
            let right =
                egui::Rect::from_min_max(egui::pos2(full.max.x - right_w, full.min.y), full.max);
            // Right column: top two thirds = live averaging, bottom third = saved list.
            let split_y = right.min.y + right.height() * 2.0 / 3.0;
            let right_top =
                egui::Rect::from_min_max(right.min, egui::pos2(right.max.x, split_y - gap / 2.0));
            let right_bot =
                egui::Rect::from_min_max(egui::pos2(right.min.x, split_y + gap / 2.0), right.max);

            let stroke = egui::Stroke::new(2.0, WHITE);
            let x = full.max.x - right_w - gap / 2.0;
            ui.painter().line_segment(
                [egui::pos2(x, full.min.y), egui::pos2(x, full.max.y)],
                stroke,
            );
            ui.painter().line_segment(
                [
                    egui::pos2(right.min.x, split_y),
                    egui::pos2(right.max.x, split_y),
                ],
                stroke,
            );

            // ---- Left: last reading, always ----
            ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
                let big = (left.height() * 0.35).min(left.width() / 4.0).max(24.0);
                let mid = (big * 0.35).max(16.0);
                let small = (big * 0.16).max(14.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.add_space((left.height() * 0.10).max(4.0));
                    let text = reading.unwrap_or_else(|| "--.--".into());
                    ui.label(txt(text, big).strong());
                    ui.add_space(mid * 0.4);
                    let age_text = match age {
                        Some(s) => format!("Reading Age: {s}"),
                        None => "Reading Age: --".to_string(),
                    };
                    ui.label(txt(age_text, mid));
                    ui.add_space(mid * 0.6);
                    let status = if connected {
                        status
                    } else {
                        format!("⚠ {status}")
                    };
                    ui.label(txt(status, small));

                    // Measurement requested by an AI over MCP: inverted box, hard to miss.
                    if let Some((prompt, got, want)) = request {
                        ui.add_space(mid * 0.6);
                        egui::Frame::NONE
                            .fill(WHITE)
                            .inner_margin(16.0)
                            .show(ui, |ui| {
                                ui.set_width(left.width() - 32.0);
                                let dark = |s: String, size: f32| {
                                    egui::RichText::new(s).size(size).color(BLACK)
                                };
                                ui.label(dark("MEASURE:".into(), small).strong());
                                ui.label(dark(prompt, mid).strong());
                                if want > 1 {
                                    ui.label(dark(format!("Reading {} of {want}", got + 1), small));
                                }
                                ui.add_space(8.0);
                                let skip = ui.add(
                                    egui::Button::new(
                                        egui::RichText::new("Skip")
                                            .size(small)
                                            .color(WHITE)
                                            .strong(),
                                    )
                                    .fill(BLACK)
                                    .min_size(egui::vec2(small * 6.0, small * 1.8)),
                                );
                                if skip.clicked()
                                    && let Some(r) = self.state.lock().unwrap().request.as_mut()
                                {
                                    r.cancelled = true;
                                }
                            });
                    }
                });
            });

            let w = right.width();
            let label = (w / 14.0).clamp(16.0, 36.0);
            label_size = label;
            let avg_size = (w / 6.5).clamp(24.0, 96.0);

            // ---- Right top: average box, controls, history ----
            ui.scope_builder(egui::UiBuilder::new().max_rect(right_top), |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    egui::Frame::NONE
                        .stroke(egui::Stroke::new(3.0, WHITE))
                        .inner_margin(12.0)
                        .show(ui, |ui| {
                            ui.set_width(w - 30.0);
                            ui.label(txt("Current Average", label));
                            let text = avg.map_or("--".to_string(), |a| format!("{a:.decimals$}"));
                            ui.label(txt(text, avg_size).strong());
                            let n = history.len();
                            let state_txt = if averaging { "recording" } else { "stopped" };
                            let editing = editing
                                .as_deref()
                                .map(|e| format!(" · {e}"))
                                .unwrap_or_default();
                            ui.label(txt(
                                format!(
                                    "{n} reading{} · {state_txt}{editing}",
                                    if n == 1 { "" } else { "s" }
                                ),
                                label * 0.7,
                            ));
                        });

                    ui.add_space(12.0);
                    let bw = (w - 24.0) / 3.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        if big_button(ui, "Avg.", label, averaging, true, bw).clicked() {
                            let mut s = self.state.lock().unwrap();
                            s.averaging = !s.averaging;
                        }
                        if big_button(ui, "Clear", label, false, true, bw).clicked() {
                            let mut s = self.state.lock().unwrap();
                            s.history.clear();
                            s.editing = None;
                        }
                        if big_button(ui, "Save", label, false, !history.is_empty(), bw).clicked() {
                            self.save_dialog = Some(editing.clone().unwrap_or_default());
                        }
                    });

                    ui.add_space(12.0);
                    ui.label(txt("History", label));
                    egui::ScrollArea::vertical()
                        .id_salt("history")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (i, t) in history.iter().enumerate().rev() {
                                ui.label(txt(format!("{:>3}.  {t}", i + 1), label).monospace());
                            }
                        });
                });
            });

            // ---- Right bottom: saved averages ----
            ui.scope_builder(egui::UiBuilder::new().max_rect(right_bot), |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(txt("Saved Averages", label));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let export = ui.add_enabled(
                                !saved.is_empty(),
                                egui::Button::new(txt("Export", label * 0.8).strong())
                                    .fill(BLACK)
                                    .stroke(egui::Stroke::new(2.0, WHITE)),
                            );
                            if export.clicked() {
                                let p = state::default_export_path();
                                let home = state::home();
                                let shown = match p.strip_prefix(&home) {
                                    Ok(rel) => format!("~/{}", rel.display()),
                                    Err(_) => p.display().to_string(),
                                };
                                self.export_dialog = Some(shown);
                            }
                        });
                    });
                    if let Some(msg) = &notice {
                        ui.label(txt(msg, label * 0.6));
                    }
                    if saved.is_empty() {
                        ui.label(txt("None yet", label * 0.7));
                    }
                    let mut edit: Option<String> = None;
                    let mut delete: Option<String> = None;
                    egui::ScrollArea::vertical()
                        .id_salt("saved")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (name, average, d, n) in saved.iter().rev() {
                                let d = *d;
                                let row = ui.add(
                                    egui::Label::new(txt(
                                        format!("{name}:  {average:.d$}  ({n})"),
                                        label,
                                    ))
                                    .sense(egui::Sense::click()),
                                );
                                row.context_menu(|ui| {
                                    if ui.button(txt("Edit", label)).clicked() {
                                        edit = Some(name.clone());
                                        ui.close();
                                    }
                                    if ui.button(txt("Delete", label)).clicked() {
                                        delete = Some(name.clone());
                                        ui.close();
                                    }
                                });
                            }
                        });
                    let mut s = self.state.lock().unwrap();
                    if let Some(n) = edit {
                        s.restore(&n);
                    }
                    if let Some(n) = delete {
                        s.delete(&n);
                    }
                });
            });
        });

        self.dialogs(&ctx, label_size);

        // Wake up shortly after the next whole-second boundary of the age.
        let wait = {
            let s = self.state.lock().unwrap();
            match s.at {
                Some(t) => {
                    let ms = t.elapsed().as_millis() as u64 % 1000;
                    Duration::from_millis(1000 - ms + 5)
                }
                None => Duration::from_secs(1),
            }
        };
        ctx.request_repaint_after(wait);
    }
}
