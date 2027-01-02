//! Auto EQ: its row in Settings, and the window where the headphones and the
//! target sound are chosen and what comes out of them is seen.

use std::sync::Arc;

use am_audio::headphone::Correction;
use am_config::AudioConfig;
use am_headphones::list::{self, Entry};
use am_headphones::target::{targets, Target};
use am_headphones::Kind;
use rust_glass::accessibility::Role;
use rust_glass::input::Key;
use rust_glass::prelude::*;
use rust_glass::widgets::scroll::{scroll_offset, scroll_to, set_scroll_offset};

use super::equalizer::{along, decibels, hertz};
use super::settings::{button, group};
use super::{form, GlassApp};
use crate::auto_eq::{target_name, tuned, AutoMsg, Slot, Source, Window, Work, IMPORTS};
use crate::eq_presets::{check, Kind as List, Refusal};
use crate::lang::{fill, tr};
use crate::song_sound::SoundMsg;
use crate::theme::{colors, spacing};
use crate::{widgets, App, Message};

const WIDTH: f32 = 620.0;
const CONTROL: f32 = 36.0;
/// The buttons beside a field.
const SIDE: f32 = 96.0;
const GAP: f32 = 8.0;
/// A result of the search, and how many are seen at once.
const RESULT: f32 = 50.0;
const RESULTS: f32 = 5.5;
const GRAPH: f32 = 220.0;
/// With less than this the last line becomes two.
const ONE_LINE: f32 = 460.0;

/// What the window remembers by itself, kept by the context.
#[derive(Clone, Default)]
struct View {
    /// The window it belongs to.
    number: u64,
    query: String,
    found: Arc<Vec<&'static Entry>>,
    /// The result the keyboard is on.
    at: usize,
    /// The search has the keyboard.
    searching: bool,
    /// The search did not get the keyboard yet.
    fresh: bool,
    /// Something was just chosen, and its name is in the field.
    chosen: bool,
    /// The name for the preset.
    name: String,
    created: bool,
    /// The name is of another preset: asking whether to replace it.
    replacing: bool,
    /// How tall the window is without the part that scrolls.
    rest: f32,
}

fn view_id() -> Id {
    Id::new("auto-eq-view")
}

fn results_id() -> Id {
    Id::new("auto-eq-results")
}

impl GlassApp {
    fn auto(&self, message: AutoMsg) {
        self.send(Message::Sound(SoundMsg::Auto(message)));
    }

    pub(super) fn auto_eq_row(&mut self, ui: &mut Ui, audio: &AudioConfig) {
        group(ui, tr("Auto EQ"), |ui| {
            let clicked = match tuned(audio) {
                Some(made) => {
                    let text = fill("Tuned to {0}", &[&target_name(made)]);
                    button(ui, &made.headphones, &text, tr("Change"))
                }
                None => {
                    let text = tr("Pick your model and the app makes the EQ.");
                    button(ui, tr("Tune for your headphones"), text, tr("Set up"))
                }
            };
            if clicked {
                self.auto(AutoMsg::Open);
            }
        });
    }

