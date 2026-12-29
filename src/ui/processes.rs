//! The process list, its filters and the detail panel.

use std::cmp::Ordering;
use std::collections::HashSet;

use eframe::egui::{
    self, Align, Key, Layout, Margin, Panel, Rect, Role, Sense, Ui, WidgetInfo, vec2,
};
use egui_extras::{Column, TableBuilder};

use super::Cx;
use super::board::Board;
use super::metrics::{bytes_per_second, percent_value};
use super::theme::*;
use super::widgets::{self, Series, button, card_frame, field, focus_ring, graph, primary_button};
use crate::collector::worker::Recording;
use crate::collector::{GroupKey, Proc, ProcKey, Snapshot, Target, Usage, now_ms};
use crate::format::{DASH, bytes, duration, percent, rate, size};
use crate::store::NewRun;

const ROW: f32 = 32.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Name,
    Cpu,
    Gpu,
    Ram,
    Read,
    Write,
    /// Read and write together, from the SSD card.
    Disk,
}

#[derive(Clone, PartialEq)]
struct View {
    search: String,
    min_cpu: String,
    min_ram: String,
    mine: bool,
    grouped: bool,
    sort: Sort,
    descending: bool,
    open: HashSet<GroupKey>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            search: String::new(),
            min_cpu: String::new(),
            min_ram: String::new(),
            mine: false,
            grouped: true,
            sort: Sort::Cpu,
            descending: true,
            open: HashSet::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    /// Index into the snapshot's groups.
    Group(usize),
    /// Index into the snapshot's processes, and whether it sits under a group.
    Process(usize, bool),
}

/// Kept after the process exits, so the panel does not go blank.
struct Selected {
    target: Target,
    name: String,
    facts: String,
    usage: Usage,
    exited: bool,
}

#[derive(Default)]
struct Form {
    target: Option<Target>,
    run: NewRun,
    focus: bool,
}

#[derive(Default)]
pub struct Processes {
    view: View,
    rows: Vec<Row>,
    /// What `rows` was built from.
    built: Option<(i64, View)>,
    selected: Option<Selected>,
    scroll_to: Option<usize>,
    form: Option<Form>,
}

impl Processes {
    pub fn sort_by(&mut self, sort: Sort) {
        self.view.sort = sort;
        self.view.descending = sort != Sort::Name;
        self.scroll_to = Some(0);
    }

    pub fn show(&mut self, ui: &mut Ui, cx: &mut Cx, snapshot: Option<&Snapshot>, board: &Board) {
        let Some(snapshot) = snapshot else {
            ui.label(muted("Measuring…"));
            return;
        };
        self.filters(ui, snapshot);
        if self
            .built
            .as_ref()
            .is_none_or(|(at, view)| *at != snapshot.at || *view != self.view)
        {
            self.rows = rows(snapshot, &self.view);
            self.built = Some((snapshot.at, self.view.clone()));
        }
        self.keys(ui, snapshot);
        self.follow_selection(snapshot);

        Panel::bottom("detail")
            .frame(egui::Frame::new().inner_margin(Margin {
                top: 16,
                ..Margin::ZERO
            }))
            .resizable(false)
            .show_separator_line(false)
            .show(ui, |ui| self.detail(ui, cx));
        self.table(ui, snapshot);
        self.dialog(ui, cx, board);
    }

