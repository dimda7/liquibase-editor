//! State and action routing for profiles and running Liquibase commands.

use crate::{
    liquibase::{Event, Filters, Operation, Profile, Request, RunResult, Secret},
    ui::liquibase::{self, Action, Draft, Tab},
};
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::TempPath;

#[derive(Default)]
pub(super) struct Commands {
    tab: Option<Tab>,
    master: Option<PathBuf>,
    profiles: Vec<Profile>,
    previous_projects: Vec<String>,
    previous: String,
    selected: Option<i64>,
    executable: String,
    draft: Option<Draft>,
    import_path: String,
    export_path: String,
    filters: Filters,
    pending: Option<Pending>,
    confirmation: Option<Update>,
    close_requested: Option<Operation>,
    output: String,
    output_target: String,
    diagnostics: String,
    sql: Option<Arc<TempPath>>,
    feedback: String,
    failed: bool,
}

enum Pending {
    Settings,
    Run(Operation),
}
struct Update {
    master: PathBuf,
    profile: Profile,
    filters: Filters,
}

impl Commands {
    pub fn project(&mut self, master: Option<&Path>) -> Option<Request> {
        if self.master.as_deref() == master {
            return None;
        }
        self.master = master.map(Path::to_owned);
        self.profiles.clear();
        self.selected = None;
        self.previous_projects.clear();
        self.previous.clear();
        self.clear_output();
        self.draft = None;
        self.filters = Filters::default();
        Some(self.submit(Request::Load(self.master.clone())))
    }

    pub fn initialize(&mut self) -> Request {
        self.submit(Request::Load(None))
    }

    pub fn running(&self) -> bool {
        matches!(self.pending, Some(Pending::Run(_)))
    }

    pub fn is_open(&self) -> bool {
        self.tab.is_some() || self.close_requested.is_some()
    }

