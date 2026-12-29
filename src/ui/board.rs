//! Three columns of plain text cards with tags. Every change is saved as it happens.

use std::collections::BTreeSet;
use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, Galley, Id, Key, KeyboardShortcut, LayerId, Modifiers, Order, Pos2,
    Rect, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2, WidgetInfo,
    pos2, vec2,
};

use super::theme::*;
use super::widgets::{chip, cross, focus_ring, icon_button, link, name_input};
use super::{Action, Cx, Notice};
use crate::store::{COLUMNS, Card, Store};

const PAD: f32 = 12.0;

#[derive(Default)]
pub struct Board {
    names: [String; COLUMNS],
    columns: [Vec<Card>; COLUMNS],
    editing: Option<Editing>,
    renaming: Option<Renaming>,
    drag: Option<Drag>,
    /// Only cards with one of these tags are shown, or every card if there are none.
    filter: BTreeSet<String>,
}

struct Editing {
    id: i64,
    /// The text before editing, so that emptying a card can be undone.
    before: String,
    /// As typed. The card gets them once editing ends, so the filters hold still meanwhile.
    tags: String,
    focus: bool,
}

struct Renaming {
    column: usize,
    name: String,
    focus: bool,
}

struct Drag {
    id: i64,
    /// From the card's corner to the pointer.
    grab: Vec2,
    size: Vec2,
}

/// Where cards were drawn this frame, to work out where a drop lands.
struct Drawn {
    column: Rect,
    list: Rect,
    cards: Vec<(i64, Rect)>,
}

impl Board {
    pub fn load(store: &Store) -> rusqlite::Result<Self> {
        let mut board = Self {
            names: store.column_names()?,
            ..Default::default()
        };
        for card in store.cards()? {
            board.columns[card.column].push(card);
        }
        Ok(board)
    }

    /// Cards that a profile run can link to.
    pub fn cards(&self) -> impl Iterator<Item = &Card> {
        self.columns.iter().flatten().filter(|c| !c.text.is_empty())
    }

    pub fn name(&self, column: usize) -> &str {
        &self.names[column]
    }

    fn find(&self, id: i64) -> Option<(usize, usize)> {
        self.columns.iter().enumerate().find_map(|(column, cards)| {
            let index = cards.iter().position(|c| c.id == id)?;
            Some((column, index))
        })
    }