    /// Returns true while the window is open, so global shortcuts stay inactive.
    pub(super) fn draw_auto_eq(&mut self, ctx: &mut Context, app: &App) -> bool {
        let Some(window) = &app.sound.auto_eq.window else {
            return false;
        };
        let audio = app.config().audio;
        let mut view: View = ctx.get(view_id());
        if view.number != window.number {
            ctx.set_popup(results_id(), false);
            view = View {
                number: window.number,
                // On a screen the keyboard would cover everything.
                fresh: !ctx.input.touch && !ctx.remote,
                rest: 160.0,
                ..View::default()
            };
        }
        if window.created && !view.created {
            view.name = window.preset_name();
        }
        view.created = window.created;
        if view.replacing {
            let title = fill("Replace “{0}”?", &[&view.name.trim()]);
            let text = tr("There is already a preset with this name.");
            let id = Id::new("replace-auto-eq-preset");
            if let Some(replace) = form::confirm(ctx, id, &title, text, tr("Replace")) {
                view.replacing = false;
                if replace {
                    self.auto(AutoMsg::Save {
                        name: view.name.clone(),
                        replace,
                    });
                }
            }
            ctx.set(view_id(), view);
            return true;
        }

        let mut open = true;
        let width = WIDTH.min(ctx.screen.width() - 24.0);
        let body = (ctx.screen.height() - 24.0 - view.rest).max(90.0);
        modal(ctx, Id::new("auto-eq"), &mut open, width, |ui| {
            let control = std::mem::replace(&mut ui.ctx.theme.control_height, CONTROL);
            let top = ui.next_pos().y;
            let mut closed = false;
            let line = ui.allocate(vec2(ui.available_width(), CONTROL));
            ui.in_rect("title", line.translate(vec2(0.0, 7.0)), |ui| {
                ui.subheading(tr("Auto EQ"));
            });
            let corner = rect(line.max.x - CONTROL, line.min.y, CONTROL, CONTROL);
            ui.in_rect("close", corner, |ui| {
                let ink = ui.surface.text_color();
                let accent = std::mem::replace(&mut ui.ctx.theme.accent, ink);
                let close = ui.add(Button::icon_only(Icon::Close).plain());
                ui.ctx.theme.accent = accent;
                ui.ctx.access_label(close.id, tr("Close"));
                closed = close.clicked();
            });
            let before = ui.next_pos().y;
            let scrolls = ScrollArea::new().id("auto-eq-body").max_height(body);
            scrolls.show(ui, |ui| {
                ui.spacing = spacing::SM;
                self.headphones(ui, window, &mut view);
                self.target(ui, window);
                self.outcome(ui, window);
            });
            let scrolled = ui.next_pos().y - before;
            self.hidden_by(ui, &audio);
            if window.created {
                self.save_line(ui, &audio, &mut view);
            } else {
                let width = ui.available_width();
                let ready = matches!(window.work, Work::Done(_));
                let create = ui.in_rect_sized("create", ui_rest(ui), |ui| {
                    ui.add_enabled(ready, |ui| {
                        let button = Button::new(tr("Create EQ")).prominent().width(width);
                        ui.add(button).clicked()
                    })
                });
                ui.allocate(vec2(width, create.1.y));
                if create.0 {
                    self.auto(AutoMsg::Create);
                }
            }
            // The edges of the window are there too.
            let rest = ui.used().max.y - top - scrolled + 40.0;
            if (rest - view.rest).abs() > 0.5 {
                view.rest = rest;
                ui.ctx.request_relayout();
            }
            ui.ctx.theme.control_height = control;
            if closed {
                self.auto(AutoMsg::Close);
            }
        });
        if !open {
            self.auto(AutoMsg::Close);
        }
        ctx.set(view_id(), view);
        true
    }

    /// The search, its results, and how the headphones of a file are worn.
    fn headphones(&mut self, ui: &mut Ui, window: &Window, view: &mut View) {
        let popup_id = results_id();
        let chosen = window.headphones.as_ref();
        // Away from it, the field says what was chosen.
        if let Some(chosen) = chosen {
            if !view.searching && !ui.ctx.popup_open(popup_id) {
                view.query = chosen.name();
            }
        }
        self.results_keys(ui.ctx, view);
        label(ui, tr("Headphones"));
        let (field, import) = beside(ui, "headphones", IMPORTS, |ui, width| {
            let ink = ui.surface.text_color();
            let field = TextEdit::new(&mut view.query)
                .search()
                .hint(tr("Search your model"))
                .flat(Corner::Capsule, ink.alpha(0.08))
                .width(width);
            ui.add(field)
        });
        ui.ctx.access_label(field.id, tr("Search your model"));
        view.fresh &= !field.focused;
        if view.fresh {
            TextEdit::select_all(ui.ctx, field.id);
        }
        // Typing again is a new search, not letters inside this name.
        if std::mem::take(&mut view.chosen) && field.focused {
            TextEdit::select_all(ui.ctx, field.id);
        }
        view.searching = field.focused;
        self.text_editing |= field.focused;
        if field.changed() {
            self.search(ui.ctx, view);
        }
        if self.import(ui, import, tr("Import a measurement"), window.picking) {
            self.auto(AutoMsg::Import(Slot::Headphones));
        }
        // Never over the field: on a small window there are fewer at once.
        let screen = ui.ctx.screen;
        let below = screen.max.y - field.rect.max.y;
        let above = field.rect.min.y - screen.min.y;
        let (room, y) = if below >= above.min(RESULT * 3.5) {
            (below, field.rect.max.y + 6.0)
        } else {
            (above, field.rect.min.y - 7.0)
        };
        // Its edges, and the distance from the field and from the window.
        let tall = (room - 40.0).clamp(RESULT, RESULT * RESULTS);
        let anchor = rect(field.rect.min.x, y, field.rect.width(), 1.0);
        let mut pressed = None;
        popup(ui.ctx, popup_id, anchor, field.rect.width(), |ui| {
            pressed = results(ui, view, tall).or(pressed);
        });
        if let Some(entry) = pressed {
            self.choose(ui.ctx, view, entry);
        }

        let Some(chosen) = chosen else {
            return;
        };
        match &chosen.from {
            Source::Listed(entry) => {
                let kind = worn_name(entry.kind);
                let text = fill("Measured by {0}", &[&entry.reviewer]);
                ui.caption(&format!("{text} · {kind}"));
            }
            Source::File(_) => {
                ui.caption(tr("How do you wear them?"));
                let width = ui.available_width();
                let line = ui.allocate(vec2(width, CONTROL));
                let half = (width - GAP) * 0.5;
                for (index, kind) in [Kind::InEar, Kind::OverEar].into_iter().enumerate() {
                    let x = line.min.x + (half + GAP) * index as f32;
                    let place = rect(x, line.min.y, half, CONTROL);
                    let on = window.worn == Some(kind);
                    let clicked = ui.in_rect(("worn", index), place, |ui| {
                        let button = Button::new(worn_name(kind)).selected(on).width(half);
                        ui.add(if on { button.icon(Icon::Check) } else { button })
                            .clicked()
                    });
                    if clicked && !on {
                        self.auto(AutoMsg::Worn(kind));
                    }
                }
            }
        }
    }

