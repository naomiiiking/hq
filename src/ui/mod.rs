//! The window: live cards on the left, three tabs on the right.

mod art;
mod board;
mod metrics;
mod processes;
mod profiles;
pub mod theme;
mod widgets;

use std::time::{Duration, Instant};

use chrono::Timelike;
use eframe::egui::{
    self, Align, CentralPanel, Frame, Key, Layout, Margin, Modifiers, Panel, ScrollArea, Ui,
};

use crate::collector::worker::{Collector, Recording};
use crate::format;
use crate::store::{Card, Store};
use board::Board;
use processes::Processes;
use profiles::Profiles;
use theme::*;

/// What the cards on the left take up, with the gap above them.
const METRICS_HEIGHT: f32 = 696.0;

const NOTICE_LASTS: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Board,
    Processes,
    Profiles,
}

enum Action {
    RestoreCard(Card, usize),
    ViewRun(i64),
}

/// A short message under the tabs' content. One at a time.
struct Notice {
    text: String,
    error: bool,
    action: Option<(&'static str, Action)>,
    until: Instant,
}

impl Notice {
    fn new(text: impl Into<String>, action: Option<(&'static str, Action)>) -> Self {
        Self {
            text: text.into(),
            error: false,
            action,
            until: Instant::now() + NOTICE_LASTS,
        }
    }

    fn error(text: impl Into<String>) -> Self {
        Self {
            error: true,
            ..Self::new(text, None)
        }
    }
}

/// What the tabs share.
struct Cx<'a> {
    store: &'a mut Store,
    collector: &'a Collector,
    notice: &'a mut Option<Notice>,
}

impl Cx<'_> {
    /// Shows a failed save to the user instead of losing it.
    fn check<T>(&mut self, result: rusqlite::Result<T>) -> Option<T> {
        result
            .map_err(|error| *self.notice = Some(Notice::error(format!("Not saved: {error}"))))
            .ok()
    }
}

pub struct App {
    // Dropped before `store`, which waits for a run in progress to be closed.
    collector: Collector,
    store: Store,
    tab: Tab,
    board: Board,
    processes: Processes,
    profiles: Profiles,
    notice: Option<Notice>,
    recording: Option<Recording>,
}

impl App {
    pub fn new(ctx: &egui::Context, store: Store, collector: Collector) -> rusqlite::Result<Self> {
        theme::install(ctx);
        Ok(Self {
            board: Board::load(&store)?,
            profiles: Profiles::load(&store)?,
            processes: Processes::default(),
            tab: Tab::Board,
            notice: None,
            recording: None,
            collector,
            store,
        })
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let snapshot = self.collector.snapshot();
        self.follow_recording();

        let width = (ui.available_width() * 0.28).clamp(320.0, 376.0);
        let side = Panel::left("metrics")
            .exact_size(width)
            .resizable(false)
            .frame(Frame::new().fill(BG).inner_margin(Margin::same(16)))
            .show(ui, |ui| {
                // Shrinks in a short window before the cards have to scroll.
                let art = (ui.available_height() - METRICS_HEIGHT).clamp(72.0, 200.0);
                ScrollArea::vertical()
                    .show(ui, |ui| {
                        art::show(ui, art);
                        ui.add_space(8.0);
                        metrics::show(ui, snapshot.as_deref())
                    })
                    .inner
            });
        if let Some(sort) = side.inner {
            self.tab = Tab::Processes;
            self.processes.sort_by(sort);
        }

        let frame = Frame::new()
            .fill(BG)
            .inner_margin(Margin::symmetric(24, 16));
        CentralPanel::no_frame().frame(frame).show(ui, |ui| {
            self.header(ui);
            ui.add_space(8.0);
            self.notice(ui);
            let mut cx = Cx {
                store: &mut self.store,
                collector: &self.collector,
                notice: &mut self.notice,
            };
            match self.tab {
                Tab::Board => self.board.show(ui, &mut cx),
                Tab::Processes => {
                    self.processes
                        .show(ui, &mut cx, snapshot.as_deref(), &self.board);
                }
                Tab::Profiles => self.profiles.show(ui, &mut cx, &self.board),
            }
        });
    }