    /// Puts a deleted card back where it was.
    pub fn restore(&mut self, cx: &mut Cx, card: Card, index: usize) {
        let column = card.column;
        let result = cx.store.place_card(&card, column, index);
        if cx.check(result).is_some() {
            let cards = &mut self.columns[column];
            cards.insert(index.min(cards.len()), card);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, cx: &mut Cx) {
        self.filters(ui);
        let area = ui.available_rect_before_wrap();
        let gap = 16.0;
        let width = (area.width() - gap * (COLUMNS as f32 - 1.0)) / COLUMNS as f32;
        let drawn: [Drawn; COLUMNS] = std::array::from_fn(|column| {
            let left = area.left() + column as f32 * (width + gap);
            let rect = Rect::from_min_size(pos2(left, area.top()), vec2(width, area.height()));
            self.column(ui, cx, column, rect)
        });
        ui.advance_cursor_after_rect(area);
        self.dragging(ui, cx, &drawn);
    }

    /// One switch for each tag in use. Takes no room until there is a tag.
    fn filters(&mut self, ui: &mut Ui) {
        let cards = self.columns.iter().flatten();
        let used: BTreeSet<String> = cards.flat_map(|c| c.tags.iter().cloned()).collect();
        // A filter whose last card is gone could no longer be switched off.
        self.filter.retain(|tag| used.contains(tag));
        if used.is_empty() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for tag in used {
                let on = self.filter.contains(&tag);
                let label = format!("Show cards tagged {tag}");
                if chip(ui, &format!("#{tag}"), &label, on).clicked() && !self.filter.remove(&tag) {
                    self.filter.insert(tag);
                }
            }
            if !self.filter.is_empty() && link(ui, "Clear filter").clicked() {
                self.filter.clear();
            }
        });
        ui.add_space(4.0);
    }

    fn is_shown(&self, card: &Card) -> bool {
        self.filter.is_empty()
            || card.tags.iter().any(|tag| self.filter.contains(tag))
            || self.editing.as_ref().is_some_and(|e| e.id == card.id)
    }

    fn column(&mut self, ui: &mut Ui, cx: &mut Cx, column: usize, rect: Rect) -> Drawn {
        ui.painter()
            .rect_stroke(rect, RADIUS, line(), StrokeKind::Inside);
        let inner = rect.shrink(16.0);
        let header = Rect::from_min_size(inner.min, vec2(inner.width(), 28.0));
        let footer = Rect::from_min_max(pos2(inner.left(), inner.bottom() - 28.0), inner.max);
        let list = Rect::from_min_max(
            pos2(inner.left(), header.bottom() + 8.0),
            pos2(inner.right(), footer.top() - 8.0),
        );
        self.header(ui, cx, column, header);

        let mut cards = Vec::new();
        ui.scope_builder(UiBuilder::new().max_rect(list), |ui| {
            ScrollArea::vertical()
                .id_salt(("column", column))
                .auto_shrink(false)
                // Dragging moves cards, so only the wheel scrolls.
                .scroll_source(egui::containers::scroll_area::ScrollSource {
                    drag: egui::containers::scroll_area::DragScroll::Never,
                    ..Default::default()
                })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let ids: Vec<i64> = self.columns[column]
                        .iter()
                        .filter(|c| self.is_shown(c))
                        .map(|c| c.id)
                        .collect();
                    for id in ids {
                        let rect = if self.editing.as_ref().is_some_and(|e| e.id == id) {
                            self.edit_card(ui, cx, id)
                        } else {
                            self.card(ui, cx, id)
                        };
                        cards.push((id, rect));
                    }
                });
        });
        ui.scope_builder(UiBuilder::new().max_rect(footer), |ui| {
            if link(ui, "Add card").clicked() {
                self.add(cx, column);
            }
        });
        Drawn {
            column: rect,
            list,
            cards,
        }
    }

    fn header(&mut self, ui: &mut Ui, cx: &mut Cx, column: usize, rect: Rect) {
        if let Some(renaming) = self.renaming.as_mut().filter(|r| r.column == column) {
            let edit = TextEdit::singleline(&mut renaming.name)
                .font(medium(16.0))
                .text_color(TEXT)
                .char_limit(40)
                .margin(egui::Margin::ZERO)
                .frame(egui::Frame::NONE);
            let response = ui.put(rect, edit);
            name_input(&response, "Column name", &renaming.name);
            ui.painter()
                .hline(rect.x_range(), rect.bottom(), Stroke::new(2.0, TEXT));
            if std::mem::take(&mut renaming.focus) {
                response.request_focus();
            } else if !response.has_focus() {
                let name = renaming.name.trim().to_owned();
                self.renaming = None;
                let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
                if !name.is_empty() && !cancelled {
                    let result = cx.store.rename_column(column, &name);
                    if cx.check(result).is_some() {
                        self.names[column] = name;
                    }
                }
            }
            return;
        }
        let cards = &self.columns[column];
        let count = if self.filter.is_empty() {
            cards.len().to_string()
        } else {
            let shown = cards.iter().filter(|c| self.is_shown(c)).count();
            format!("{shown} of {}", cards.len())
        };
        let count = ui.painter().text(
            rect.right_center(),
            Align2::RIGHT_CENTER,
            count,
            regular(14.0),
            MUTED,
        );
        let name = &self.names[column];
        let mut job = egui::text::LayoutJob::simple_singleline(name.clone(), medium(16.0), TEXT);
        job.wrap = egui::text::TextWrapping::truncate_at_width(count.left() - rect.left() - 8.0);
        let galley = ui.painter().layout_job(job);
        let area = Align2::LEFT_CENTER.anchor_size(rect.left_center(), galley.size());
        let response = ui.interact(area, Id::unique(("column name", column)), Sense::click());
        let label = format!("Rename column {name}");
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
        let color = if response.hovered() {
            ACCENT_TEXT
        } else {
            TEXT
        };
        ui.painter()
            .galley_with_override_text_color(area.min, galley, color);
        focus_ring(ui, &response);
        if response.on_hover_text("Click to rename").clicked() {
            self.renaming = Some(Renaming {
                column,
                name: self.names[column].clone(),
                focus: true,
            });
        }
    }

    fn card(&mut self, ui: &mut Ui, cx: &mut Cx, id: i64) -> Rect {
        let Some((column, index)) = self.find(id) else {
            return Rect::NOTHING;
        };
        let text = self.columns[column][index].text.clone();
        let width = ui.available_width();
        let tags = &self.columns[column][index].tags;
        let label = if tags.is_empty() {
            text.clone()
        } else {
            format!("{text}, tagged {}", tags.join(", "))
        };
        let face = Face::new(ui.painter(), &self.columns[column][index], width);
        let height = face.height();
        let (_, rect) = ui.allocate_space(vec2(width, height));
        let response = ui.interact(rect, Id::unique(("card", id)), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));

        let dragged = self.drag.as_ref().is_some_and(|d| d.id == id);
        paint_card(ui.painter(), rect, response.hovered());
        face.paint(ui.painter(), rect, dragged);
        focus_ring(ui, &response);

        if response.drag_started() {
            let pointer = ui
                .input(|i| i.pointer.press_origin())
                .unwrap_or(rect.center());
            self.drag = Some(Drag {
                id,
                grab: pointer - rect.min,
                size: rect.size(),
            });
        }
        if response.clicked() {
            self.edit(id);
        }
        let mut delete = response.has_focus()
            && ui.input(|i| i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace));
        if self.drag.is_none() && (response.contains_pointer() || response.has_focus()) {
            let corner = Rect::from_min_size(rect.right_top() - vec2(32.0, 0.0), vec2(32.0, 32.0));
            // Covers any text that runs under the cross.
            let cover = Rect::from_center_size(corner.center(), Vec2::splat(20.0));
            ui.painter().rect_filled(cover, RADIUS, SURFACE);
            let button = icon_button(ui, corner, Id::unique(("delete", id)), "Delete card", cross);
            delete |= button.on_hover_text("Delete card").clicked();
        }
        if delete {
            self.delete(cx, id, text);
        }
        rect
    }

    fn edit_card(&mut self, ui: &mut Ui, cx: &mut Cx, id: i64) -> Rect {
        let (Some((column, index)), Some(editing)) = (self.find(id), self.editing.as_mut()) else {
            return Rect::NOTHING;
        };
        let card = &mut self.columns[column][index];
        let frame = egui::Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0, TEXT))
            .corner_radius(RADIUS)
            .inner_margin(PAD);
        let shown = frame.show(ui, |ui| {
            let text = TextEdit::multiline(&mut card.text)
                .id(Id::unique(("edit", id)))
                .font(regular(14.0))
                .text_color(TEXT)
                .hint_text(muted("Type, then press Return"))
                .desired_rows(1)
                .desired_width(ui.available_width())
                // Return saves, Shift-Return adds a line.
                .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
                .margin(egui::Margin::ZERO)
                .frame(egui::Frame::NONE)
                .show(ui)
                .response
                .response;
            name_input(&text, "Card text", &card.text);
            let y = ui.cursor().top();
            ui.painter().hline(ui.max_rect().x_range(), y, line());
            ui.add_space(8.0);
            let tags = TextEdit::singleline(&mut editing.tags)
                .id(Id::unique(("edit tags", id)))
                .font(regular(14.0))
                .text_color(TEXT)
                .hint_text(muted("Tags, like: bug ui"))
                .char_limit(200)
                .desired_width(ui.available_width())
                .margin(egui::Margin::ZERO)
                .frame(egui::Frame::NONE)
                .show(ui)
                .response
                .response;
            name_input(&tags, "Card tags", &editing.tags);
            (text, tags)
        });
        let (text, tags) = shown.inner;
        let rect = shown.response.rect;
        if text.changed() {
            let result = cx.store.set_card_text(id, &card.text);
            cx.check(result);
        }
        if tags.changed() {
            let result = cx.store.set_card_tags(id, &parse_tags(&editing.tags));
            cx.check(result);
        }
        let (closed, clicking) = ui.input(|i| {
            let saved = i.key_pressed(Key::Enter) && !i.modifiers.shift;
            let inside = i.pointer.interact_pos().is_some_and(|at| rect.contains(at));
            let clicking = i.pointer.any_down() || i.pointer.any_released();
            (saved || i.key_pressed(Key::Escape), inside && clicking)
        });
        // Focus can be nowhere for a moment while a click moves it between the two fields.
        let left = !text.has_focus() && !tags.has_focus() && !clicking;
        if std::mem::take(&mut editing.focus) {
            text.request_focus();
            shown.response.scroll_to_me(None);
        } else if closed || left {
            text.surrender_focus();
            tags.surrender_focus();
            self.finish_editing(cx);
        }
        rect
    }

    fn edit(&mut self, id: i64) {
        if let Some((column, index)) = self.find(id) {
            let card = &self.columns[column][index];
            self.editing = Some(Editing {
                id,
                before: card.text.clone(),
                tags: card.tags.join(" "),
                focus: true,
            });
        }
    }

    /// An empty card is removed, and offers an undo if it used to say something.
    fn finish_editing(&mut self, cx: &mut Cx) {
        let Some(editing) = self.editing.take() else {
            return;
        };
        let Some((column, index)) = self.find(editing.id) else {
            return;
        };
        self.columns[column][index].tags = parse_tags(&editing.tags);
        if self.columns[column][index].text.trim().is_empty() {
            self.delete(cx, editing.id, editing.before);
        }
    }

    fn add(&mut self, cx: &mut Cx, column: usize) {
        self.finish_editing(cx);
        let result = cx.store.add_card(column);
        if let Some(mut card) = cx.check(result) {
            let id = card.id;
            // Otherwise the filter would hide the new card as soon as it was written.
            card.tags = self.filter.iter().cloned().collect();
            let result = cx.store.set_card_tags(id, &card.tags);
            cx.check(result);
            self.columns[column].push(card);
            self.edit(id);
        }
    }

    fn delete(&mut self, cx: &mut Cx, id: i64, text: String) {
        let Some((column, index)) = self.find(id) else {
            return;
        };
        let result = cx.store.delete_card(id);
        if cx.check(result).is_none() {
            return;
        }
        let mut card = self.columns[column].remove(index);
        card.text = text;
        if !card.text.trim().is_empty() {
            *cx.notice = Some(Notice::new(
                "Card deleted",
                Some(("Undo", Action::RestoreCard(card, index))),
            ));
        }
    }

    fn dragging(&mut self, ui: &Ui, cx: &mut Cx, drawn: &[Drawn; COLUMNS]) {
        let Some(drag) = &self.drag else {
            return;
        };
        let (pointer, released, cancelled) = ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.any_released() || !i.pointer.any_down(),
                i.key_pressed(Key::Escape),
            )
        });
        let id = drag.id;
        let target = pointer.and_then(|at| drop_target(drawn, id, at));
        if cancelled || released {
            self.drag = None;
            if let (Some((column, index, _)), false) = (target, cancelled) {
                self.drop_card(cx, id, column, index, &drawn[column]);
            }
            return;
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let layer = LayerId::new(Order::Tooltip, Id::unique("dragged card"));
        let painter = ui.ctx().layer_painter(layer);
        if let (Some(at), Some((column, index))) = (pointer, self.find(id)) {
            let rect = Rect::from_min_size(at - drag.grab, drag.size);
            painter.add(SHADOW.as_shape(rect, RADIUS));
            paint_card(&painter, rect, true);
            let card = &self.columns[column][index];
            Face::new(&painter, card, rect.width()).paint(&painter, rect, false);
        }
        // Above the dragged card, which would otherwise hide where it will land.
        if let Some((column, _, y)) = target {
            let list = drawn[column].list;
            let y = y.clamp(list.top(), list.bottom());
            painter.hline(list.x_range(), y, Stroke::new(2.0, ACCENT));
        }
    }

    /// Turns a place among the cards on show into one among all of the column's cards.
    fn drop_card(&mut self, cx: &mut Cx, id: i64, column: usize, index: usize, drawn: &Drawn) {
        if drawn.cards.iter().position(|(card, _)| *card == id) == Some(index) {
            return;
        }
        let shown = drawn.cards.iter().map(|(card, _)| *card);
        let shown: Vec<i64> = shown.filter(|card| *card != id).collect();
        let all = self.columns[column].iter().map(|c| c.id);
        let all: Vec<i64> = all.filter(|card| *card != id).collect();
        let place = |card: &i64| all.iter().position(|c| c == card);
        let index = match (shown.get(index), shown.last()) {
            (Some(next), _) => place(next),
            (None, Some(last)) => place(last).map(|i| i + 1),
            (None, None) => None,
        };
        self.place(cx, id, column, index.unwrap_or(all.len()));
    }

    fn place(&mut self, cx: &mut Cx, id: i64, column: usize, index: usize) {
        let Some((from, at)) = self.find(id) else {
            return;
        };
        if (from, at) == (column, index) {
            return;
        }
        let result = cx.store.place_card(&self.columns[from][at], column, index);
        if cx.check(result).is_some() {
            let mut card = self.columns[from].remove(at);
            card.column = column;
            self.columns[column].insert(index, card);
        }
    }
}

