//! Saved profile runs: one in detail, or two side by side.

use std::collections::HashMap;

use eframe::egui::{
    self, Align, Layout, Margin, Panel, Role, ScrollArea, Sense, StrokeKind, Ui, WidgetInfo, vec2,
};

use super::Cx;
use super::board::Board;
use super::metrics::{bytes_per_second, percent_value, pressure};
use super::theme::*;
use super::widgets::{Series, button, field, focus_ring, graph, key, link};
use crate::format::{DASH, bytes, date_time, duration, percent, size};
use crate::store::{Run, Sample, Store};

/// The older of two compared runs is grey and the newer one red.
const COLORS: [egui::Color32; 2] = [BORDER_STRONG, ACCENT];

#[derive(Default)]
pub struct Profiles {
    runs: Vec<Run>,
    /// One or two run ids, in the order they were picked.
    picked: Vec<i64>,
    samples: HashMap<i64, Vec<Sample>>,
    confirm_delete: Option<i64>,
}

impl Profiles {
    pub fn load(store: &Store) -> rusqlite::Result<Self> {
        Ok(Self {
            runs: store.runs()?,
            ..Default::default()
        })
    }

    /// Takes a fresh list but keeps what the user was looking at.
    pub fn refresh(&mut self, fresh: Self) {
        self.runs = fresh.runs;
    }

    pub fn pick_only(&mut self, id: i64) {
        self.picked = vec![id];
    }

