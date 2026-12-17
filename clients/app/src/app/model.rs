//! Which model works: one on this computer, the user's ChatGPT plan, a cloud
//! service with a key, or a service the user adds.

use eframe::egui::{self, ComboBox, RichText, TextEdit, Ui};

use super::{FreeFlow, Work, args};
use crate::brain::{Info, Preset, Service};
use crate::theme::{hint, outlined, primary, row, title, tones};

const AUTOMATIC: &str = "Automatic: the best on this computer";
const CHATGPT: &str = "chatgpt";
const CHATGPT_LABEL: &str = "ChatGPT plan";
const FIELD: f32 = 310.0;
const APIS: [(&str, &str); 3] = [
    ("chat", "Chat completions (most services)"),
    ("responses", "Responses (OpenAI)"),
    ("anthropic", "Messages (Anthropic)"),
];

/// The form for a service of the user's own.
#[derive(Default)]
pub(super) struct Form {
    /// Empty for a new one.
    name: String,
    label: String,
    base_url: String,
    api: String,
    key: String,
}

impl Form {
    fn from(p: &Preset) -> Form {
        Form {
            name: p.name.clone(),
            label: p.label.clone(),
            base_url: p.base_url.clone(),
            api: p.api.clone(),
            key: String::new(),
        }
    }

    /// What `desktop add-service` reads. No key keeps the one there is.
    fn json(&self) -> String {
        let mut all = serde_json::json!({
            "name": self.name, "label": self.label, "base_url": self.base_url, "api": self.api,
        });
        if !self.key.trim().is_empty() {
            all["key"] = self.key.trim().into();
        }
        all.to_string()
    }
}

/// What the Model section shows that is not in the settings file.
#[derive(Default)]
pub(super) struct Choosing {
    /// The service picked in the list; None for the models on this computer.
    pub service: Option<String>,
    /// The models of `service`, once it answered.
    pub models: Option<Vec<String>>,
    pub key: String,
    pub form: Option<Form>,
    /// The sign-in page, while the user is on it.
    pub page: Option<String>,
    pub sure: bool,
}

impl Choosing {
    pub fn of(info: &Info) -> Choosing {
        Choosing {
            service: service_of(&info.settings.provider, info),
            ..Choosing::default()
        }
    }
}

/// The service in `service:model`, when it is not one on this computer.
fn service_of(provider: &str, info: &Info) -> Option<String> {
    let name = provider.split(':').next().unwrap_or_default();
    let name = if name == "codex" { CHATGPT } else { name };
    let known = name == CHATGPT || info.services.iter().any(|s| s.name == name);
    known.then(|| name.to_string())
}

impl FreeFlow {
    pub(super) fn model_settings(&mut self, ui: &mut Ui, info: &Info) {
        title(ui, "Model");
        if self.choosing.form.is_some() {
            return self.service_form(ui, info);
        }
        self.pick(ui, info);
        match self.choosing.service.clone() {
            None => {}
            Some(name) if name == CHATGPT => {
                if self.may_leave(ui, info, "OpenAI") {
                    self.chatgpt(ui, info);
                }
            }
            Some(name) => {
                if let Some(s) = info.services.iter().find(|s| s.name == name)
                    && (s.local || self.may_leave(ui, info, &s.label))
                {
                    self.service(ui, info, s);
                }
            }
        }
        row(ui, "Or type one, as service:model", |ui| {
            ui.add(TextEdit::singleline(&mut self.draft.provider).desired_width(FIELD))
        });
        ui.checkbox(&mut self.draft.local_only, "Never send anything off this computer");
    }