/// The column, the index among its other cards, and where to draw the marker.
fn drop_target(drawn: &[Drawn; COLUMNS], id: i64, at: Pos2) -> Option<(usize, usize, f32)> {
    let column = drawn
        .iter()
        .position(|d| d.column.x_range().contains(at.x))?;
    let others: Vec<Rect> = drawn[column]
        .cards
        .iter()
        .filter(|(other, _)| *other != id)
        .map(|(_, rect)| *rect)
        .collect();
    let index = others.iter().filter(|r| r.center().y < at.y).count();
    let y = match (index.checked_sub(1).map(|i| others[i]), others.get(index)) {
        (_, Some(next)) => next.top() - 4.0,
        (Some(last), None) => last.bottom() + 4.0,
        (None, None) => drawn[column].list.top(),
    };
    Some((column, index, y))
}

/// What is written on a card.
struct Face {
    text: Arc<Galley>,
    tags: Option<Arc<Galley>>,
}

impl Face {
    fn new(painter: &egui::Painter, card: &Card, width: f32) -> Self {
        let width = width - 2.0 * PAD;
        let tags: Vec<String> = card.tags.iter().map(|tag| format!("#{tag}")).collect();
        Self {
            text: painter.layout(card.text.clone(), regular(14.0), TEXT, width),
            tags: (!tags.is_empty())
                .then(|| painter.layout(tags.join(" "), regular(14.0), MUTED, width)),
        }
    }

