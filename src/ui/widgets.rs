//! Shared controls, following the design system's component notes.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Frame, Margin, Painter, Rect, Response, Sense, Stroke,
    StrokeKind, TextEdit, Ui, WidgetInfo, Role, pos2, vec2,
};
use egui_plot::{HoverPosition, Line, Plot, PlotPoints};

use super::theme::*;

fn describe(response: &Response, kind: Role, text: &str) {
    let enabled = response.enabled();
    response.widget_info(|| WidgetInfo::labeled(kind, enabled, text));
}

/// A solid 2px ring with a 2px gap, for keyboard users.
pub fn focus_ring(ui: &Ui, response: &Response) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            RADIUS,
            Stroke::new(2.0, TEXT),
            StrokeKind::Outside,
        );
    }
}

/// The main action. Use one per view.
pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    button_with(ui, text, true)
}

pub fn button(ui: &mut Ui, text: &str) -> Response {
    button_with(ui, text, false)
}

fn button_with(ui: &mut Ui, text: &str, primary: bool) -> Response {
    let color = if primary { ON_ACCENT } else { TEXT };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), medium(16.0), color);
    let size = vec2(galley.size().x + 32.0, CONTROL_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    describe(&response, Role::Button, text);
    let lit = response.hovered() || response.has_focus();
    let (fill, border) = match (primary, lit) {
        (true, false) => (ACCENT, ACCENT),
        (true, true) => (ACCENT_STRONG, ACCENT_STRONG),
        (false, false) => (BG, BORDER_STRONG),
        (false, true) => (ACCENT_SOFT, TEXT),
    };
    let stroke = Stroke::new(1.0, border);
    ui.painter()
        .rect(rect, RADIUS, fill, stroke, StrokeKind::Inside);
    let at = rect.center() - galley.size() / 2.0;
    ui.painter().galley(at, galley, color);
    focus_ring(ui, &response);
    response
}

/// A quiet action that reads as a link.
pub fn link(ui: &mut Ui, text: &str) -> Response {
    // The same line height as a label, so the two line up side by side.
    let galley = egui::WidgetText::from(small(text)).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        regular(14.0),
    );
    let size = vec2(galley.size().x, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    describe(&response, Role::Link, text);
    let (color, width) = if response.hovered() {
        (TEXT, 2.0)
    } else {
        (ACCENT_TEXT, 1.0)
    };
    let at = Align2::LEFT_CENTER.anchor_size(rect.left_center(), galley.size());
    ui.painter()
        .galley_with_override_text_color(at.min, galley, color);
    ui.painter()
        .hline(rect.x_range(), at.max.y - 1.0, Stroke::new(width, color));
    focus_ring(ui, &response);
    response
}

/// A small switch, for picking any number of things from a row.
pub fn chip(ui: &mut Ui, text: &str, label: &str, on: bool) -> Response {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), regular(14.0), TEXT);
    job.wrap = egui::text::TextWrapping::truncate_at_width(240.0);
    let galley = ui.painter().layout_job(job);
    let size = vec2(galley.size().x + 20.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let enabled = response.enabled();
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, on, label));
    let fill = if on { ACCENT_SOFT } else { BG };
    let border = match (on, response.hovered()) {
        (true, _) => ACCENT_TEXT,
        (false, true) => BORDER_STRONG,
        (false, false) => BORDER,
    };
    let stroke = Stroke::new(1.0, border);
    ui.painter()
        .rect(rect, RADIUS, fill, stroke, StrokeKind::Inside);
    let at = rect.center() - galley.size() / 2.0;
    ui.painter().galley(at, galley, TEXT);
    focus_ring(ui, &response);
    response
}