    fn pick(&mut self, ui: &mut Ui, info: &Info) {
        let mut picked = None;
        let mut form = None;
        let label = |name: &str| match info.services.iter().find(|s| s.name == name) {
            Some(s) => s.label.clone(),
            None => CHATGPT_LABEL.to_string(),
        };
        let shown = match (&self.choosing.service, self.draft.provider.as_str()) {
            (Some(name), _) => label(name),
            (None, "local") => AUTOMATIC.to_string(),
            (None, other) => other.to_string(),
        };
        row(ui, "Use", |ui| {
            ComboBox::from_id_salt("model")
                .selected_text(shown)
                .width(FIELD)
                .height(340.0)
                .truncate()
                .show_ui(ui, |ui| {
                    let here = self.choosing.service.is_none();
                    let on = |spec: &str| here && self.draft.provider == spec;
                    hint(ui, "On this computer");
                    if ui.selectable_label(on("local"), AUTOMATIC).clicked() {
                        picked = Some((None, "local".to_string()));
                    }
                    for m in &info.models {
                        let loaded = if m.loaded { ", loaded" } else { "" };
                        let name = format!("{} ({}{loaded})", m.spec, m.server);
                        if ui.selectable_label(on(&m.spec), name).clicked() {
                            picked = Some((None, m.spec.clone()));
                        }
                    }
                    ui.separator();
                    hint(ui, "Services");
                    let services = info.services.iter().map(|s| (s.name.as_str(), s.label.as_str()));
                    for (name, label) in [(CHATGPT, CHATGPT_LABEL)].into_iter().chain(services) {
                        let on = self.choosing.service.as_deref() == Some(name);
                        if ui.selectable_label(on, label).clicked() {
                            picked = Some((Some(name.to_string()), String::new()));
                        }
                    }
                    ui.separator();
                    if ui.selectable_label(false, "Add a service").clicked() {
                        form = Some(Form {
                            api: "chat".into(),
                            ..Form::default()
                        });
                    }
                })
                .response
        });
        if let Some((service, spec)) = picked {
            self.note = None;
            if service != self.choosing.service {
                self.choosing = Default::default();
            }
            self.choosing.service = service;
            if !spec.is_empty() {
                self.draft.provider = spec;
            }
        }
        if form.is_some() {
            self.note = None;
            self.choosing.form = form;
        }
    }

    /// Whether a service elsewhere may be used; if not, how to allow it.
    fn may_leave(&mut self, ui: &mut Ui, info: &Info, label: &str) -> bool {
        if !info.settings.local_only {
            hint(ui, &format!("For each step, {label} gets a picture of your screen."));
            return true;
        }
        ui.label(format!(
            "FreeFlow is set to never send anything off this computer. {label} would get a picture of your screen for \
             each step."
        ));
        if ui
            .add_enabled(self.work.is_none(), outlined("Allow services"))
            .clicked()
        {
            self.draft.local_only = false;
            self.begin(Work::Save, &args(&["desktop", "set", "local_only=false"]));
        }
        false
    }

    fn chatgpt(&mut self, ui: &mut Ui, info: &Info) {
        let free = self.work.is_none();
        if let Some(page) = self.choosing.page.clone() {
            ui.horizontal(|ui| {
                crate::theme::spinner(ui, crate::theme::ACCENT);
                ui.label("Sign in on the page that opened in your browser.");
            });
            ui.horizontal(|ui| {
                if !page.is_empty() && ui.add(outlined("Copy the link")).clicked() {
                    ui.ctx().copy_text(page);
                }
                if ui.add(outlined("Cancel")).clicked() {
                    self.cancel_sign_in();
                }
            });
            return;
        }
        let Some(account) = &info.chatgpt else {
            ui.horizontal(|ui| {
                if ui.add_enabled(free, primary("Sign in with ChatGPT")).clicked() {
                    self.note = None;
                    if self.begin(Work::SignIn, &args(&["desktop", "sign-in"])) {
                        self.choosing.page = Some(String::new());
                    }
                }
                hint(ui, "Uses your Plus or Pro plan. No key is needed.");
            });
            return;
        };
        let who = if account.email.is_empty() {
            "Signed in".to_string()
        } else {
            format!("Signed in as {}", account.email)
        };
        ui.horizontal(|ui| {
            ui.colored_label(tones(ui).good, who);
            if ui.add_enabled(free, outlined("Sign out")).clicked() {
                self.choosing.models = None;
                self.begin(Work::Change, &args(&["desktop", "sign-out"]));
            }
        });
        self.models(ui, CHATGPT);
    }