    fn toggle(&mut self, id: i64) {
        self.confirm_delete = None;
        if let Some(at) = self.picked.iter().position(|&p| p == id) {
            self.picked.remove(at);
        } else {
            if self.picked.len() == 2 {
                self.picked.remove(0);
            }
            self.picked.push(id);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, cx: &mut Cx, board: &Board) {
        if self.runs.is_empty() {
            empty(ui);
            return;
        }
        Panel::left("runs")
            .exact_size(280.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(Margin {
                right: 24,
                ..Margin::ZERO
            }))
            .show(ui, |ui| self.list(ui));

        let mut picked: Vec<usize> = self
            .picked
            .iter()
            .filter_map(|id| self.runs.iter().position(|r| r.id == *id))
            .collect();
        // The list is newest first, so this puts the older run on the left.
        picked.sort_unstable_by(|a, b| b.cmp(a));
        for &i in &picked {
            let run = &self.runs[i];
            self.samples
                .entry(run.id)
                .or_insert_with(|| cx.check(cx.store.samples(run)).unwrap_or_default());
        }
        ScrollArea::vertical()
            .id_salt("run detail")
            .auto_shrink(false)
            .show(ui, |ui| match picked[..] {
                [] => {
                    ui.label(muted("Pick a run to see it, or two to compare them."));
                }
                [one] => self.one(ui, cx, board, one),
                [a, b, ..] => self.compare(ui, a, b),
            });
    }

    fn list(&mut self, ui: &mut Ui) {
        ui.label(muted("Pick one, or two to compare"));
        let mut toggled = None;
        ScrollArea::vertical()
            .id_salt("runs")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for run in &self.runs {
                    let picked = self.picked.contains(&run.id);
                    if entry(ui, run, picked) {
                        toggled = Some(run.id);
                    }
                }
            });
        if let Some(id) = toggled {
            self.toggle(id);
        }
    }

    fn one(&mut self, ui: &mut Ui, cx: &mut Cx, board: &Board, index: usize) {
        let run = &mut self.runs[index];
        let id = run.id;
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.label(title(&run.name));
        let kind = if run.is_group { "group" } else { "process" };
        ui.label(muted(format!(
            "{} ({kind}) · {} · {}",
            run.target,
            date_time(run.started),
            run.end_reason
        )));
        if let Some(card) = run.card_id {
            let text = board.cards().find(|c| c.id == card);
            let text = text.map_or("deleted card", |c| c.text.lines().next().unwrap_or(""));
            ui.label(muted(format!("Card: {text}")));
        }
        ui.add_space(8.0);
        ui.columns(3, |columns| {
            for (i, row) in facts(run).into_iter().enumerate() {
                let ui = &mut columns[i % 3];
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(muted(row.name));
                if row.name == "Peak pressure" {
                    let word = pressure(run.summary.pressure_peak);
                    ui.label(word.font(medium(16.0)).line_height(Some(26.0)));
                } else {
                    ui.label(strong(row.text));
                }
                ui.add_space(8.0);
            }
        });
        let samples = self.samples.get(&id).map_or(&[][..], |s| &s[..]);
        graphs(ui, &[(run, samples)]);

        ui.label(label("Model used"));
        let width = ui.available_width().min(560.0);
        let mut changed = field(
            ui,
            &mut run.model,
            "Model used",
            "For example llama3.2:3b",
            width,
        )
        .changed();
        ui.label(label("Notes"));
        changed |= field(ui, &mut run.notes, "Notes", "What did you learn?", width).changed();
        if changed {
            let result = cx.store.update_run(id, &run.name, &run.model, &run.notes);
            cx.check(result);
        }
        ui.add_space(8.0);
        if self.confirm_delete == Some(id) {
            ui.horizontal(|ui| {
                if button(ui, "Delete for good").clicked() {
                    let result = cx.store.delete_run(id);
                    if cx.check(result).is_some() {
                        self.runs.remove(index);
                        self.picked.clear();
                        self.samples.remove(&id);
                    }
                    self.confirm_delete = None;
                }
                if button(ui, "Keep").clicked() {
                    self.confirm_delete = None;
                }
            });
        } else if link(ui, "Delete run").clicked() {
            self.confirm_delete = Some(id);
        }
    }

    fn compare(&self, ui: &mut Ui, a: usize, b: usize) {
        let runs = [&self.runs[a], &self.runs[b]];
        ui.label(title("Side by side"));
        ui.add_space(8.0);
        let widths = {
            let total = ui.available_width();
            [total * 0.28, total * 0.24, total * 0.24, total * 0.24]
        };
        table_row(ui, widths, |ui, i| match i {
            0 => {}
            1 | 2 => {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let run = runs[i - 1];
                    key(ui, COLORS[i - 1]);
                    ui.add(egui::Label::new(small(&run.name).font(medium(14.0))).truncate());
                    let model = if run.model.is_empty() {
                        &run.target
                    } else {
                        &run.model
                    };
                    ui.add(egui::Label::new(muted(model)).truncate());
                });
            }
            _ => {
                ui.label(muted("Change"));
            }
        });
        for (x, y) in facts(runs[0]).into_iter().zip(facts(runs[1])) {
            table_row(ui, widths, |ui, i| {
                ui.label(match i {
                    0 => muted(x.name),
                    1 => small(&x.text),
                    2 => small(&y.text),
                    _ => muted(change(x.value, y.value)),
                });
            });
        }
        ui.add_space(16.0);
        let samples = |run: &Run| self.samples.get(&run.id).map_or(&[][..], |s| &s[..]);
        graphs(
            ui,
            &[(runs[0], samples(runs[0])), (runs[1], samples(runs[1]))],
        );
    }
}

/// One line in the list. Returns true when clicked.
fn entry(ui: &mut Ui, run: &Run, picked: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 76.0), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(Role::CheckBox, true, picked, format!("Run {}", run.name))
    });
    if picked || response.hovered() {
        let fill = if picked { ACCENT_SOFT } else { SURFACE };
        ui.painter().rect_filled(rect, RADIUS, fill);
    }
    ui.painter().hline(rect.x_range(), rect.bottom(), line());
    let tick = egui::Rect::from_min_size(rect.min + vec2(8.0, 16.0), vec2(16.0, 16.0));
    ui.painter()
        .rect_stroke(tick, RADIUS, line_strong(), StrokeKind::Inside);
    if picked {
        ui.painter().rect_filled(tick.shrink(4.0), 1.0, TEXT);
    }
    let text = egui::Rect::from_min_max(rect.min + vec2(36.0, 12.0), rect.max - vec2(8.0, 8.0));
    // A child rather than a scope, which would move the next entry up over this one.
    {
        let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(text));
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(egui::Label::new(small(&run.name).font(medium(14.0))).truncate());
        let length = run.ended.map_or(0, |end| end - run.started) / 1000;
        let mut details = vec![duration(length)];
        if !run.model.is_empty() {
            details.push(run.model.clone());
        }
        details.push(date_time(run.started));
        ui.add(egui::Label::new(muted(details.join(" · "))).truncate());
    }
    focus_ring(ui, &response);
    response.clicked()
}