    /// The keys of the results, before the field and the window get them.
    fn results_keys(&mut self, ctx: &mut Context, view: &mut View) {
        if !view.searching || ctx.input.preedit.is_some() {
            return;
        }
        let id = results_id();
        if !ctx.popup_open(id) {
            // Down brings them back after Escape.
            if !view.query.trim().is_empty() && ctx.input.take_key(Key::Down) {
                self.search(ctx, view);
            }
            return;
        }
        let last = view.found.len().saturating_sub(1);
        if ctx.input.take_key(Key::Down) {
            view.at = (view.at + 1).min(last);
        }
        if ctx.input.take_key(Key::Up) {
            view.at = view.at.saturating_sub(1);
        }
        if ctx.input.take_key(Key::Escape) {
            ctx.set_popup(id, false);
        }
        if ctx.input.take_key(Key::Enter) {
            if let Some(entry) = view.found.get(view.at).copied() {
                self.choose(ctx, view, entry);
            }
        }
    }

    fn search(&self, ctx: &mut Context, view: &mut View) {
        view.at = 0;
        view.found = Arc::new(list::search(&view.query));
        ctx.set_popup(results_id(), !view.query.trim().is_empty());
    }

    fn choose(&self, ctx: &mut Context, view: &mut View, entry: &'static Entry) {
        ctx.set_popup(results_id(), false);
        view.query = entry.name.into();
        view.chosen = true;
        self.auto(AutoMsg::Choose(entry));
    }

    /// The button beside a field that opens a file instead.
    fn import(&self, ui: &mut Ui, place: Option<Rect>, name: &str, picking: bool) -> bool {
        let Some(place) = place else {
            return false;
        };
        let button = ui.in_rect(("import", name), place, |ui| {
            ui.add_enabled(!picking, |ui| {
                ui.add(Button::new(tr("Import")).width(place.width()))
            })
        });
        ui.ctx.access_label(button.id, name);
        button.clicked()
    }

    fn target(&mut self, ui: &mut Ui, window: &Window) {
        ui.space(spacing::XS);
        label(ui, tr("Target sound"));
        let (Some(kind), Some(target)) = (window.worn, &window.target) else {
            ui.caption(match window.headphones {
                None => tr("Choose your headphones first."),
                Some(_) => tr("Choose how you wear them first."),
            });
            return;
        };
        let offered: Vec<&'static Target> = targets(kind).collect();
        let mut names: Vec<String> = offered
            .iter()
            .map(|target| match target.recommended() {
                true => fill("{0} (recommended)", &[&tr(target.name)]),
                false => tr(target.name).into(),
            })
            .collect();
        let on = match &target.from {
            Source::Listed(target) => offered.iter().position(|known| known == target),
            Source::File(_) => {
                names.push(target.name());
                Some(offered.len())
            }
        };
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut selected = on.unwrap_or_default();
        let (changed, import) = beside(ui, "target", IMPORTS, |ui, width| {
            let first = ui.ctx.access_nodes().len();
            let now = names[selected];
            let menu = ComboBox::new(&mut selected, &names).width(width);
            let changed = menu.show(ui);
            if let Some(id) = ui.ctx.access_nodes().get(first).map(|node| node.id) {
                let name = format!("{}, {now}", tr("Target sound"));
                ui.ctx.access_label(id, name);
            }
            changed
        });
        if changed {
            if let Some(target) = offered.get(selected) {
                self.auto(AutoMsg::Aim(target));
            }
        }
        if self.import(ui, import, tr("Import a target"), window.picking) {
            self.auto(AutoMsg::Import(Slot::Target));
        }
    }

