//! The bar: one line for the task, one for the mode, and what happens below.

use eframe::egui::{
    self, Align, Frame, Key, KeyboardShortcut, Label, Layout, Margin, Modifiers, Rect, RichText, Sense, TextEdit, Ui,
    UiBuilder, ViewportCommand, vec2,
};

use super::{FreeFlow, Panel, Run, WIDTH};
use crate::activity::{Entry, Kind};
use crate::theme::{self, Glyph, hint, icon_button, outlined, tones};

/// The most a panel below the bar takes; it scrolls beyond that.
const PANEL_HEIGHT: f32 = 340.0;

impl FreeFlow {
    /// Draw everything; returns the height it needs.
    pub(super) fn draw(&mut self, ui: &mut Ui) -> f32 {
        self.hovered = None;
        self.escape(ui);
        // Room to measure in, however tall the window is now.
        let room = Rect::from_min_size(ui.max_rect().min, vec2(WIDTH, 4000.0));
        let drawn = ui.scope_builder(UiBuilder::new().max_rect(room), |ui| {
            theme::window(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if self.run.as_ref().is_some_and(|r| r.live) {
                    self.live_line(ui);
                    return;
                }
                self.first_line(ui);
                self.below(ui);
                self.last_line(ui);
            });
        });
        drawn.response.rect.height()
    }

    fn escape(&mut self, ui: &Ui) {
        let busy = self.run.is_some() && self.listening.is_none();
        if busy || !ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            return;
        }
        self.hush();
        if self.listening.is_some() {
            self.stop();
        } else if self.panel != Panel::Activity {
            self.panel = Panel::Activity;
            self.focus_text = true;
        } else {
            self.put_away();
        }
    }

    /// All there is while a live task runs. It takes no clicks.
    fn live_line(&self, ui: &mut Ui) {
        let Some(run) = &self.run else { return };
        ui.horizontal(|ui| {
            ui.set_height(34.0);
            theme::spinner(ui, tones(ui).warm);
            ui.label(RichText::new(run.status).strong());
            ui.label(RichText::new(waited(run)).small().weak());
            if self.listening.is_some() {
                theme::wave(ui, &self.levels);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("Esc twice to stop").small().weak());
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let now = if self.listening.is_some() {
                        tail(&self.heard)
                    } else {
                        step(run)
                    };
                    ui.add(Label::new(RichText::new(now).small().weak()).truncate());
                });
            });
        });
    }

    /// The icon (drag it to move the bar), the task, the microphone and Start.
    fn first_line(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let (rect, logo) = ui.allocate_exact_size(vec2(32.0, 36.0), Sense::drag());
            theme::logo(ui, rect);
            if logo.drag_started() {
                self.ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            let buttons = 2.0 * 36.0 + 2.0 * ui.spacing().item_spacing.x;
            let wide = ui.available_width() - buttons;
            if let Some(doing) = self.listening {
                self.sound(ui, wide, doing);
            } else {
                self.text(ui, wide);
            }
            self.buttons(ui);
        });
    }

    fn text(&mut self, ui: &mut Ui, width: f32) {
        if let Some(run) = &self.run {
            ui.allocate_ui_with_layout(vec2(width, 36.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(width);
                theme::spinner(ui, theme::ACCENT);
                ui.label(RichText::new(run.status).size(17.0));
                ui.label(RichText::new(waited(run)).small().weak());
                ui.add(Label::new(RichText::new(step(run)).small().weak()).truncate());
            });
            return;
        }
        let id = egui::Id::unique("task");
        let browsing = self.task.is_empty() || self.recalled.is_some();
        if browsing && ui.memory(|m| m.has_focus(id)) {
            for (key, back) in [(Key::ArrowUp, true), (Key::ArrowDown, false)] {
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, key)) {
                    self.recall(back);
                }
            }
        }
        if std::mem::take(&mut self.to_end) {
            let end = egui::text::CCursor::new(self.task.chars().count());
            let mut state = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ui.ctx(), id);
        }
        let edit = TextEdit::multiline(&mut self.task)
            .id(id)
            .font(egui::FontId::proportional(17.0))
            .hint_text("What should FreeFlow do?")
            .desired_rows(1)
            .desired_width(width)
            .frame(Frame::new().inner_margin(Margin::symmetric(4, 7)))
            // Enter starts the task; Shift+Enter is a new line.
            .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter));
        let edit = ui.add(edit);
        if edit.changed() {
            self.recalled = None;
        }
        if std::mem::take(&mut self.focus_text) {
            edit.request_focus();
        }
        if edit.has_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            self.start();
        }
    }

    /// The last second of sound, so one sees that the microphone hears.
    fn sound(&self, ui: &mut Ui, width: f32, doing: &str) {
        ui.allocate_ui_with_layout(vec2(width, 36.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(width);
            if self.levels.is_empty() {
                theme::spinner(ui, theme::ACCENT);
            } else {
                theme::wave(ui, &self.levels);
            }
            if self.heard.is_empty() {
                ui.label(RichText::new(doing).size(17.0).weak());
            } else {
                ui.add(Label::new(RichText::new(tail(&self.heard)).size(17.0)).truncate());
            }
        });
    }

    fn buttons(&mut self, ui: &mut Ui) {
        if self.listening.is_some() {
            if self.button(ui, Glyph::Close, "Cancel (Esc)", true, false) {
                self.stop();
            }
            if self.button(ui, Glyph::Check, "Done speaking", true, true) {
                self.stop_listening();
            }
        } else if let Some(run) = &self.run {
            let can = !run.job.stopping();
            ui.add_space(36.0 + ui.spacing().item_spacing.x);
            if self.button(ui, Glyph::Stop, "Stop the task", can, true) {
                self.stop();
            }
        } else {
            let [_, key] = self.shortcuts.names();
            let say = key.map_or_else(|| "Say the task".into(), |key| format!("Say the task ({key})"));
            if self.button(ui, Glyph::Microphone, &say, self.info.is_some(), false) {
                self.want_listen = true;
            }
            if self.button(ui, Glyph::Send, "Start (Enter)", self.written(), true) {
                self.start();
            }
        }
    }

    /// An icon button that says what it does in the last line.
    fn button(&mut self, ui: &mut Ui, glyph: Glyph, name: &str, enabled: bool, filled: bool) -> bool {
        let r = icon_button(ui, glyph, name, enabled, filled);
        if r.hovered() || r.has_focus() {
            self.hovered = Some(name.into());
        }
        r.clicked()
    }

    // ----------------------------------------------------------- below it

    fn below(&mut self, ui: &mut Ui) {
        match self.panel {
            Panel::Activity if self.entries.is_empty() => {}
            Panel::Activity => {
                theme::divider(ui);
                egui::ScrollArea::vertical()
                    .max_height(PANEL_HEIGHT)
                    .auto_shrink([false, true])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for entry in &self.entries {
                            show_entry(ui, entry);
                        }
                    });
                let idle = self.run.is_none() && self.listening.is_none();
                if let Some(again) = self.again.filter(|_| idle)
                    && ui.add(outlined(again.label())).clicked()
                {
                    self.go_again(again);
                }
            }
            Panel::Settings => {
                theme::divider(ui);
                self.settings(ui);
            }
            Panel::Voice => {
                theme::divider(ui);
                self.voice_setup(ui);
                if let Some((false, why)) = &self.note {
                    ui.colored_label(tones(ui).bad, why);
                }
            }
        }
        self.problem(ui);
    }

    /// Why no task can run now.
    fn problem(&mut self, ui: &mut Ui) {
        let why = match &self.info {
            _ if self.checking.is_some() => return,
            None => self.note.as_ref().map_or("FreeFlow did not answer.", |n| n.1.as_str()),
            Some(i) if i.client.is_empty() => {
                "The program that controls this desktop is missing. Run the installer again."
            }
            Some(i) if !i.problem.is_empty() => &i.problem,
            Some(_) => return,
        }
        .to_string();
        theme::divider(ui);
        ui.horizontal_top(|ui| {
            let again = ui.available_width() - 130.0;
            ui.allocate_ui(vec2(again, 0.0), |ui| {
                // A label in a row goes on past the edge unless told to wrap.
                ui.add(Label::new(RichText::new(why).color(tones(ui).bad)).wrap());
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if ui.add(outlined("Check again")).clicked() {
                    self.note = None;
                    self.refresh();
                }
            });
        });
    }

    // --------------------------------------------------------- last line

    /// The mode, the model (or what the button under the pointer does), and
    /// the way to the settings.
    fn last_line(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if !self.prefs.always_live {
                ui.add_enabled_ui(self.run.is_none(), |ui| {
                    theme::switch(ui, &mut self.live, "Preview", "Do it");
                });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.button(ui, Glyph::Close, "Put away (Esc)", true, false) {
                    self.put_away();
                }
                if self.button(ui, Glyph::Settings, "Settings", self.info.is_some(), false) {
                    self.panel = match self.panel {
                        Panel::Settings => Panel::Activity,
                        _ => Panel::Settings,
                    };
                    self.note = None;
                }
                if !self.entries.is_empty()
                    && self.run.is_none()
                    && self.button(ui, Glyph::Clear, "Clear the list", true, false)
                {
                    self.entries.clear();
                    self.again = None;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| self.about_now(ui));
            });
        });
    }

    fn about_now(&self, ui: &mut Ui) {
        let t = tones(ui);
        if let Some(what) = &self.hovered {
            return hint(ui, what);
        }
        match &self.info {
            _ if self.want_start => hint(ui, "Checking the model, then it starts"),
            None => hint(ui, "Looking for a model"),
            Some(i) if i.selected.is_empty() => {}
            Some(i) => {
                let (color, place) = if i.private {
                    (t.good, "on this computer")
                } else {
                    (t.warm, "uses a cloud service")
                };
                theme::dot(ui, color);
                let name = i.selected.split_once(':').map_or(i.selected.as_str(), |(_, m)| m);
                let text = RichText::new(format!("{name}, {place}")).small().weak();
                ui.add(Label::new(text).truncate());
            }
        }
    }
}