    fn filters(&mut self, ui: &mut Ui, snapshot: &Snapshot) {
        let view = &mut self.view;
        ui.horizontal(|ui| {
            let small_field = 144.0;
            let search = ui.available_width() - 2.0 * (small_field + 8.0);
            field(
                ui,
                &mut view.search,
                "Filter by name or PID",
                "Filter by name or PID",
                search,
            );
            field(
                ui,
                &mut view.min_cpu,
                "Minimum CPU %",
                "Min CPU %",
                small_field,
            );
            field(
                ui,
                &mut view.min_ram,
                "Minimum RAM in MB",
                "Min RAM MB",
                small_field,
            );
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.radio_value(&mut view.mine, false, small("All"));
            ui.radio_value(&mut view.mine, true, small("My processes"));
            ui.checkbox(&mut view.grouped, small("Group by app"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let shown = self
                    .rows
                    .iter()
                    .filter(|r| !matches!(r, Row::Process(_, true)));
                let kind = if view.grouped { "groups" } else { "processes" };
                let total = if view.grouped {
                    snapshot.groups.len()
                } else {
                    snapshot.procs.len()
                };
                ui.label(muted(format!("{} of {total} {kind}", shown.count())));
            });
        });
        if number(&view.min_cpu).is_err() || number(&view.min_ram).is_err() {
            ui.label(small("Minimums must be numbers, so that filter is off").color(DANGER));
        }
    }

    /// Up and down move the selection, right and left open and close a group.
    fn keys(&mut self, ui: &Ui, snapshot: &Snapshot) {
        if ui.memory(|m| m.focused().is_some()) || self.form.is_some() || self.rows.is_empty() {
            return;
        }
        let pressed = |key| ui.input(|i| i.key_pressed(key));
        let current = self.selected.as_ref().and_then(|s| {
            let mut rows = self.rows.iter();
            rows.position(|&row| target(snapshot, row) == s.target)
        });
        let last = self.rows.len() - 1;
        let next = match (pressed(Key::ArrowDown), pressed(Key::ArrowUp), current) {
            (true, _, Some(i)) => (i + 1).min(last),
            (_, true, Some(i)) => i.saturating_sub(1),
            (true, _, None) | (_, true, None) => 0,
            _ => {
                if let Some(Row::Group(g)) = current.map(|i| self.rows[i]) {
                    let key = &snapshot.groups[g].key;
                    if pressed(Key::ArrowRight) {
                        self.view.open.insert(key.clone());
                    } else if pressed(Key::ArrowLeft) {
                        self.view.open.remove(key);
                    }
                }
                return;
            }
        };
        self.select(target(snapshot, self.rows[next]));
        self.scroll_to = Some(next);
    }

    fn select(&mut self, target: Target) {
        self.selected = Some(Selected {
            target,
            name: String::new(),
            facts: String::new(),
            usage: Usage::default(),
            exited: false,
        });
    }

    fn follow_selection(&mut self, snapshot: &Snapshot) {
        let Some(selected) = &mut self.selected else {
            return;
        };
        let age = |start: u64| duration(snapshot.at / 1000 - start as i64);
        let found = match &selected.target {
            Target::Process(key) => snapshot.process(*key).map(|p| {
                let parent = p.ppid.map_or_else(
                    || DASH.to_owned(),
                    |ppid| {
                        let parent = snapshot.procs.iter().find(|p| p.key.pid == ppid);
                        parent.map_or(ppid.to_string(), |p| format!("{ppid} {}", p.name))
                    },
                );
                let facts = format!(
                    "PID {} · parent {parent} · {} · running {} · {} threads",
                    key.pid,
                    p.user,
                    age(key.start),
                    count(p.usage.threads),
                );
                (p.name.to_string(), facts, p.usage)
            }),
            Target::Group(key) => snapshot.group(key).map(|g| {
                let members = g.members.iter().map(|&i| &snapshot.procs[i]);
                let oldest = members.map(|p| p.key.start).min().unwrap_or_default();
                let n = g.members.len();
                let mut facts = if let (1, [only]) = (n, &g.members[..]) {
                    let only = &snapshot.procs[*only];
                    format!("PID {} · {}", only.key.pid, only.user)
                } else {
                    format!("{n} processes")
                };
                facts += &format!(
                    " · running {} · {} threads",
                    age(oldest),
                    count(g.usage.threads)
                );
                if g.hidden > 0 && n > 1 {
                    facts += &format!(" · {} withheld by macOS", g.hidden);
                }
                (g.name.to_string(), facts, g.usage)
            }),
        };
        selected.exited = found.is_none();
        if let Some((name, facts, usage)) = found {
            selected.name = name;
            selected.facts = facts;
            selected.usage = usage;
        }
    }