/// A row of tabs. Returns the one clicked.
pub fn tabs<T: Copy + PartialEq>(ui: &mut Ui, current: T, items: &[(T, &str)]) -> Option<T> {
    let mut clicked = None;
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 32.0;
        for &(value, text) in items {
            let active = value == current;
            let galley = ui
                .painter()
                .layout_no_wrap(text.to_owned(), medium(16.0), TEXT);
            let (rect, response) =
                ui.allocate_exact_size(vec2(galley.size().x, CONTROL_HEIGHT), Sense::click());
            let enabled = response.enabled();
            response.widget_info(|| {
                WidgetInfo::selected(Role::Tab, enabled, active, text)
            });
            let color = if active || response.hovered() {
                ACCENT_TEXT
            } else {
                TEXT
            };
            let at = rect.center() - galley.size() / 2.0;
            ui.painter()
                .galley_with_override_text_color(at, galley, color);
            if active {
                let y = rect.bottom() - 1.0;
                ui.painter()
                    .hline(rect.x_range(), y, Stroke::new(2.0, ACCENT));
            }
            focus_ring(ui, &response);
            if response.clicked() {
                clicked = Some(value);
            }
        }
    });
    let edge = ui.max_rect().x_range();
    ui.painter().hline(edge, row.response.rect.bottom(), line());
    clicked
}

/// A one-line text field with a visible edge.
pub fn field(ui: &mut Ui, value: &mut String, label: &str, hint: &str, width: f32) -> Response {
    let response = TextEdit::singleline(value)
        .font(regular(16.0))
        .text_color(TEXT)
        .hint_text(muted(hint).font(regular(14.0)))
        .frame(control_frame())
        .desired_width(width)
        .min_size(vec2(0.0, CONTROL_HEIGHT - 18.0))
        .align(Align2::LEFT_CENTER)
        .show(ui)
        .response
        .response;
    name_input(&response, label, value);
    if response.has_focus() {
        let ring = Stroke::new(2.0, TEXT);
        ui.painter()
            .rect_stroke(response.rect, RADIUS, ring, StrokeKind::Inside);
    }
    response
}

/// Gives a text field a name for screen readers.
pub fn name_input(response: &Response, label: &str, value: &str) {
    let enabled = response.enabled();
    response.widget_info(|| {
        let mut info = WidgetInfo::text_edit(enabled, "", value, "");
        info.label = Some(label.to_owned());
        info
    });
}

fn control_frame() -> Frame {
    Frame::new()
        .fill(BG)
        .stroke(line_strong())
        .corner_radius(RADIUS)
        .inner_margin(Margin::symmetric(12, 8))
}

pub fn card_frame() -> Frame {
    Frame::new()
        .stroke(line())
        .corner_radius(RADIUS)
        .inner_margin(Margin::same(16))
}

/// A thin horizontal meter.
pub fn meter(ui: &mut Ui, fraction: Option<f32>) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(2), BORDER);
    if let Some(fraction) = fraction {
        let mut filled = rect;
        filled.set_width(rect.width() * fraction.clamp(0.0, 1.0));
        ui.painter()
            .rect_filled(filled, CornerRadius::same(2), ACCENT);
    }
}

/// A close cross. The font has no such glyph, so it is drawn.
pub fn cross(painter: &Painter, rect: Rect, color: Color32) {
    let r = Rect::from_center_size(rect.center(), vec2(9.0, 9.0));
    let stroke = Stroke::new(1.5, color);
    painter.line_segment([r.left_top(), r.right_bottom()], stroke);
    painter.line_segment([r.right_top(), r.left_bottom()], stroke);
}

/// Points right when closed and down when open.
pub fn chevron(painter: &Painter, rect: Rect, open: bool, color: Color32) {
    let c = rect.center();
    let points = if open {
        [pos2(-4.0, -2.0), pos2(0.0, 2.0), pos2(4.0, -2.0)]
    } else {
        [pos2(-2.0, -4.0), pos2(2.0, 0.0), pos2(-2.0, 4.0)]
    };
    let points = points.map(|p| c + p.to_vec2()).to_vec();
    painter.line(points, Stroke::new(1.5, color));
}