/// How long it has been doing this, once that is worth telling.
fn waited(run: &Run) -> String {
    match run.since.elapsed().as_secs() {
        0..5 => String::new(),
        s => format!("{}:{:02}", s / 60, s % 60),
    }
}

/// The last step; while the first answer takes long, what makes it faster.
fn step(run: &Run) -> &str {
    if run.step.is_empty() && run.since.elapsed().as_secs() >= 20 {
        "The model is slow to answer. Smaller screenshots (Settings) are faster"
    } else {
        &run.step
    }
}

/// The last words, as many as fit the line.
fn tail(text: &str) -> &str {
    let from = text.char_indices().rev().nth(55).map_or(0, |(i, _)| i);
    let cut = &text[from..];
    match cut.split_once(' ') {
        Some((_, rest)) if from > 0 => rest,
        _ => cut,
    }
}

fn show_entry(ui: &mut Ui, entry: &Entry) {
    let t = tones(ui);
    let text = RichText::new(&entry.text);
    let weak = ui.visuals().weak_text_color();
    let (color, text) = match entry.kind {
        Kind::Task => {
            ui.add_space(2.0);
            ui.label(text.strong());
            return;
        }
        Kind::Said => {
            ui.label(text);
            return;
        }
        Kind::Did => (t.good, text.monospace()),
        Kind::Would => (t.accent, text.monospace()),
        Kind::Failed => (t.bad, text.monospace()),
        Kind::Done => (t.good, text),
        Kind::Error => (t.bad, text.color(t.bad)),
        Kind::Note => (weak, text.color(weak).small()),
    };
    // Color alone is not enough: a step that failed or was only planned says so.
    let word = match entry.kind {
        Kind::Failed => "failed",
        Kind::Would => "would",
        _ => "",
    };
    ui.horizontal_top(|ui| {
        theme::dot(ui, color);
        if !word.is_empty() {
            ui.label(RichText::new(word).small().color(color));
        }
        ui.add(Label::new(text).wrap());
    });
}