    fn table(&mut self, ui: &mut Ui, snapshot: &Snapshot) {
        let mut clicked = None;
        let mut toggled = None;
        let selected = self.selected.as_ref().map(|s| &s.target);
        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
        let mut table = TableBuilder::new(ui)
            .id_salt("processes")
            .sense(Sense::click())
            .auto_shrink(false)
            .striped(false)
            // Shrinks in a short window rather than running under the detail panel.
            .min_scrolled_height(0.0)
            .cell_layout(Layout::right_to_left(Align::Center))
            .column(Column::remainder().at_least(160.0).clip(true))
            .column(Column::exact(72.0))
            .column(Column::exact(72.0))
            .column(Column::exact(80.0))
            .column(Column::exact(88.0))
            .column(Column::exact(88.0))
            // Keeps the scroll bar off the figures.
            .column(Column::exact(4.0));
        if let Some(row) = self.scroll_to.take() {
            table = table.scroll_to_row(row, None);
        }
        let view = &mut self.view;
        let rows = &self.rows;
        table
            .header(ROW, |mut header| {
                for (sort, name) in [
                    (Sort::Name, "Name"),
                    (Sort::Cpu, "CPU"),
                    (Sort::Gpu, "GPU"),
                    (Sort::Ram, "RAM"),
                    (Sort::Read, "Read"),
                    (Sort::Write, "Write"),
                ] {
                    header.col(|ui| {
                        if sort == Sort::Name {
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                heading(ui, view, sort, name);
                            });
                        } else {
                            heading(ui, view, sort, name);
                        }
                        rule(ui);
                    });
                }
                header.col(rule);
            })
            .body(|body| {
                body.rows(ROW, rows.len(), |mut row| {
                    let item = rows[row.index()];
                    let target = target(snapshot, item);
                    row.set_selected(selected == Some(&target));
                    let usage = match item {
                        Row::Group(i) => snapshot.groups[i].usage,
                        Row::Process(i, _) => snapshot.procs[i].usage,
                    };
                    row.col(|ui| {
                        rule(ui);
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            if name_cell(ui, snapshot, item, &view.open) {
                                toggled = Some(target.clone());
                            }
                        });
                    });
                    for text in [
                        percent(usage.cpu.map(f64::from)),
                        percent(usage.gpu.map(f64::from)),
                        size(usage.footprint),
                        rate(usage.read_rate),
                        rate(usage.write_rate),
                    ] {
                        row.col(|ui| {
                            rule(ui);
                            let quiet = text == DASH || text.starts_with("0 B") || text == "0.0%";
                            ui.label(if quiet { muted(text) } else { small(text) });
                        });
                    }
                    row.col(rule);
                    if row.response().clicked() {
                        clicked = Some(target);
                    }
                });
            });
        if self.rows.is_empty() {
            ui.label(muted("Nothing matches these filters."));
        }
        if let Some(Target::Group(key)) = toggled {
            if !self.view.open.remove(&key) {
                self.view.open.insert(key);
            }
        } else if let Some(target) = clicked {
            self.select(target);
            self.follow_selection(snapshot);
        }
    }

    fn detail(&mut self, ui: &mut Ui, cx: &mut Cx) {
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let Some(selected) = &self.selected else {
                ui.label(muted("Select a process to see its details and profile it."));
                return;
            };
            let group = matches!(selected.target, Target::Group(_));
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width() - 200.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.add(egui::Label::new(title(&selected.name)).truncate());
                    ui.add(egui::Label::new(muted(&selected.facts)).truncate());
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if selected.exited {
                        ui.label(muted("Exited"));
                    } else if cx.collector.recording().is_none()
                        && primary_button(ui, "Start profiling").clicked()
                    {
                        self.form = Some(Form {
                            target: Some(selected.target.clone()),
                            focus: true,
                            run: NewRun {
                                name: format!(
                                    "{} {}",
                                    selected.name,
                                    chrono::Local::now().format("%-d %b %H:%M")
                                ),
                                target: selected.name.clone(),
                                is_group: group,
                                ..Default::default()
                            },
                        });
                    }
                });
            });
            ui.add_space(4.0);
            let u = selected.usage;
            // Shared memory is counted once per member, so a group's RSS is too high.
            let rss = if group { "RSS (approx.)" } else { "RSS" };
            ui.columns(4, |columns| {
                let facts = [
                    ("CPU", percent(u.cpu.map(f64::from))),
                    ("GPU", percent(u.gpu.map(f64::from))),
                    ("Footprint", size(u.footprint)),
                    (rss, size(u.rss)),
                    ("Read", rate(u.read_rate)),
                    ("Write", rate(u.write_rate)),
                    ("Total read", size(u.read_total)),
                    ("Total written", size(u.write_total)),
                ];
                for (i, (name, value)) in facts.into_iter().enumerate() {
                    let ui = &mut columns[i % 4];
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(muted(name));
                    ui.label(small(value));
                    ui.add_space(4.0);
                }
            });
            let points = cx.collector.history(&selected.target);
            let now = points.last().map_or(0, |p| p.at);
            let line =
                |name: &str, color, pick: fn(&crate::collector::engine::Point) -> Option<f64>| {
                    let points = points.iter();
                    Series::new(
                        name,
                        color,
                        points.map(|p| ((p.at - now) as f64 / 1000.0, pick(p))),
                    )
                };
            let cpu = vec![line("CPU", ACCENT, |p| p.cpu.map(f64::from))];
            let ram = vec![line("RAM", ACCENT, |p| p.footprint.map(|v| v as f64))];
            let disk = vec![
                line("write", BORDER_STRONG, |p| p.write_rate.map(f64::from)),
                line("read", ACCENT, |p| p.read_rate.map(f64::from)),
            ];
            ui.spacing_mut().item_spacing.x = 24.0;
            ui.columns(3, |columns| {
                let x = || -60.0..=0.0;
                graph(
                    &mut columns[0],
                    "live cpu",
                    "CPU, 60 s",
                    48.0,
                    x(),
                    cpu,
                    percent_value,
                );
                graph(
                    &mut columns[1],
                    "live ram",
                    "RAM, 60 s",
                    48.0,
                    x(),
                    ram,
                    bytes,
                );
                graph(
                    &mut columns[2],
                    "live ssd",
                    "SSD",
                    48.0,
                    x(),
                    disk,
                    bytes_per_second,
                );
            });
        });
    }

    fn dialog(&mut self, ui: &Ui, cx: &mut Cx, board: &Board) {
        let Some(form) = &mut self.form else {
            return;
        };
        let (mut start, mut close) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("start profiling"))
            .frame(card_frame().fill(BG).shadow(SHADOW).inner_margin(24.0))
            .show(ui.ctx(), |ui| {
                ui.set_width(440.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(title(format!("Profile {}", form.run.target)));
                ui.label(muted(
                    "Saves one sample a second until you press Stop or it exits.",
                ));
                ui.add_space(8.0);
                ui.label(label("Name"));
                let name = field(ui, &mut form.run.name, "Name", "", 440.0);
                if std::mem::take(&mut form.focus) {
                    name.request_focus();
                }
                ui.label(label("Model used (optional)"));
                field(
                    ui,
                    &mut form.run.model,
                    "Model used",
                    "For example llama3.2:3b",
                    440.0,
                );
                let name = ui.label(label("Board card (optional)")).id;
                card_picker(ui, board, &mut form.run.card_id, name);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let ready = !form.run.name.trim().is_empty();
                    ui.add_enabled_ui(ready, |ui| {
                        start = primary_button(ui, "Start").clicked();
                    });
                    close = button(ui, "Cancel").clicked();
                    start |= ready && ui.input(|i| i.key_pressed(Key::Enter));
                });
            });
        if start && let Some(form) = self.form.take() {
            let started = now_ms();
            let mut run = form.run;
            run.name = run.name.trim().to_owned();
            run.model = run.model.trim().to_owned();
            let result = cx.store.start_run(&run, started);
            if let (Some(run_id), Some(target)) = (cx.check(result), form.target) {
                cx.collector.start_recording(Recording {
                    run_id,
                    name: run.name,
                    target,
                    started,
                });
            }
        } else if close || modal.should_close() {
            self.form = None;
        }
    }
}