    fn service(&mut self, ui: &mut Ui, info: &Info, s: &Service) {
        let free = self.work.is_none();
        if s.custom {
            ui.horizontal(|ui| {
                hint(ui, &s.base_url);
                if ui.add(outlined("Change")).clicked() {
                    self.choosing.form = Some(Form {
                        name: s.name.clone(),
                        label: s.label.clone(),
                        base_url: s.base_url.clone(),
                        api: s.api.clone(),
                        key: String::new(),
                    });
                }
                let word = if self.choosing.sure {
                    "Really remove it"
                } else {
                    "Remove"
                };
                if ui.add_enabled(free, outlined(word)).clicked() {
                    if !std::mem::replace(&mut self.choosing.sure, true) {
                        return;
                    }
                    self.choosing = Default::default();
                    if service_of(&self.draft.provider, info).as_deref() == Some(s.name.as_str()) {
                        self.draft.provider = "local".into();
                    }
                    self.begin(Work::Change, &args(&["desktop", "forget", &s.name]));
                }
            });
        }
        if s.key.is_empty() {
            let mut entered = false;
            row(ui, "Key", |ui| {
                let save = !self.choosing.key.trim().is_empty() && free;
                let button = ui.add_enabled(save, primary("Save key"));
                entered = button.clicked();
                let edit = TextEdit::singleline(&mut self.choosing.key).password(true);
                let edit = ui.add(edit.desired_width(FIELD - 110.0).hint_text("Paste it here"));
                entered |= save && edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                edit
            });
            if entered {
                self.note = None;
                let key = std::mem::take(&mut self.choosing.key);
                self.begin_with(Work::Change, &args(&["desktop", "key", &s.name]), key.trim());
            }
            if !s.custom {
                return;
            }
            hint(ui, "Leave it empty if the service takes none.");
        } else {
            ui.horizontal(|ui| {
                ui.colored_label(tones(ui).good, format!("The key comes from {}.", s.key));
                if s.key.contains(' ') && ui.add_enabled(free, outlined("Forget the key")).clicked() {
                    self.choosing.models = None;
                    self.begin_with(Work::Change, &args(&["desktop", "key", &s.name]), "");
                }
            });
        }
        self.models(ui, &s.name);
    }

    /// The models of a service that can be used, to choose one.
    fn models(&mut self, ui: &mut Ui, service: &str) {
        let Some(models) = &self.choosing.models else {
            if self.work.is_none() && self.note.is_none() {
                self.begin(Work::Models, &args(&["desktop", "models", service]));
            }
            ui.horizontal(|ui| {
                if self.work.is_some() {
                    crate::theme::spinner(ui, crate::theme::ACCENT);
                    hint(ui, "Asking for the models");
                } else if ui.add(outlined("Ask for the models again")).clicked() {
                    self.note = None;
                }
            });
            return;
        };
        let prefix = format!("{service}:");
        let chosen = self.draft.provider.strip_prefix(&prefix).unwrap_or_default();
        let shown = if chosen.is_empty() { "Choose one" } else { chosen }.to_string();
        let mut picked = None;
        row(ui, "Model", |ui| {
            ComboBox::from_id_salt("service-model")
                .selected_text(shown)
                .width(FIELD)
                .height(300.0)
                .truncate()
                .show_ui(ui, |ui| {
                    for m in models {
                        if ui.selectable_label(m == chosen, m).clicked() {
                            picked = Some(format!("{prefix}{m}"));
                        }
                    }
                })
                .response
        });
        if models.is_empty() {
            hint(ui, "It lists no model. Type one below.");
        } else if service != CHATGPT {
            hint(ui, "Choose one that can see pictures.");
        }
        if let Some(spec) = picked {
            self.draft.provider = spec;
        }
    }