    /// Notices when a run ends, whether by the Stop button or the process exiting.
    fn follow_recording(&mut self) {
        if let Some(error) = self.collector.take_error() {
            self.notice = Some(Notice::error(error));
        }
        let now = self.collector.recording();
        if let (Some(ended), None) = (&self.recording, &now) {
            self.notice = Some(Notice::new(
                format!("Profile saved: {}", ended.name),
                Some(("View", Action::ViewRun(ended.run_id))),
            ));
            match Profiles::load(&self.store) {
                Ok(profiles) => self.profiles.refresh(profiles),
                Err(error) => self.notice = Some(Notice::error(error.to_string())),
            }
        }
        self.recording = now;
    }

    fn header(&mut self, ui: &mut Ui) {
        let now = chrono::Local::now();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(display(format!("{} Naomi", greeting(now.hour()))));
                ui.label(
                    title(match self.tab {
                        Tab::Board => self.board.name(0),
                        Tab::Processes => "Processes",
                        Tab::Profiles => "Profiles",
                    })
                    .color(MUTED),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.with_layout(Layout::top_down(Align::Max), |ui| {
                        ui.label(small(now.format("%a %-d %b %Y").to_string()));
                        ui.label(muted(now.format("%H:%M").to_string()));
                    });
                });
            });
        });
        let items = [
            (Tab::Board, "Board"),
            (Tab::Processes, "Processes"),
            (Tab::Profiles, "Profiles"),
        ];
        if let Some(tab) = widgets::tabs(ui, self.tab, &items) {
            self.tab = tab;
        }
        if let Some(recording) = &self.recording {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if widgets::primary_button(ui, "Stop").clicked() {
                    self.collector.stop_recording();
                }
                let elapsed = (crate::collector::now_ms() - recording.started) / 1000;
                ui.add_space(8.0);
                ui.label(label("Recording"));
                ui.label(small(&recording.name));
                ui.label(muted(format!("· {}", format::duration(elapsed))));
            });
        }
    }

    /// Takes its own row, so it never covers anything.
    fn notice(&mut self, ui: &mut Ui) {
        if self
            .notice
            .as_ref()
            .is_some_and(|n| n.until < Instant::now())
        {
            self.notice = None;
        }
        let Some(notice) = &self.notice else {
            return;
        };
        let typing = ui.ctx().egui_wants_keyboard_input();
        let undo = matches!(notice.action, Some((_, Action::RestoreCard(..))))
            && !typing
            && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z));
        let (mut act, mut close) = (undo, false);
        Panel::bottom("notice")
            .frame(Frame::new().inner_margin(Margin {
                top: 16,
                ..Margin::ZERO
            }))
            .show_separator_line(false)
            .show(ui, |ui| {
                let frame = widgets::card_frame()
                    .inner_margin(Margin::symmetric(16, 8))
                    .shadow(SHADOW)
                    .fill(BG);
                frame.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if notice.error {
                            ui.label(small("Error").color(DANGER));
                        }
                        ui.label(small(&notice.text));
                        if let Some((text, _)) = &notice.action {
                            ui.add_space(8.0);
                            act |= widgets::link(ui, text).clicked();
                        }
                        ui.add_space(8.0);
                        let (_, rect) = ui.allocate_space(egui::vec2(28.0, 28.0));
                        let id = egui::Id::unique("dismiss notice");
                        close =
                            widgets::icon_button(ui, rect, id, "Dismiss notice", widgets::cross)
                                .clicked();
                    });
                });
            });
        if act {
            let action = self.notice.take().and_then(|n| n.action);
            let mut cx = Cx {
                store: &mut self.store,
                collector: &self.collector,
                notice: &mut self.notice,
            };
            match action {
                Some((_, Action::RestoreCard(card, index))) => {
                    self.board.restore(&mut cx, card, index);
                }
                Some((_, Action::ViewRun(id))) => {
                    self.tab = Tab::Profiles;
                    self.profiles.pick_only(id);
                }
                None => {}
            }
        } else if close {
            self.notice = None;
        }
    }
}

fn greeting(hour: u32) -> &'static str {
    match hour {
        5..12 => "Good morning",
        12..21 => "Good evening",
        _ => "Good night",
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        // The collector asks for a repaint after each snapshot, so nothing is scheduled here.
        self.show(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::greeting;

    #[test]
    fn greeting_follows_the_clock() {
        let at = |hours: [u32; 2]| hours.map(greeting);
        assert_eq!(at([5, 11]), ["Good morning"; 2]);
        assert_eq!(at([12, 20]), ["Good evening"; 2]);
        assert_eq!(at([21, 4]), ["Good night"; 2]);
    }
}