fn card_picker(ui: &mut Ui, board: &Board, picked: &mut Option<i64>, name: egui::Id) {
    let first_line = |text: &str| {
        let line = text.lines().next().unwrap_or_default();
        if line.chars().count() > 44 {
            format!("{}…", line.chars().take(43).collect::<String>())
        } else {
            line.to_owned()
        }
    };
    let current = board
        .cards()
        .find(|c| Some(c.id) == *picked)
        .map_or_else(|| "None".to_owned(), |c| first_line(&c.text));
    ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
    egui::ComboBox::from_id_salt("board card")
        .width(440.0)
        .selected_text(small(current))
        .show_ui(ui, |ui| {
            ui.spacing_mut().interact_size.y = 32.0;
            ui.selectable_value(picked, None, small("None"));
            for card in board.cards() {
                ui.selectable_value(picked, Some(card.id), small(first_line(&card.text)));
            }
        })
        .response
        .labelled_by(name);
}

/// The line under a table cell, reaching across the gap to the next one.
fn rule(ui: &mut Ui) {
    let rect = ui.max_rect().expand2(vec2(4.0, 0.0));
    ui.painter().hline(rect.x_range(), rect.bottom(), line());
}

fn count(value: Option<u32>) -> String {
    value.map_or_else(|| DASH.into(), |v| v.to_string())
}