struct Fact {
    name: &'static str,
    text: String,
    value: Value,
}

#[derive(Clone, Copy)]
enum Value {
    Seconds(f64),
    Percent(Option<f64>),
    Bytes(Option<f64>),
    Word,
}

fn facts(run: &Run) -> Vec<Fact> {
    let s = &run.summary;
    let seconds = (run.ended.unwrap_or(run.started) - run.started) / 1000;
    let fact = |name, value| Fact {
        name,
        text: match value {
            Value::Seconds(v) => duration(v as i64),
            Value::Percent(v) => percent(v),
            Value::Bytes(v) => v.map_or_else(|| DASH.into(), bytes),
            Value::Word => String::new(),
        },
        value,
    };
    let big = |v: Option<u64>| Value::Bytes(v.map(|v| v as f64));
    let rss = if run.is_group {
        "Peak RSS (approx.)"
    } else {
        "Peak RSS"
    };
    vec![
        fact("Duration", Value::Seconds(seconds as f64)),
        fact("Average CPU", Value::Percent(s.cpu_avg)),
        fact("Peak CPU", Value::Percent(s.cpu_peak)),
        fact("Peak RAM", big(s.ram_peak)),
        fact(rss, big(s.rss_peak)),
        fact("Swap growth", Value::Bytes(s.swap_growth.map(|v| v as f64))),
        fact("SSD read", big(s.read)),
        fact("SSD written", big(s.written)),
        Fact {
            name: "Peak pressure",
            text: s.pressure_peak.map_or(DASH, |p| p.label()).to_owned(),
            value: Value::Word,
        },
        fact("Mac average CPU", Value::Percent(s.system_cpu_avg)),
        fact("Mac average GPU", Value::Percent(s.system_gpu_avg)),
        Fact {
            name: "Mac peak RAM",
            text: size(s.system_ram_peak),
            value: big(s.system_ram_peak),
        },
    ]
}

fn change(a: Value, b: Value) -> String {
    let sign = |v: f64| if v > 0.0 { "+" } else { "" };
    let ratio = |a: f64, b: f64| {
        if a > 0.0 {
            let percent = (b - a) / a * 100.0;
            format!(" ({}{percent:.0}%)", sign(percent)).replace('-', "−")
        } else {
            String::new()
        }
    };
    match (a, b) {
        (Value::Seconds(a), Value::Seconds(b)) if a == b => "same".into(),
        (Value::Bytes(Some(a)), Value::Bytes(Some(b))) if a == b => "same".into(),
        (Value::Seconds(a), Value::Seconds(b)) => {
            let mark = if b < a { "−" } else { sign(b - a) };
            format!("{mark}{}{}", duration((b - a).abs() as i64), ratio(a, b))
        }
        // Points, not a ratio of percentages, which would be easy to misread.
        (Value::Percent(Some(a)), Value::Percent(Some(b))) => {
            format!("{}{:.1} points", sign(b - a), b - a).replace('-', "−")
        }
        (Value::Bytes(Some(a)), Value::Bytes(Some(b))) => {
            format!("{}{}{}", sign(b - a), bytes(b - a), ratio(a, b))
        }
        _ => DASH.into(),
    }
}

fn table_row(ui: &mut Ui, widths: [f32; 4], mut cell: impl FnMut(&mut Ui, usize)) {
    let row = ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (i, width) in widths.into_iter().enumerate() {
            ui.allocate_ui_with_layout(vec2(width, 22.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(width - 8.0);
                cell(ui, i);
            });
            ui.add_space(8.0);
        }
    });
    let rect = row.response.rect;
    ui.painter()
        .hline(ui.max_rect().x_range(), rect.bottom() + 4.0, line());
}