    fn service_form(&mut self, ui: &mut Ui, info: &Info) {
        let free = self.work.is_none();
        let Some(form) = &mut self.choosing.form else { return };
        let new = form.name.is_empty() || info.presets.iter().any(|p| p.name == form.name);
        ui.label(RichText::new(if new { "Add a service" } else { "Change the service" }).strong());
        if new {
            let mut preset = None;
            row(ui, "Start from", |ui| {
                ComboBox::from_id_salt("preset")
                    .selected_text(if form.name.is_empty() {
                        "Another address"
                    } else {
                        form.label.as_str()
                    })
                    .width(FIELD)
                    .height(300.0)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(form.name.is_empty(), "Another address").clicked() {
                            preset = Some(Form {
                                api: "chat".into(),
                                ..Form::default()
                            });
                        }
                        for p in &info.presets {
                            if ui.selectable_label(form.name == p.name, &p.label).clicked() {
                                preset = Some(Form::from(p));
                            }
                        }
                    })
                    .response
            });
            if let Some(p) = preset {
                *form = p;
            }
        }
        row(ui, "Name", |ui| {
            ui.add(TextEdit::singleline(&mut form.label).desired_width(FIELD))
        });
        row(ui, "Address", |ui| {
            let edit = TextEdit::singleline(&mut form.base_url).desired_width(FIELD);
            ui.add(edit.hint_text("https://api.example.com/v1"))
        });
        row(ui, "API", |ui| {
            let shown = APIS
                .iter()
                .find(|(api, _)| *api == form.api)
                .map_or("", |(_, text)| *text);
            ComboBox::from_id_salt("api")
                .selected_text(shown)
                .width(FIELD)
                .show_ui(ui, |ui| {
                    for (api, text) in APIS {
                        ui.selectable_value(&mut form.api, api.to_string(), text);
                    }
                })
                .response
        });
        row(ui, "Key", |ui| {
            let edit = TextEdit::singleline(&mut form.key).password(true).desired_width(FIELD);
            ui.add(edit.hint_text(if new { "If it needs one" } else { "Unchanged" }))
        });
        hint(
            ui,
            "The key is kept for your account on this computer, not in the settings file.",
        );
        let whole = !form.label.trim().is_empty() && !form.base_url.trim().is_empty();
        let (mut save, mut cancel) = (false, false);
        ui.horizontal(|ui| {
            save = ui.add_enabled(whole && free, primary("Save the service")).clicked();
            cancel = ui.add(outlined("Cancel")).clicked();
        });
        if save {
            let given = form.json();
            self.note = None;
            self.begin_with(Work::AddService, &args(&["desktop", "add-service"]), &given);
        } else if cancel {
            self.note = None;
            self.choosing.form = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> Info {
        serde_json::from_str(
            r#"{"services": [{"name": "openai", "label": "OpenAI"}, {"name": "mine", "label": "Mine", "custom": true}]}"#,
        )
        .unwrap()
    }

    #[test]
    fn the_service_is_read_from_the_model() {
        let find = |spec| service_of(spec, &info());
        assert_eq!(find("openai:gpt-9").as_deref(), Some("openai"));
        assert_eq!(find("mine:org/m:free").as_deref(), Some("mine"));
        assert_eq!(find("codex:").as_deref(), Some("chatgpt"));
        assert_eq!(find("local"), None);
        assert_eq!(find("ollama:qwen3-vl:4b"), None);
    }

    #[test]
    fn a_service_without_a_new_key_keeps_its_key() {
        let mut form = Form {
            label: "Mine".into(),
            ..Form::default()
        };
        assert!(!form.json().contains("\"key\""));
        form.key = " k ".into();
        assert!(form.json().contains(r#""key":"k""#));
    }
}