/// `Ok(None)` when the field is empty.
fn number(text: &str) -> Result<Option<f64>, ()> {
    match text.trim().trim_end_matches('%') {
        "" => Ok(None),
        text => text.parse().map(Some).map_err(|_| ()),
    }
}

fn target(snapshot: &Snapshot, row: Row) -> Target {
    match row {
        Row::Group(i) => Target::Group(snapshot.groups[i].key.clone()),
        Row::Process(i, _) => Target::Process(snapshot.procs[i].key),
    }
}

fn rows(snapshot: &Snapshot, view: &View) -> Vec<Row> {
    let search = view.search.trim().to_lowercase();
    let min_cpu = number(&view.min_cpu).ok().flatten();
    let min_ram = number(&view.min_ram)
        .ok()
        .flatten()
        .map(|mb| mb * 1048576.0);
    let named = |p: &Proc| {
        p.name.to_lowercase().contains(&search) || p.key.pid.to_string().starts_with(&search)
    };
    // A figure macOS withholds cannot be shown to meet a minimum.
    let big_enough = |u: &Usage| {
        min_cpu.is_none_or(|min| u.cpu.is_some_and(|v| f64::from(v) >= min))
            && min_ram.is_none_or(|min| u.footprint.is_some_and(|v| v as f64 >= min))
    };
    let compare = |a: (&str, &Usage, ProcKey), b: (&str, &Usage, ProcKey)| {
        let by_name = || a.0.to_lowercase().cmp(&b.0.to_lowercase());
        let order = if view.sort == Sort::Name {
            if view.descending {
                by_name().reverse()
            } else {
                by_name()
            }
        } else {
            match (value(a.1, view.sort), value(b.1, view.sort)) {
                (Some(a), Some(b)) if view.descending => b.total_cmp(&a),
                (Some(a), Some(b)) => a.total_cmp(&b),
                // Unknown goes last whichever way the list is sorted.
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            }
        };
        order.then_with(by_name).then_with(|| a.2.cmp(&b.2))
    };
    let proc_sort = |list: &mut Vec<usize>| {
        list.sort_by(|&a, &b| {
            let (a, b) = (&snapshot.procs[a], &snapshot.procs[b]);
            compare((&a.name, &a.usage, a.key), (&b.name, &b.usage, b.key))
        });
    };

    if !view.grouped {
        let mut list: Vec<usize> = (0..snapshot.procs.len())
            .filter(|&i| {
                let p = &snapshot.procs[i];
                (p.mine || !view.mine) && named(p) && big_enough(&p.usage)
            })
            .collect();
        proc_sort(&mut list);
        return list.into_iter().map(|i| Row::Process(i, false)).collect();
    }

    let mut groups: Vec<usize> = (0..snapshot.groups.len())
        .filter(|&i| {
            let g = &snapshot.groups[i];
            let mut members = g.members.iter().map(|&i| &snapshot.procs[i]);
            (!view.mine || members.clone().any(|p| p.mine))
                && (g.name.to_lowercase().contains(&search) || members.any(named))
                && big_enough(&g.usage)
        })
        .collect();
    groups.sort_by(|&a, &b| {
        let (a, b) = (&snapshot.groups[a], &snapshot.groups[b]);
        let first = |g: &crate::collector::Group| snapshot.procs[g.members[0]].key;
        compare((&a.name, &a.usage, first(a)), (&b.name, &b.usage, first(b)))
    });
    let mut rows = Vec::new();
    for i in groups {
        let group = &snapshot.groups[i];
        rows.push(Row::Group(i));
        if group.members.len() > 1 && view.open.contains(&group.key) {
            let mut members = group.members.clone();
            proc_sort(&mut members);
            rows.extend(members.into_iter().map(|i| Row::Process(i, true)));
        }
    }
    rows
}