    /// The graph, or what it is waiting for.
    fn outcome(&mut self, ui: &mut Ui, window: &Window) {
        let text = match &window.work {
            Work::Waiting => return,
            Work::Done(correction) => {
                graph(ui, correction);
                return;
            }
            Work::Downloading => tr("Downloading the measurement…").to_string(),
            Work::Reading => tr("Reading the measurement…").to_string(),
            Work::Calculating => tr("Calculating the EQ…").to_string(),
            Work::Failed(failure) => failure.text(),
        };
        let failed = matches!(window.work, Work::Failed(_));
        // As tall as the graph, so that nothing jumps when it comes.
        let area = ui.allocate(vec2(ui.available_width(), GRAPH));
        let ink = ui.surface.text_color();
        let corner = Corner::Radius(14.0);
        ui.painter().fill(area, corner, ink.alpha(0.05));
        let center = area.center();
        let sign = rect(center.x - 12.0, center.y - 62.0, 24.0, 24.0);
        if failed {
            ui.painter().icon(sign.center(), 24.0, Icon::Warning, ink);
        } else {
            ui.in_rect("working", sign, |ui| ui.spinner());
        }
        let words = rect(
            area.min.x + 20.0,
            center.y - 26.0,
            area.width() - 40.0,
            60.0,
        );
        ui.in_rect("status", words, |ui| {
            let style = TextStyle::new(ui.ctx.theme.body_size);
            let style = style.align(TextAlign::Center).wrap(words.width());
            let text = ui.layout_text(&text, &style);
            let at = vec2(center.x - text.size.x * 0.5, words.min.y);
            ui.painter().text(at, &text, ink);
        });
        let id = ui.make_id("auto-eq-status");
        if let Some(node) = ui.access(id, Role::Label, words) {
            node.label(text);
        }
        if failed {
            let place = rect(center.x - 75.0, area.max.y - CONTROL - 22.0, 150.0, CONTROL);
            let again = ui.in_rect("again", place, |ui| {
                ui.add(Button::new(tr("Try Again")).width(150.0)).clicked()
            });
            if again {
                self.auto(AutoMsg::Retry);
            }
        }
    }

    /// What keeps this equalizer from being heard.
    fn hidden_by(&mut self, ui: &mut Ui, audio: &AudioConfig) {
        if audio.genre_equalizer {
            let text = tr("Equalizer by Genre is on: it replaces this EQ on some songs.");
            if warning(ui, "genre", text, Some(tr("Turn Off"))) {
                self.send(Message::Sound(SoundMsg::ToggleGenreEqualizer));
            }
        }
        if audio.output_mode.is_exclusive() {
            let text = tr("Bit-perfect is on: no equalizer is heard.");
            warning(ui, "bit-perfect", text, None);
        }
    }

