//! The live cards on the left.

use eframe::egui::{self, CornerRadius, Rect, RichText, Sense, StrokeKind, Ui, pos2, vec2};

use super::processes::Sort;
use super::theme::*;
use super::widgets::{card_frame, focus_ring, meter};
use crate::collector::{Pressure, Snapshot};
use crate::format::{DASH, bytes, fans, rate, size, storage, temperature, watts};

/// Shows the cards. Returns the sort to open the process list with, if one is clicked.
pub fn show(ui: &mut Ui, snapshot: Option<&Snapshot>) -> Option<Sort> {
    let system = snapshot.map(|s| &s.system);
    let sensors = system.map(|s| s.sensors).unwrap_or_default();
    let heat = |value: Option<f32>| value.map(|v| temperature(Some(v)));
    let mut clicked = None;
    ui.spacing_mut().item_spacing.y = 16.0;

    card(ui, "CPU", Sort::Cpu, &mut clicked, |ui| {
        let cpu = system.and_then(|s| s.cpu);
        heading(ui, "CPU", heat(sensors.cpu_temperature), &percent(cpu));
        cores(ui, system.map_or(&[], |s| &s.cores));
        pair(
            ui,
            muted(match system {
                Some(s) => format!("{} cores", s.cores.len()),
                None => "Measuring…".into(),
            }),
            muted(snapshot.map_or(String::new(), |s| format!("{} processes", s.procs.len()))),
        );
    });

    card(ui, "RAM", Sort::Ram, &mut clicked, |ui| {
        let memory = system.and_then(|s| s.memory);
        heading(ui, "RAM", None, &size(memory.map(|m| m.used)));
        meter(ui, memory.map(|m| m.used as f32 / m.total as f32));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(muted(format!("of {} ·", size(memory.map(|m| m.total)))));
            ui.label(muted("pressure"));
            ui.label(pressure(system.and_then(|s| s.pressure)));
        });
        pair(
            ui,
            muted(format!("wired {}", size(memory.map(|m| m.wired)))),
            muted(format!("swap {}", size(system.and_then(|s| s.swap_used)))),
        );
        ui.label(muted(format!(
            "compressed {}",
            size(memory.map(|m| m.compressed))
        )));
    });

    card(ui, "GPU", Sort::Gpu, &mut clicked, |ui| {
        let gpu = system.and_then(|s| s.gpu);
        let heat = heat(sensors.gpu_temperature);
        heading(ui, "GPU", heat, &percent(gpu.map(|g| g.percent)));
        meter(ui, gpu.map(|g| g.percent / 100.0));
        ui.label(muted(match (system, gpu) {
            (None, _) => "Measuring…".to_owned(),
            (_, None) => "Unavailable on this macOS".to_owned(),
            (_, Some(g)) => format!("{} in use", size(g.memory)),
        }));
    });

    card(ui, "SSD", Sort::Disk, &mut clicked, |ui| {
        ui.label(strong("SSD"));
        pair(
            ui,
            title(rate(system.and_then(|s| s.read_rate))),
            title(rate(system.and_then(|s| s.write_rate))),
        );
        pair(ui, small("read"), small("write"));
        ui.label(muted(system.and_then(|s| s.space).map_or_else(
            || format!("{DASH} free"),
            |s| format!("{} free of {}", storage(s.free), storage(s.total)),
        )));
    });

    // Not a button, as the process list has no power column to sort by.
    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        heading(
            ui,
            "Power",
            sensors.fan_rpm.map(fans),
            &watts(sensors.watts),
        );
    });
    clicked
}

pub fn pressure(pressure: Option<Pressure>) -> RichText {
    match pressure {
        None => muted(DASH),
        Some(p @ Pressure::Normal) => small(p.label()).color(SUCCESS),
        Some(p) => small(p.label()).color(DANGER),
    }
}

fn percent(value: Option<f32>) -> String {
    value.map_or_else(|| DASH.into(), |v| format!("{v:.0}%"))
}

fn card(
    ui: &mut Ui,
    name: &str,
    sort: Sort,
    clicked: &mut Option<Sort>,
    add: impl FnOnce(&mut Ui),
) {
    let inner = card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 4.0;
        add(ui);
    });
    let response = inner.response.interact(Sense::click());
    let text = format!("{name}: show processes using the most");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
    if response.hovered() {
        ui.painter()
            .rect_stroke(response.rect, RADIUS, line_strong(), StrokeKind::Inside);
    }
    focus_ring(ui, &response);
    if response.clicked() {
        *clicked = Some(sort);
    }
}

fn heading(ui: &mut Ui, name: &str, note: Option<String>, value: &str) {
    ui.horizontal(|ui| {
        // Both sides centre on the taller figure.
        ui.set_min_height(36.0);
        ui.label(strong(name));
        if let Some(note) = note {
            ui.label(muted(note));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(display(value));
        });
    });
}

fn pair(ui: &mut Ui, left: RichText, right: RichText) {
    let width = ui.available_width() / 2.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let x = ui.cursor().left();
        ui.label(left);
        ui.add_space((x + width - ui.cursor().left()).max(8.0));
        ui.label(right);
    });
}

/// One bar for each core.
fn cores(ui: &mut Ui, cores: &[f32]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    let count = cores.len().max(1) as f32;
    let gap = if count > 16.0 { 2.0 } else { 4.0 };
    let width = (rect.width() - gap * (count - 1.0)) / count;
    for (i, &load) in cores.iter().enumerate() {
        let left = rect.left() + i as f32 * (width + gap);
        let track = Rect::from_min_size(pos2(left, rect.top()), vec2(width, rect.height()));
        let radius = CornerRadius::same(2);
        ui.painter().rect_filled(track, radius, SURFACE);
        // An idle core keeps a visible floor.
        let height = (track.height() * load / 100.0).clamp(1.0, track.height());
        let bar = Rect::from_min_max(pos2(left, track.bottom() - height), track.max);
        ui.painter().rect_filled(bar, radius, ACCENT);
    }
}

/// Used by the graphs, which hand over plain numbers.
pub fn bytes_per_second(value: f64) -> String {
    format!("{}/s", bytes(value))
}

pub fn percent_value(value: f64) -> String {
    format!("{value:.0}%")
}