fn value(usage: &Usage, sort: Sort) -> Option<f64> {
    match sort {
        Sort::Name => None,
        Sort::Cpu => usage.cpu.map(f64::from),
        Sort::Gpu => usage.gpu.map(f64::from),
        Sort::Ram => usage.footprint.map(|v| v as f64),
        Sort::Read => usage.read_rate,
        Sort::Write => usage.write_rate,
        Sort::Disk => Some(usage.read_rate? + usage.write_rate?),
    }
}

fn heading(ui: &mut Ui, view: &mut View, sort: Sort, name: &str) {
    let active =
        view.sort == sort || view.sort == Sort::Disk && matches!(sort, Sort::Read | Sort::Write);
    let arrow = match (active, view.descending) {
        (false, _) => "",
        (_, true) => " ↓",
        (_, false) => " ↑",
    };
    let color = if active { ACCENT_TEXT } else { TEXT };
    let galley = ui
        .painter()
        .layout_no_wrap(format!("{name}{arrow}"), semibold(14.0), color);
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x, ROW), Sense::click());
    let text = format!("Sort by {name}");
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &text));
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    focus_ring(ui, &response);
    if response.clicked() {
        view.descending = if view.sort == sort {
            !view.descending
        } else {
            sort != Sort::Name
        };
        view.sort = sort;
    }
}