    /// The last line once the filters are in use: a name to keep them.
    fn save_line(&mut self, ui: &mut Ui, audio: &AudioConfig, view: &mut View) {
        let width = ui.available_width();
        let text = ui.layout_text(
            tr("Your EQ is on"),
            &TextStyle::new(ui.ctx.theme.body_size).weight(Weight::Semibold),
        );
        let words = text.size.x + 26.0;
        let one = width >= ONE_LINE.max(words + SIDE + 200.0);
        let height = if one { CONTROL } else { CONTROL + 26.0 };
        let area = ui.allocate(vec2(width, height));
        let ink = ui.surface.text_color();
        let middle = area.min.y + if one { CONTROL * 0.5 } else { 10.0 };
        ui.painter()
            .icon(vec2(area.min.x + 9.0, middle), 18.0, Icon::Check, ink);
        let at = vec2(area.min.x + 26.0, middle - text.size.y * 0.5);
        ui.painter().text(at, &text, ink);
        let id = ui.make_id("auto-eq-on");
        if let Some(node) = ui.access(id, Role::Label, Rect::from_min_size(at, text.size)) {
            node.label(tr("Your EQ is on"));
        }

        let y = area.max.y - CONTROL;
        let left = area.min.x + if one { words + GAP * 2.0 } else { 0.0 };
        let right = area.max.x - SIDE;
        let place = rect(left, y, right - GAP - left, CONTROL);
        let field = ui.in_rect("name", place, |ui| {
            let field = TextEdit::new(&mut view.name)
                .hint(tr("Name"))
                .flat(Corner::Capsule, ink.alpha(0.08))
                .width(place.width());
            ui.add(field)
        });
        ui.ctx.access_label(field.id, tr("Name"));
        self.text_editing |= field.focused;
        let entered = field.focused && ui.ctx.input.take_key(Key::Enter);
        let checked = check(audio, List::Filters, &view.name, None);
        // A name that is taken is asked about afterwards.
        let ready = matches!(checked, Ok(()) | Err(Refusal::Taken));
        let pressed = ui.in_rect("save", rect(right, y, SIDE, CONTROL), |ui| {
            ui.add_enabled(ready, |ui| {
                ui.add(Button::new(tr("Save")).prominent().width(SIDE))
                    .clicked()
            })
        });
        if let Err(refusal @ (Refusal::Full | Refusal::BuiltIn)) = checked {
            ui.caption(&refusal.text());
        }
        if ready && (pressed || entered) {
            if checked.is_ok() {
                self.auto(AutoMsg::Save {
                    name: view.name.clone(),
                    replace: false,
                });
            } else {
                view.replacing = true;
            }
        }
    }
}

/// What is left of `ui` below what it has already.
fn ui_rest(ui: &Ui) -> Rect {
    Rect {
        min: ui.next_pos(),
        max: ui.max_rect.max,
    }
}

fn worn_name(kind: Kind) -> &'static str {
    match kind {
        Kind::InEar => tr("In-ear"),
        Kind::OverEar => tr("Over-ear"),
    }
}

/// The name above a field, as in the forms.
fn label(ui: &mut Ui, text: &str) {
    let line = ui.allocate(vec2(ui.available_width(), 16.0));
    let soft = ui.surface.secondary_color();
    widgets::text(ui, line.min, text, 12.5, Weight::Medium, soft);
}

/// A control as wide as there is room, and the place for a button after it.
fn beside<R>(
    ui: &mut Ui,
    key: &str,
    button: bool,
    f: impl FnOnce(&mut Ui, f32) -> R,
) -> (R, Option<Rect>) {
    let line = ui.allocate(vec2(ui.available_width(), CONTROL));
    let side = if button { SIDE + GAP } else { 0.0 };
    let width = line.width() - side;
    let place = rect(line.min.x, line.min.y, width, CONTROL);
    let out = ui.in_rect(key, place, |ui| f(ui, width));
    let rest = rect(line.max.x - SIDE, line.min.y, SIDE, CONTROL);
    (out, button.then_some(rest))
}

/// The results of the search. Returns the one that was clicked.
fn results(ui: &mut Ui, view: &View, most: f32) -> Option<&'static Entry> {
    /// Names the list, and remembers which result it was brought to.
    const LIST: &str = "auto-eq-results-list";
    let found = view.found.clone();
    if found.is_empty() {
        ui.padded(vec2(10.0, 8.0), |ui| {
            ui.secondary(tr("No headphones with this name."));
        });
        return None;
    }
    ui.spacing = 0.0;
    let tall = most.min(RESULT * found.len() as f32);
    let brought = ui.make_id("auto-eq-brought");
    let first = found.first().map(|entry| entry.path());
    let (to, list) = ui.ctx.get::<(usize, Option<String>)>(brought);
    if list != first {
        set_scroll_offset(ui, LIST, Vec2::ZERO);
    }
    if to != view.at {
        let top = RESULT * view.at as f32;
        let y = scroll_offset(ui, LIST).y;
        let near = y.clamp((top + RESULT - tall).max(0.0), top);
        if near != y {
            scroll_to(ui, LIST, vec2(0.0, near));
        }
    }
    ui.ctx.set(brought, (view.at, first));
    let mut pressed = None;
    let area = ScrollArea::new().id(LIST).height(tall);
    area.show_rows(ui, RESULT, found.len(), |ui, rows| {
        for index in rows {
            let entry = found[index];
            if result(ui, entry, index, index == view.at) {
                pressed = Some(entry);
            }
        }
    });
    pressed
}