/// Overlays the runs on each graph, all starting from zero seconds.
fn graphs(ui: &mut Ui, runs: &[(&Run, &[Sample])]) {
    type Pick = fn(&Sample) -> Option<f64>;
    let two = runs.len() == 2;
    let ends = runs.iter().filter_map(|(_, s)| s.last()).map(|s| s.t);
    let end = ends.fold(1.0, f64::max);
    // With one run, `extra` adds a second measure in grey.
    let lines = |main: (&str, Pick), extra: Option<(&str, Pick)>| -> Vec<Series> {
        let line = |name: &str, color, samples: &[Sample], pick: Pick| {
            Series::new(name, color, samples.iter().map(|s| (s.t, pick(s))))
        };
        if two {
            let runs = runs.iter().zip(COLORS);
            return runs
                .map(|((run, samples), color)| line(&run.name, color, samples, main.1))
                .collect();
        }
        let samples = runs[0].1;
        let mut out = Vec::new();
        if let Some((name, pick)) = extra {
            out.push(line(name, BORDER_STRONG, samples, pick));
        }
        out.push(line(main.0, ACCENT, samples, main.1));
        out
    };
    /// Heading, lines and how to print a value.
    type Spec = (&'static str, Vec<Series>, fn(f64) -> String);
    let mut specs: Vec<Spec> = vec![
        (
            "CPU, 100% is one core",
            lines(("CPU", |s| s.cpu), None),
            percent_value,
        ),
        (
            "RAM",
            lines(("footprint", |s| s.footprint), Some(("RSS", |s| s.rss))),
            bytes,
        ),
    ];
    if two {
        specs.push((
            "SSD read",
            lines(("read", |s| s.read), None),
            bytes_per_second,
        ));
        specs.push((
            "SSD write",
            lines(("write", |s| s.write), None),
            bytes_per_second,
        ));
        specs.push((
            "Mac CPU",
            lines(("CPU", |s| s.system_cpu), None),
            percent_value,
        ));
        specs.push((
            "Mac GPU",
            lines(("GPU", |s| s.system_gpu), None),
            percent_value,
        ));
    } else {
        let disk = lines(("read", |s| s.read), Some(("write", |s| s.write)));
        specs.push(("SSD", disk, bytes_per_second));
        let mac = lines(("GPU", |s| s.system_gpu), Some(("CPU", |s| s.system_cpu)));
        specs.push(("Whole Mac", mac, percent_value));
        specs.push(("Mac RAM", lines(("RAM", |s| s.system_ram), None), bytes));
        specs.push(("Mac swap", lines(("swap", |s| s.system_swap), None), bytes));
    }
    // The table above already ties each run to its colour, and names can be long.
    let hide_names = two;
    let mut specs = specs.into_iter();
    while let Some(first) = specs.next() {
        let pair = [Some(first), specs.next()];
        ui.spacing_mut().item_spacing.x = 24.0;
        ui.columns(2, |columns| {
            for (ui, spec) in columns.iter_mut().zip(pair) {
                if let Some((heading, series, format)) = spec {
                    let id = format!("run {heading}");
                    let draw = if hide_names {
                        super::widgets::graph_without_key
                    } else {
                        graph
                    };
                    draw(ui, &id, heading, 96.0, 0.0..=end, series, format);
                }
            }
        });
        ui.add_space(8.0);
    }
}

fn empty(ui: &mut Ui) {
    ui.add_space(16.0);
    ui.label(title("No profiles yet"));
    ui.label(small(
        "Open Processes, select one and press Start profiling. Its summary is saved here.",
    ));
    ui.add_space(16.0);
    // Decorative, so it is painted rather than added as text for screen readers.
    let art = ridge(64, 14);
    let galley = ui.painter().layout_no_wrap(art, semibold(14.0), ACCENT);
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, ACCENT);
}

/// A load graph in the design system's shading characters, sparse to dense.
fn ridge(width: usize, height: usize) -> String {
    const RAMP: &[u8] = b".:-=+*#%@";
    let mut art = String::new();
    for y in 0..height {
        for x in 0..width {
            let t = x as f32 / width as f32 * std::f32::consts::TAU;
            let level = 0.45 + 0.25 * (t * 1.5).sin() + 0.18 * (t * 3.7 + 1.0).sin();
            let depth = y as f32 / height as f32 - (1.0 - level);
            let shade = (depth * 12.0).clamp(0.0, RAMP.len() as f32 - 1.0);
            art.push(RAMP[shade as usize] as char);
        }
        art.push('\n');
    }
    art
}