    pub fn menu(&mut self, ui: &mut egui::Ui, enabled: bool) {
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(enabled, |ui| {
                if let Some(tab) = liquibase::menu(ui, self.master.is_some()) {
                    self.tab = Some(tab);
                }
            });
            if let Some(Pending::Run(operation)) = self.pending {
                ui.label(format!("Выполняется {}", operation.title()));
            }
        });
    }

    pub fn request_close(&mut self) -> bool {
        if let Some(Pending::Run(operation)) = self.pending {
            self.close_requested = Some(operation);
            true
        } else {
            false
        }
    }

    pub fn disconnected(&mut self) {
        if self.pending.take().is_some() {
            self.failed = true;
            self.feedback = "Фоновая задача Liquibase остановлена.".into();
        }
    }

    pub fn receive(&mut self, event: Event) {
        if let Event::Output { is_error, text } = event {
            let target = if is_error {
                &mut self.diagnostics
            } else {
                &mut self.output
            };
            target.push_str(&text);
            return;
        }
        if !matches!(event, Event::Rejected(_)) {
            self.pending = None;
        }
        match event {
            Event::Loaded {
                profiles,
                executable,
                previous_projects,
            } => {
                self.profiles = profiles;
                self.selected = self.profiles.first().map(|profile| profile.id);
                self.executable = executable;
                self.previous_projects = previous_projects;
            }
            Event::Copied(profiles) => {
                self.profiles = profiles;
                self.selected = self.profiles.first().map(|profile| profile.id);
                self.feedback =
                    "Профили скопированы. Укажите пароли для нового пути проекта.".into();
            }
            Event::Imported { profile, password } => {
                self.draft = Some(Draft {
                    profile,
                    password: Some(password),
                    remember: false,
                });
                self.import_path.clear();
            }
            Event::Saved { profile, warning } => {
                self.selected = Some(profile.id);
                if let Some(old) = self.profiles.iter_mut().find(|old| old.id == profile.id) {
                    *old = profile;
                } else {
                    self.profiles.push(profile);
                }
                self.profiles.sort_by(|a, b| a.name.cmp(&b.name));
                self.draft = None;
                self.feedback = warning.unwrap_or_else(|| "Профиль сохранён.".into());
            }
            Event::ExecutableSaved(path) => {
                self.executable = path;
                self.feedback = "Путь к Liquibase сохранён.".into();
            }
            Event::Finished(RunResult {
                success,
                message,
                sql,
            }) => {
                self.feedback = message;
                self.failed = !success;
                self.sql = sql;
            }
            Event::Exported => self.feedback = "SQL сохранён.".into(),
            Event::Failed(error) | Event::Rejected(error) => {
                self.failed = true;
                self.feedback = error;
            }
            Event::Output { .. } => unreachable!("output is handled before clearing pending state"),
        }
    }

    pub fn window(&mut self, ctx: &egui::Context) -> Option<Request> {
        let mut request = None;
        if let Some(tab) = &mut self.tab {
            let mut open = true;
            let action = liquibase::window(
                ctx,
                &mut open,
                liquibase::View {
                    tab,
                    has_project: self.master.is_some(),
                    profiles: &self.profiles,
                    previous_projects: &self.previous_projects,
                    previous: &mut self.previous,
                    selected: &mut self.selected,
                    draft: &mut self.draft,
                    executable: &mut self.executable,
                    import_path: &mut self.import_path,
                    export_path: &mut self.export_path,
                    filters: &mut self.filters,
                    running: match self.pending {
                        Some(Pending::Run(operation)) => Some(operation),
                        _ => None,
                    },
                    enabled: self.pending.is_none(),
                    output: &self.output,
                    output_target: &self.output_target,
                    diagnostics: &self.diagnostics,
                    can_export: self.sql.is_some(),
                    feedback: &self.feedback,
                    failed: self.failed,
                },
            );
            if !open {
                self.tab = None;
                self.confirmation = None;
            } else if let Some(action) = action {
                request = self.action(action);
            }
        }
        if let Some(update) = &self.confirmation
            && let Some(accepted) = liquibase::confirm_update(ctx, &update.profile, &update.filters)
        {
            request = self.confirm(accepted);
        }
        if let Some(operation) = self.close_requested
            && liquibase::wait_on_close(
                ctx,
                operation,
                matches!(self.pending, Some(Pending::Run(_))),
            )
        {
            self.close_requested = None;
        }
        request
    }

    fn action(&mut self, action: Action) -> Option<Request> {
        if self.pending.is_some() || self.confirmation.is_some() || self.close_requested.is_some() {
            return None;
        }
        self.feedback.clear();
        self.failed = false;
        let request = match action {
            Action::New => {
                self.draft = self.master.as_deref().map(|master| Draft {
                    profile: Profile::for_project(master),
                    password: Some(Secret::default()),
                    remember: false,
                });
                return None;
            }
            Action::Edit => {
                self.draft = self
                    .profiles
                    .iter()
                    .find(|profile| Some(profile.id) == self.selected)
                    .map(|profile| Draft {
                        profile: profile.clone(),
                        password: None,
                        remember: false,
                    });
                return None;
            }
            Action::Import => Request::Import {
                master: self.master.clone()?,
                path: PathBuf::from(self.import_path.trim()),
            },
            Action::CopyProfiles => Request::CopyProfiles {
                previous: self.previous.clone(),
                master: self.master.clone()?,
            },
            Action::Save => {
                let draft = self.draft.as_ref()?;
                Request::Save {
                    master: self.master.clone()?,
                    profile: draft.profile.clone(),
                    password: draft.password.clone(),
                    remember: draft.remember,
                }
            }
            Action::SaveExecutable => Request::SetExecutable(self.executable.clone()),
            Action::Version => Request::CheckVersion(self.executable.trim().into()),
            Action::Run(operation) => {
                let master = self.master.clone()?;
                let profile = self
                    .profiles
                    .iter()
                    .find(|profile| Some(profile.id) == self.selected)?;
                if operation == Operation::Update {
                    self.confirmation = Some(Update {
                        master,
                        profile: profile.clone(),
                        filters: self.filters.clone(),
                    });
                    return None;
                }
                Request::Run {
                    master,
                    profile_id: profile.id,
                    operation,
                    filters: self.filters.clone(),
                }
            }
            Action::Export => Request::Export {
                sql: self.sql.clone()?,
                destination: PathBuf::from(self.export_path.trim()),
            },
        };
        Some(self.submit(request))
    }

    fn confirm(&mut self, accepted: bool) -> Option<Request> {
        let update = self.confirmation.take()?;
        accepted.then(|| {
            self.submit(Request::Run {
                master: update.master,
                profile_id: update.profile.id,
                operation: Operation::Update,
                filters: update.filters,
            })
        })
    }

    fn submit(&mut self, request: Request) -> Request {
        self.feedback.clear();
        self.failed = false;
        self.pending = Some(match &request {
            Request::CheckVersion(_) => Pending::Run(Operation::Version),
            Request::Run { operation, .. } => Pending::Run(*operation),
            _ => Pending::Settings,
        });
        if matches!(self.pending, Some(Pending::Run(_))) {
            self.clear_output();
        }
        if let Request::Run {
            operation,
            profile_id,
            filters,
            ..
        } = &request
            && let Some(profile) = self
                .profiles
                .iter()
                .find(|profile| profile.id == *profile_id)
        {
            self.output_target = liquibase::run_target(*operation, profile, filters);
        }
        request
    }

    fn clear_output(&mut self) {
        self.output_target.clear();
        self.diagnostics.clear();
        self.output.clear();
        self.sql = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_requires_confirmation_and_blocks_closing_until_finished() {
        let master = PathBuf::from("/project/master.xml");
        let mut commands = Commands {
            master: Some(master.clone()),
            selected: Some(5),
            profiles: vec![Profile {
                id: 5,
                ..Profile::default()
            }],
            filters: Filters {
                labels: "release".into(),
                contexts: "test".into(),
            },
            ..Commands::default()
        };
        assert!(commands.action(Action::Run(Operation::Update)).is_none());
        assert!(commands.confirm(false).is_none());
        assert!(!commands.request_close());

        assert!(commands.action(Action::Run(Operation::Update)).is_none());
        let Some(Request::Run {
            master: target,
            profile_id,
            operation,
            filters,
        }) = commands.confirm(true)
        else {
            panic!("confirmation should dispatch update");
        };
        assert_eq!(target, master);
        assert_eq!(profile_id, 5);
        assert!(operation == Operation::Update);
        assert_eq!(filters.labels, "release");
        assert_eq!(filters.contexts, "test");
        assert!(commands.action(Action::Run(Operation::Validate)).is_none());
        assert!(commands.request_close());

        commands.receive(Event::Finished(RunResult {
            success: true,
            message: "exit status: 0".into(),
            sql: None,
        }));
        assert!(!commands.request_close());
    }

    #[test]
    fn failed_profile_save_keeps_form_for_retry() {
        let mut commands = Commands {
            master: Some(PathBuf::from("/project/master.xml")),
            draft: Some(Draft {
                profile: Profile {
                    name: "Тест".into(),
                    ..Profile::default()
                },
                password: Some(Secret::new("fixture-secret".into())),
                remember: true,
            }),
            ..Commands::default()
        };
        assert!(matches!(
            commands.action(Action::Save),
            Some(Request::Save { .. })
        ));
        commands.receive(Event::Failed("SQLite — имя уже используется".into()));
        assert!(commands.failed);
        assert_eq!(commands.draft.as_ref().unwrap().profile.name, "Тест");
        let Some(Request::Save {
            password, remember, ..
        }) = commands.action(Action::Save)
        else {
            panic!("expected repeatable save");
        };
        assert_eq!(password.unwrap().as_str(), "fixture-secret");
        assert!(remember);
    }
}