fn result(ui: &mut Ui, entry: &Entry, index: usize, on: bool) -> bool {
    let area = ui.allocate(vec2(ui.available_width(), RESULT));
    let id = ui.make_id(("auto-eq-result", index));
    let response = ui.interact(id, area, Sense::Click);
    let by = fill("Measured by {0}", &[&entry.reviewer]);
    if let Some(node) = ui.access(id, Role::MenuItem, area) {
        node.label(format!("{}, {by}", entry.name));
        if on {
            node.selected(true);
        }
    }
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
    }
    let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
    let shade = if on {
        0.14
    } else if response.hovered {
        0.07
    } else {
        0.0
    };
    ui.painter().fill(area, 14.0, ink.alpha(shade));
    let room = area.width() - 24.0;
    let name = TextStyle::new(14.0).weight(Weight::Medium).truncate(room);
    let name = ui.layout_text(entry.name, &name);
    let by = ui.layout_text(&by, &TextStyle::new(12.0).truncate(room));
    ui.painter().text(area.min + vec2(12.0, 7.0), &name, ink);
    ui.painter().text(area.min + vec2(12.0, 27.0), &by, soft);
    response.clicked()
}

/// One short line, with a button if something can be done about it.
fn warning(ui: &mut Ui, key: &str, text: &str, action: Option<&str>) -> bool {
    let width = ui.available_width();
    let side = action.map(|action| {
        let style = TextStyle::new(ui.ctx.theme.body_size).weight(Weight::Semibold);
        ui.layout_text(action, &style).size.x + 32.0
    });
    let room = width - 28.0 - side.map_or(0.0, |side| side + 12.0);
    let words = ui.layout_text(text, &TextStyle::new(12.5).wrap(room));
    let least = if action.is_some() { CONTROL } else { 20.0 };
    let area = ui.allocate(vec2(width, words.size.y.max(least)));
    let ink = ui.surface.text_color();
    let middle = area.center().y;
    ui.painter()
        .icon(vec2(area.min.x + 9.0, middle), 17.0, Icon::Warning, ink);
    let at = vec2(area.min.x + 28.0, middle - words.size.y * 0.5);
    ui.painter().text(at, &words, ink);
    let id = ui.make_id(("auto-eq-warning", key));
    if let Some(node) = ui.access(id, Role::Label, Rect::from_min_size(at, words.size)) {
        node.label(text);
    }
    let (Some(action), Some(side)) = (action, side) else {
        return false;
    };
    let place = rect(area.max.x - side, middle - CONTROL * 0.5, side, CONTROL);
    ui.in_rect(("warning", key), place, |ui| {
        ui.add(Button::new(action).width(side)).clicked()
    })
}

/// How a line is drawn. Not only its colour tells it from the others.
#[derive(Clone, Copy)]
struct Look {
    color: Color,
    width: f32,
    dashed: bool,
}

/// Draws through `points`. Where there is none the line breaks off.
fn line(ui: &mut Ui, points: impl Iterator<Item = Option<Vec2>>, look: Look) {
    const DASH: f32 = 7.0;
    const SPACE: f32 = 5.0;
    let mut painter = ui.painter();
    let mut before: Option<Vec2> = None;
    // How far along the dashes it is.
    let mut gone = 0.0;
    for point in points {
        if let (Some(from), Some(to)) = (before, point) {
            if look.dashed {
                let long = (to - from).length();
                let mut at = 0.0;
                while at < long {
                    let phase = gone % (DASH + SPACE);
                    let left = if phase < DASH {
                        DASH - phase
                    } else {
                        DASH + SPACE - phase
                    };
                    // Never nothing, or it would go on for ever.
                    let step = left.min(long - at).max(0.01);
                    if phase < DASH {
                        let along = |far: f32| from + (to - from) * (far / long).min(1.0);
                        painter.line(along(at), along(at + step), look.width, look.color);
                    }
                    at += step;
                    gone += step;
                }
            } else {
                painter.line(from, to, look.width, look.color);
            }
        } else {
            gone = 0.0;
        }
        before = point;
    }
}

