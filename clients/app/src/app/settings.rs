//! The settings, below the bar.

use eframe::egui::{self, DragValue, RichText, TextEdit, Ui};

use super::FreeFlow;
use super::model::Choosing;
use crate::brain::Info;
use crate::theme::{ACCENT, choice, hint, outlined, primary, row, title, tones};
use crate::voice;

const HEIGHT: f32 = 400.0;
const FIELD: f32 = 250.0;

impl FreeFlow {
    pub(super) fn settings(&mut self, ui: &mut Ui) {
        let Some(info) = self.info.clone() else { return };
        egui::ScrollArea::vertical()
            .max_height(HEIGHT)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                // Not under the scroll bar.
                ui.set_max_width(ui.available_width() - 12.0);
                self.model_settings(ui, &info);
                ui.add_space(8.0);
                self.task_settings(ui);
                ui.add_space(8.0);
                title(ui, "Voice");
                self.voice_setup(ui);
                self.voice_settings(ui);
                ui.add_space(8.0);
                self.speech_settings(ui, &info);
                ui.add_space(8.0);
                self.app_settings(ui, &info);
            });
        let changed = !self.draft.changes(&info.settings).is_empty() || self.draft_prefs != self.prefs;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(changed && self.work.is_none(), primary("Save"))
                .clicked()
            {
                self.save();
            }
            if ui.add_enabled(changed, outlined("Undo changes")).clicked() {
                self.draft = info.settings.clone();
                self.draft_prefs = self.prefs.clone();
                self.choosing = Choosing::of(&info);
                self.note = None;
            }
            if let Some((true, text)) = &self.note {
                ui.colored_label(tones(ui).good, text);
            }
        });
        if let Some((false, text)) = &self.note {
            ui.colored_label(tones(ui).bad, text);
        }
    }

    fn task_settings(&mut self, ui: &mut Ui) {
        title(ui, "Tasks");
        let always = &mut self.draft_prefs.always_live;
        ui.checkbox(always, "Always do the task, without a preview");
        hint(
            ui,
            "The bar then has no switch: FreeFlow uses your mouse and keyboard as soon as you start a task. Esc twice \
             stops it.",
        );
        let ask = &mut self.draft_prefs.ask_first;
        ui.checkbox(ask, "Ask before it sends, deletes, pays or closes something");
        let d = &mut self.draft;
        choice(
            ui,
            "Screenshot size",
            &mut d.max_edge,
            &[
                (0, "Automatic"),
                (768, "Small, fastest"),
                (1024, "Medium"),
                (1280, "Normal"),
                (1920, "Large, slowest"),
            ],
            |n| format!("{n} pixels"),
        );
        hint(
            ui,
            "Smaller pictures make a local model answer sooner. Larger ones help it with small text.",
        );
        choice(
            ui,
            "Click positions",
            &mut d.coordinate_space,
            &[
                ("auto".to_string(), "Automatic"),
                ("pixels".into(), "Pixels"),
                ("norm1000".into(), "Grid of 1000 (Qwen)"),
            ],
            |s| s.clone(),
        );
        row(ui, "Most steps per task", |ui| {
            let words = |n: f64, _| if n < 1.0 { "Automatic".into() } else { format!("{n}") };
            ui.add(DragValue::new(&mut d.max_turns).range(0..=100).custom_formatter(words))
        });
        row(ui, "Time limit", |ui| {
            let mut minutes = d.max_seconds / 60.0;
            let edit = DragValue::new(&mut minutes).range(1.0..=120.0).speed(0.2);
            let edit = ui.add(edit.max_decimals(0).suffix(" min"));
            if edit.changed() {
                d.max_seconds = minutes.round() * 60.0;
            }
            edit
        });
    }

    /// Whether the voice works, and how to make it work.
    pub(super) fn voice_setup(&mut self, ui: &mut Ui) {
        let Some(info) = &self.info else { return };
        let model = info.settings.stt.clone();
        if info.voice.is_empty() {
            ui.label("Ready. Press the microphone or the voice shortcut, and say the task.");
        } else if let Some(p) = self.voice_progress {
            ui.label(format!("Downloading {model}"));
            ui.add(egui::ProgressBar::new(p).show_percentage().fill(ACCENT));
        } else if info.voice.contains("speech-model install") {
            ui.label("To say a task, FreeFlow needs a model that writes down speech. It runs on this computer.");
            let size = if model == "parakeet:v3" { " (about 670 MB)" } else { "" };
            let button = primary(format!("Download {model}{size}"));
            if ui.add_enabled(self.work.is_none(), button).clicked() {
                self.download_voice(&model);
            }
        } else {
            ui.label(&info.voice);
        }
    }

    fn voice_settings(&mut self, ui: &mut Ui) {
        row(ui, "Speech model", |ui| {
            ui.add(TextEdit::singleline(&mut self.draft.stt).desired_width(FIELD))
        });
        row(ui, "Language you speak", |ui| {
            let edit = TextEdit::singleline(&mut self.draft.stt_language);
            ui.add(
                edit.desired_width(FIELD)
                    .hint_text("Found automatically, or pt, it, en"),
            )
        });
        hint(
            ui,
            "Write the languages you speak, such as pt, it, en: a short or unclear sentence is then \
             understood faster and better.",
        );
    }

    fn speaker_setup(&mut self, ui: &mut Ui, language: &str, name: &str) {
        if let Some(p) = self.speaker_progress {
            ui.add(egui::ProgressBar::new(p).show_percentage().fill(ACCENT));
            return;
        }
        hint(
            ui,
            &format!("Piper's voice for {name} is not here yet. Until then the system's voice reads."),
        );
        let button = primary("Download the voice (about 65 MB, the first one 85 MB)");
        if ui.add_enabled(self.work.is_none(), button).clicked() {
            self.download_speaker(language);
        }
    }

    /// The model's words, aloud.
    fn speech_settings(&mut self, ui: &mut Ui, info: &Info) {
        title(ui, "Speech");
        ui.checkbox(&mut self.draft.speak, "Read what the model says aloud");
        if !self.draft.speak {
            return;
        }
        let named = |code: &str| info.language(code).map_or_else(|| code.to_string(), |l| l.name.clone());
        let automatic = format!("Automatic: {}", named(&info.speaks));
        let mut options = vec![(String::new(), automatic.as_str())];
        options.extend(info.languages.iter().map(|l| (l.code.clone(), l.name.as_str())));
        choice(
            ui,
            "Language it speaks",
            &mut self.draft.speak_language,
            &options,
            |code| code.clone(),
        );
        let language = info.spoken(&self.draft).to_string();
        let piper = info.language(&language).map_or("", |l| l.piper.as_str());
        if !info.piper.is_empty() {
            let voices = [
                ("piper".to_string(), "Piper: natural, on this computer"),
                ("system".to_string(), "The system's voice"),
            ];
            let edit = &mut self.draft.speak_voice;
            choice(ui, "Voice", edit, &voices, |v| v.clone());
        }
        hint(
            ui,
            "The model writes to you in this language, and the voice reads it without sending it anywhere. \
             Opening the microphone, a shortcut or Esc stops it.",
        );
        let wanted = self.draft.speak_voice == "piper" && !info.piper.is_empty();
        if wanted && piper == "missing" {
            self.speaker_setup(ui, &language, &named(&language));
        } else if wanted && piper.is_empty() {
            hint(
                ui,
                "Piper has no voice for this language, so the system's voice reads it.",
            );
        }
        // Who reads it now, and whether that voice is right for the language.
        let system = !(wanted && piper == "ready");
        let problem = self.voice_problem(&language).filter(|_| system);
        if let Some(why) = problem {
            ui.colored_label(tones(ui).warm, why);
        }
        ui.horizontal(|ui| {
            if ui.add(outlined("Hear it")).clicked()
                && let Some(l) = info.language(&language)
            {
                self.hush();
                self.voice.say(&l.sample, &language, info.piper_for(&self.draft));
            }
            if problem.is_some() && cfg!(windows) && ui.add(outlined("Add a voice in Windows")).clicked() {
                voice::add_voices();
            }
        });
    }

    fn app_settings(&mut self, ui: &mut Ui, info: &Info) {
        title(ui, "App");
        let names = self.shortcuts.names();
        let drafts = [&mut self.draft_prefs.open, &mut self.draft_prefs.speak];
        for ((label, name), draft) in ["Shortcut for the bar", "Shortcut to speak"]
            .into_iter()
            .zip(names)
            .zip(drafts)
        {
            let now = name.unwrap_or_else(|| "None: use the tray icon".into());
            row(ui, label, |ui| {
                ui.add(TextEdit::singleline(draft).desired_width(FIELD).hint_text(now))
            });
        }
        hint(
            ui,
            "For example Ctrl+Alt+Space. Empty picks one that is free. Either one also stops a running task.",
        );
        let mut on = self.autostart;
        if ui.checkbox(&mut on, "Start with the computer, in the tray").changed() {
            self.set_autostart(on);
        }
        ui.horizontal(|ui| {
            if ui.add(outlined("Quit FreeFlow")).clicked() {
                let _ = self.send.send(crate::shell::Request::Quit);
            }
            let about = format!("Version {}. Settings file: {}", info.version, info.config);
            ui.add(egui::Label::new(RichText::new(about).small().weak()).wrap());
        });
    }
}