    fn text_height(&self) -> f32 {
        self.text.size().y.max(20.0)
    }

    fn height(&self) -> f32 {
        let tags = self.tags.as_ref().map_or(0.0, |t| t.size().y + 8.0);
        self.text_height() + tags + 2.0 * PAD
    }

    fn paint(self, painter: &egui::Painter, card: Rect, faint: bool) {
        let at = card.min + Vec2::splat(PAD);
        let below = at + vec2(0.0, self.text_height() + 8.0);
        let color = |usual| if faint { BORDER } else { usual };
        painter.galley_with_override_text_color(at, self.text, color(TEXT));
        if let Some(tags) = self.tags {
            painter.galley_with_override_text_color(below, tags, color(MUTED));
        }
    }
}

/// Words split by spaces or commas, in lower case, without any leading #.
fn parse_tags(typed: &str) -> Vec<String> {
    let mut tags = Vec::new();
    for word in typed.split(|c: char| c.is_whitespace() || c == ',') {
        let tag = word.trim_start_matches('#').to_lowercase();
        if !tag.is_empty() && !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    tags
}

fn paint_card(painter: &egui::Painter, rect: Rect, lit: bool) {
    let border: Color32 = if lit { BORDER_STRONG } else { BORDER };
    let stroke = Stroke::new(1.0, border);
    painter.rect(rect, RADIUS, SURFACE, stroke, StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::parse_tags;

    #[test]
    fn tags_are_tidied() {
        assert_eq!(parse_tags(" #Bug, ui  bug,,# "), ["bug", "ui"]);
    }
}