/// The gain at the top of the graph, so that all of the lines fit.
fn top_of(correction: &Correction) -> f32 {
    let lines = [
        &correction.measured,
        &correction.target,
        &correction.predicted,
    ];
    let levels = lines.into_iter().flatten().flatten();
    let most = levels.fold(0.0_f32, |most, level| most.max(level.abs()));
    ((most / 6.0).ceil() * 6.0).clamp(12.0, 30.0)
}

/// The headphones now, the target, and the headphones with the filters.
fn graph(ui: &mut Ui, correction: &Correction) {
    const LEGEND: f32 = 24.0;
    let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
    let accent = crate::song_tone::accent(colors::SYSTEM_BLUE);
    // Not see-through: the pieces of the line overlap.
    let now = Color::hex(0x8E8E93);
    let look = |color, width, dashed| Look {
        color,
        width,
        dashed,
    };
    let lines = [
        (tr("Now|sound"), &correction.measured, look(now, 1.5, false)),
        (tr("Target|sound"), &correction.target, look(ink, 1.5, true)),
        (
            tr("With Auto EQ"),
            &correction.predicted,
            look(accent, 3.0, false),
        ),
    ];

    // The legend: how each line is drawn, and its name.
    let style = TextStyle::new(12.5).weight(Weight::Medium);
    let width = ui.available_width();
    let names = lines
        .each_ref()
        .map(|line| ui.layout_text(line.0, &style.truncate(width - 40.0)));
    let (mut x, mut y) = (0.0, 0.0);
    let places = names.each_ref().map(|name| {
        let wide = name.size.x + 50.0;
        if x > 0.0 && x + wide - 16.0 > width {
            (x, y) = (0.0, y + LEGEND);
        }
        let place = vec2(x, y);
        x += wide;
        place
    });

    let area = ui.allocate(vec2(width, GRAPH));
    let id = ui.make_id("auto-eq-graph");
    if let Some(node) = ui.access(id, Role::Image, area) {
        let level = |error: f32| format!("{error:.1}");
        node.label(fill(
            "Graph: now {0} dB away from the target, {1} dB with Auto EQ",
            &[
                &level(correction.error_now()),
                &level(correction.error_predicted()),
            ],
        ));
    }
    ui.painter()
        .fill(area, Corner::Radius(14.0), ink.alpha(0.05));
    let inside = rect(
        area.min.x + 42.0,
        area.min.y + 14.0,
        area.width() - 58.0,
        area.height() - 42.0,
    );
    let top = top_of(correction);
    let middle = inside.center().y;
    let height = |gain: f32| middle - gain.clamp(-top, top) / top * inside.height() * 0.5;
    let step = if top > 18.0 { 12.0 } else { 6.0 };
    let steps = (top / step) as i32;
    for gain in (-steps..=steps).map(|index| index as f32 * step) {
        let line = rect(inside.min.x, height(gain), inside.width(), 1.0);
        let strong = if gain == 0.0 { 0.18 } else { 0.07 };
        ui.painter().fill(line, 0.0, ink.alpha(strong));
        let at = vec2(area.min.x + 10.0, height(gain) - 7.0);
        widgets::text(ui, at, &decibels(gain), 10.5, Weight::Regular, soft);
    }
    for frequency in [
        50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0,
    ] {
        let x = inside.min.x + along(frequency) * inside.width();
        let line = rect(x, inside.min.y, 1.0, inside.height());
        ui.painter().fill(line, 0.0, ink.alpha(0.07));
        let text = ui.layout_text(&hertz(frequency), &TextStyle::new(10.5));
        let at = vec2(x - text.size.x * 0.5, inside.max.y + 6.0);
        ui.painter().text(at, &text, soft);
    }
    for (_, levels, look) in &lines {
        let points = correction.frequencies.iter().zip(levels.iter());
        let points = points.map(|(hertz, level)| {
            let x = inside.min.x + along(*hertz) * inside.width();
            level.map(|level| vec2(x, height(level)))
        });
        line(ui, points, *look);
    }

    let area = ui.allocate(vec2(width, y + LEGEND - 4.0));
    for ((place, name), (_, _, look)) in places.iter().zip(&names).zip(&lines) {
        let at = area.min + *place;
        let middle = at.y + 10.0;
        let sample = [vec2(at.x, middle), vec2(at.x + 26.0, middle)];
        line(ui, sample.into_iter().map(Some), *look);
        let at = vec2(at.x + 34.0, middle - name.size.y * 0.5);
        ui.painter().text(at, name, ink);
    }
}

#[cfg(test)]
mod tests;