/// Returns true when the group's arrow is clicked.
fn name_cell(ui: &mut Ui, snapshot: &Snapshot, row: Row, open: &HashSet<GroupKey>) -> bool {
    let mut toggled = false;
    ui.spacing_mut().item_spacing.x = 8.0;
    match row {
        Row::Group(i) => {
            let group = &snapshot.groups[i];
            let (_, rect) = ui.allocate_space(vec2(20.0, ROW));
            if group.members.len() > 1 {
                let is_open = open.contains(&group.key);
                let verb = if is_open { "Close" } else { "Open" };
                let id = egui::Id::unique(("toggle", &group.key));
                let name = format!("{verb} {}", group.name);
                toggled =
                    widgets::icon_button(ui, rect, id, &name, |painter, rect: Rect, color| {
                        widgets::chevron(painter, rect, is_open, color);
                    })
                    .clicked();
            }
            ui.label(small(&*group.name));
            if group.members.len() > 1 {
                ui.label(muted(group.members.len().to_string()));
            }
        }
        Row::Process(i, nested) => {
            let proc = &snapshot.procs[i];
            ui.add_space(if nested { 44.0 } else { 8.0 });
            ui.label(small(&*proc.name));
            ui.label(muted(proc.key.pid.to_string()));
        }
    }
    toggled
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::engine::Engine;
    use crate::collector::{RawProc, Reading};
    use std::time::{Duration, Instant};

    fn proc(pid: u32, name: &str, bundle: Option<&str>, cpu: Option<u64>, mine: bool) -> RawProc {
        RawProc {
            key: ProcKey { pid, start: 1 },
            ppid: Some(1),
            name: name.into(),
            bundle: bundle.map(Into::into),
            user: "me".into(),
            mine,
            session_shell: false,
            cpu_ns: cpu,
            footprint: cpu.map(|_| u64::from(pid) << 20),
            rss: None,
            read_total: None,
            write_total: None,
            threads: None,
            gpu_ns: None,
        }
    }

    fn snapshot() -> Snapshot {
        let procs = |busy: u64| Reading {
            procs: vec![
                proc(10, "Ollama", Some("/A/Ollama.app"), Some(0), true),
                proc(11, "runner", Some("/A/Ollama.app"), Some(busy), true),
                proc(20, "editor", None, Some(busy / 2), true),
                proc(30, "rootd", None, None, false),
            ],
            ..Default::default()
        };
        let mut engine = Engine::default();
        let t = Instant::now();
        engine.tick(t, 1_000_000, procs(0));
        let later = t + Duration::from_secs(1);
        engine.tick(later, 1_001_000, procs(1_000_000_000)).unwrap()
    }

    fn names(view: &View) -> Vec<String> {
        let snap = snapshot();
        let name = |row: &Row| match *row {
            Row::Group(i) => snap.groups[i].name.to_string(),
            Row::Process(i, _) => snap.procs[i].name.to_string(),
        };
        rows(&snap, view).iter().map(name).collect()
    }

    #[test]
    fn sorts_with_unknown_last_either_way() {
        let mut view = View::default();
        assert_eq!(names(&view), ["Ollama", "editor", "rootd"]);
        view.descending = false;
        assert_eq!(names(&view), ["editor", "Ollama", "rootd"]);
    }

    #[test]
    fn filters() {
        let with = |change: fn(&mut View)| {
            let mut view = View::default();
            change(&mut view);
            names(&view)
        };
        assert_eq!(with(|v| v.search = "RUNN".into()), ["Ollama"]);
        assert_eq!(with(|v| v.search = "20".into()), ["editor"]);
        assert_eq!(with(|v| v.min_cpu = "60".into()), ["Ollama"]);
        assert_eq!(with(|v| v.min_ram = "20.5".into()), ["Ollama"]);
        assert_eq!(with(|v| v.mine = true), ["Ollama", "editor"]);
        assert_eq!(with(|v| v.min_cpu = "abc".into()).len(), 3);
        let flat = with(|v| v.grouped = false);
        assert_eq!(flat, ["runner", "editor", "Ollama", "rootd"]);
    }

    #[test]
    fn open_group_lists_members() {
        let mut view = View::default();
        view.open.insert(GroupKey::App("/A/Ollama.app".into()));
        assert_eq!(
            names(&view),
            ["Ollama", "runner", "Ollama", "editor", "rootd"]
        );
    }
}