pub fn icon_button(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    name: &str,
    draw: impl FnOnce(&Painter, Rect, Color32),
) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    describe(&response, Role::Button, name);
    let color = if response.hovered() || response.has_focus() {
        ACCENT_TEXT
    } else {
        TEXT
    };
    draw(ui.painter(), rect, color);
    focus_ring(ui, &response);
    response
}

pub struct Series {
    pub name: String,
    pub color: Color32,
    pub points: Vec<[f64; 2]>,
}

impl Series {
    /// Leaves out the seconds with no reading.
    pub fn new(
        name: impl Into<String>,
        color: Color32,
        points: impl Iterator<Item = (f64, Option<f64>)>,
    ) -> Self {
        Self {
            name: name.into(),
            color,
            points: points.filter_map(|(x, y)| Some([x, y?])).collect(),
        }
    }
}

/// A line graph with its name and peak above it, and values on hover.
pub fn graph(
    ui: &mut Ui,
    id: &str,
    heading: &str,
    height: f32,
    x: std::ops::RangeInclusive<f64>,
    series: Vec<Series>,
    format: fn(f64) -> String,
) {
    draw_graph(ui, id, heading, height, x, series, format, true);
}

/// For graphs whose colours are explained elsewhere on the page.
pub fn graph_without_key(
    ui: &mut Ui,
    id: &str,
    heading: &str,
    height: f32,
    x: std::ops::RangeInclusive<f64>,
    series: Vec<Series>,
    format: fn(f64) -> String,
) {
    draw_graph(ui, id, heading, height, x, series, format, false);
}

#[allow(clippy::too_many_arguments)]
fn draw_graph(
    ui: &mut Ui,
    id: &str,
    heading: &str,
    height: f32,
    x: std::ops::RangeInclusive<f64>,
    series: Vec<Series>,
    format: fn(f64) -> String,
    show_key: bool,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
        let values = || series.iter().flat_map(|s| s.points.iter().map(|p| p[1]));
        let peak = values().fold(f64::NEG_INFINITY, f64::max);
        ui.horizontal(|ui| {
            ui.label(small(heading));
            if show_key && series.len() > 1 {
                for s in &series {
                    key(ui, s.color);
                    ui.label(muted(&s.name));
                }
            }
        });
        if values().next().is_none() {
            ui.label(muted("No readings yet"));
            ui.allocate_space(vec2(ui.available_width(), (height - 26.0).max(0.0)));
            return;
        }
        let start = *x.start();
        let live = start < 0.0;
        // Room above the peak, and a flat line at zero stays on the floor.
        let top = if peak > 0.0 { peak * 1.1 } else { 1.0 };
        let response = Plot::new(id)
            .height(height)
            .show_axes(false)
            .show_grid(false)
            .show_background(false)
            .show_x(false)
            .show_y(false)
            .allow_zoom(false)
            .allow_drag(false)
            .allow_scroll(false)
            .allow_boxed_zoom(false)
            .allow_double_click_reset(false)
            .set_margin_fraction(vec2(0.0, 0.0))
            .cursor_color(BORDER_STRONG)
            .label_formatter(move |at| match at {
                HoverPosition::NearDataPoint {
                    plot_name,
                    position,
                    ..
                } => {
                    let when = if live {
                        format!("{:.0}s ago", -position.x)
                    } else {
                        crate::format::duration(position.x as i64)
                    };
                    Some(format!("{plot_name} {}\n{when}", format(position.y)))
                }
                HoverPosition::Elsewhere { .. } => None,
            })
            .show(ui, |plot| {
                plot.set_plot_bounds_x(x);
                plot.set_plot_bounds_y(0.0..=top);
                for s in series {
                    plot.line(
                        Line::new(s.name, PlotPoints::from(s.points))
                            .color(s.color)
                            .width(1.5),
                    );
                }
            });
        let rect = response.response.rect;
        ui.painter().hline(rect.x_range(), rect.bottom(), line());
        ui.label(muted(format!("peak {}", format(peak))));
    });
}

/// The short line that ties a name to its colour on a graph.
pub fn key(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(16.0, 22.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(2.0, color));
}
