//! Profile forms, command output and update confirmation.

use crate::liquibase::{Filters, Operation, Profile, Secret};
use eframe::egui::{self, Button, Context, TextEdit, Ui};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Profiles,
    Installation,
    Commands,
}

pub(crate) enum Action {
    New,
    Edit,
    Import,
    CopyProfiles,
    Save,
    SaveExecutable,
    Version,
    Run(Operation),
    Export,
}

pub(crate) struct Draft {
    pub profile: Profile,
    pub password: Option<Secret>,
    pub remember: bool,
}

pub(crate) struct View<'a> {
    pub tab: &'a mut Tab,
    pub has_project: bool,
    pub profiles: &'a [Profile],
    pub previous_projects: &'a [String],
    pub previous: &'a mut String,
    pub selected: &'a mut Option<i64>,
    pub draft: &'a mut Option<Draft>,
    pub executable: &'a mut String,
    pub import_path: &'a mut String,
    pub export_path: &'a mut String,
    pub filters: &'a mut Filters,
    pub running: Option<Operation>,
    pub enabled: bool,
    pub output: &'a str,
    pub output_target: &'a str,
    pub diagnostics: &'a str,
    pub can_export: bool,
    pub feedback: &'a str,
    pub failed: bool,
}

pub(crate) fn menu(ui: &mut Ui, has_project: bool) -> Option<Tab> {
    let mut selected = None;
    ui.menu_button("Liquibase", |ui| {
        for (tab, title) in [
            (Tab::Profiles, "Профили подключения"),
            (Tab::Installation, "Установка и версия"),
            (Tab::Commands, "Команды и результат"),
        ] {
            if ui
                .add_enabled(has_project || tab != Tab::Profiles, Button::new(title))
                .clicked()
            {
                selected = Some(tab);
                ui.close();
            }
        }
    });
    selected
}

pub(crate) fn window(ctx: &Context, open: &mut bool, view: View<'_>) -> Option<Action> {
    let mut action = None;
    egui::Window::new("Liquibase")
        .id(egui::Id::unique("liquibase-controls"))
        .open(open)
        .default_width(620.)
        .max_height((ctx.content_rect().height() - 65.).max(180.))
        .vscroll(true)
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(view.tab, Tab::Profiles, "Профили подключения");
                ui.selectable_value(view.tab, Tab::Installation, "Установка");
                ui.selectable_value(view.tab, Tab::Commands, "Команды");
            });
            ui.separator();
            match view.tab {
                Tab::Profiles => ui.add_enabled_ui(view.enabled, |ui| {
                    profiles(
                        ui,
                        view.profiles,
                        view.selected,
                        view.draft,
                        view.import_path,
                        view.has_project,
                        &mut action,
                    );
                    if view.has_project
                        && view.draft.is_none()
                        && !view.previous_projects.is_empty()
                    {
                        ui.collapsing(
                            "Профили из перенесённой базы",
                            |ui| {
                                egui::ComboBox::from_id_salt("previous-project")
                                    .selected_text(if view.previous.is_empty() {
                                        "Выберите прежний путь проекта"
                                    } else {
                                        view.previous.as_str()
                                    })
                                    .show_ui(ui, |ui| {
                                        for path in view.previous_projects {
                                            ui.push_id(path, |ui| {
                                                ui.selectable_value(
                                                    view.previous,
                                                    path.clone(),
                                                    path,
                                                );
                                            });
                                        }
                                    });
                                if ui
                                    .add_enabled(
                                        !view.previous.is_empty(),
                                        Button::new("Скопировать профили"),
                                    )
                                    .clicked()
                                {
                                    action = Some(Action::CopyProfiles);
                                }
                            },
                        );
                    }
                }),
                Tab::Installation => ui.add_enabled_ui(view.enabled, |ui| {
                    field(
                        ui,
                        "Путь к Liquibase (пустое поле использует PATH)",
                        view.executable,
                    );
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Сохранить путь").clicked() {
                            action = Some(Action::SaveExecutable);
                        }
                        if ui.button("Проверить версию").clicked() {
                            action = Some(Action::Version);
                        }
                    });
                }),
                Tab::Commands => ui.add_enabled_ui(view.enabled, |ui| {
                    let profile = picker(ui, view.profiles, view.selected);
                    if let Some(profile) = profile {
                        target(ui, profile);
                    } else {
                        ui.label(if view.has_project {
                            "Создайте профиль подключения."
                        } else {
                            "Откройте master.xml проекта."
                        });
                    }
                    ui.add_enabled_ui(profile.is_some(), |ui| {
                        field(ui, "Фильтр меток", &mut view.filters.labels);
                        field(ui, "Фильтр контекстов", &mut view.filters.contexts);
                        ui.horizontal_wrapped(|ui| {
                            for op in [
                                Operation::Validate,
                                Operation::Status,
                                Operation::Preview,
                                Operation::Update,
                            ] {
                                if ui.button(op.title()).clicked() {
                                    action = Some(Action::Run(op));
                                }
                            }
                        });
                    });
                }),
            };
            if let Some(operation) = view.running {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Выполняется {}", operation.title()));
                });
            }
            if !view.feedback.is_empty() {
                if view.failed {
                    ui.colored_label(ui.visuals().error_fg_color, view.feedback);
                } else {
                    ui.label(view.feedback);
                }
            }
            if *view.tab != Tab::Profiles {
                if !view.output_target.is_empty() {
                    ui.label(view.output_target);
                }
                output(ui, "Вывод", view.output);
                output(ui, "Диагностика", view.diagnostics);
                if view.can_export {
                    ui.add_enabled_ui(view.enabled, |ui| {
                        field(ui, "Путь к новому файлу .sql", view.export_path);
                        if ui
                            .add_enabled(
                                !view.export_path.trim().is_empty(),
                                Button::new("Сохранить SQL"),
                            )
                            .clicked()
                        {
                            action = Some(Action::Export);
                        }
                    });
                }
            }
        });
    action
}

fn profiles(
    ui: &mut Ui,
    profiles: &[Profile],
    selected: &mut Option<i64>,
    draft: &mut Option<Draft>,
    import_path: &mut String,
    has_project: bool,
    action: &mut Option<Action>,
) {
    if !has_project {
        ui.label("Откройте master.xml проекта.");
        return;
    }
    if let Some(edit) = draft {
        let cancelled = ui
            .push_id(("profile-form", edit.profile.id), |ui| {
                edit_profile(ui, edit, action)
            })
            .inner;
        if cancelled {
            *draft = None;
        }
    } else {
        let available = picker(ui, profiles, selected).is_some();
        ui.horizontal_wrapped(|ui| {
            if ui.button("Новый профиль").clicked() {
                *action = Some(Action::New);
            }
            if ui
                .add_enabled(available, Button::new("Редактировать профиль"))
                .clicked()
            {
                *action = Some(Action::Edit);
            }
        });
        field(ui, "Путь к файлу .properties", import_path);
        if ui
            .add_enabled(!import_path.trim().is_empty(), Button::new("Импортировать"))
            .clicked()
        {
            *action = Some(Action::Import);
        }
    }
}

fn edit_profile(ui: &mut Ui, edit: &mut Draft, action: &mut Option<Action>) -> bool {
    ui.heading(if edit.profile.id == 0 {
        "Новый профиль"
    } else {
        "Редактирование профиля"
    });
    for (title, value) in [
        ("Имя профиля", &mut edit.profile.name),
        ("Рабочая папка Liquibase", &mut edit.profile.directory),
        (
            "Относительный путь к master.xml",
            &mut edit.profile.changelog,
        ),
        ("Имя пользователя", &mut edit.profile.username),
        ("Схема Liquibase", &mut edit.profile.schema),
        ("Путь файла журнала", &mut edit.profile.log_file),
        ("Уровень логирования", &mut edit.profile.log_level),
    ] {
        field(ui, title, value);
    }
    let contains_credentials = edit.profile.displayed_url() != edit.profile.url;
    let label = ui.label("JDBC URL");
    let mut url = TextEdit::singleline(&mut edit.profile.url)
        .password(contains_credentials)
        .desired_width(f32::INFINITY)
        .show(ui);
    egui::Response::clone(&url.response).labelled_by(label.id);
    // The URL field can temporarily contain credentials pasted before validation.
    url.state.clear_undoer();
    url.state.store(ui.ctx(), url.response.id);
    if edit.profile.id != 0 {
        let mut replace = edit.password.is_some();
        if ui.checkbox(&mut replace, "Изменить пароль").changed() {
            edit.password = replace.then(Secret::default);
        }
    }
    if let Some(password) = &mut edit.password {
        let label = ui.label("Пароль");
        let mut output = TextEdit::singleline(&mut **password)
            .password(true)
            .desired_width(f32::INFINITY)
            .show(ui);
        egui::Response::clone(&output.response).labelled_by(label.id);
        // Password mode obscures display but egui still keeps plaintext undo snapshots.
        output.state.clear_undoer();
        output.state.store(ui.ctx(), output.response.id);
        ui.checkbox(&mut edit.remember, "Запомнить пароль на этом компьютере");
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button("Сохранить профиль").clicked() {
            *action = Some(Action::Save);
        }
        ui.button("Отмена").clicked()
    })
    .inner
}

fn field(ui: &mut Ui, title: &str, value: &mut String) {
    let label = ui.label(title);
    ui.add(TextEdit::singleline(value).desired_width(f32::INFINITY))
        .labelled_by(label.id);
}

fn picker<'a>(
    ui: &mut Ui,
    profiles: &'a [Profile],
    selected: &mut Option<i64>,
) -> Option<&'a Profile> {
    egui::ComboBox::from_id_salt("connection-profile")
        .selected_text(
            profiles
                .iter()
                .find(|profile| Some(profile.id) == *selected)
                .map_or("Выберите профиль", |profile| {
                    profile.name.as_str()
                }),
        )
        .show_ui(ui, |ui| {
            for profile in profiles {
                ui.push_id(profile.id, |ui| {
                    ui.selectable_value(selected, Some(profile.id), &profile.name);
                });
            }
        });
    profiles
        .iter()
        .find(|profile| Some(profile.id) == *selected)
}

fn target(ui: &mut Ui, profile: &Profile) {
    ui.label(format!("Профиль — {}", profile.name));
    ui.label(format!("БД — {}", profile.displayed_url()));
    ui.label(format!(
        "Схема Liquibase — {}",
        or_default(&profile.schema, "по умолчанию")
    ));
}

pub(crate) fn run_target(operation: Operation, profile: &Profile, filters: &Filters) -> String {
    format!(
        "{} · {} · {} · схема {} · метки {} · контексты {}",
        operation.title(),
        profile.name,
        profile.displayed_url(),
        or_default(&profile.schema, "по умолчанию"),
        or_default(&filters.labels, "все"),
        or_default(&filters.contexts, "все")
    )
}

fn or_default<'a>(value: &'a str, default: &'a str) -> &'a str {
    if value.trim().is_empty() {
        default
    } else {
        value.trim()
    }
}

fn output(ui: &mut Ui, title: &str, text: &str) {
    if !text.is_empty() {
        ui.label(title);
        egui::ScrollArea::vertical()
            .id_salt(title)
            .max_height(170.)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add(
                    TextEdit::multiline(&mut { text })
                        .code_editor()
                        .desired_width(f32::INFINITY),
                );
            });
    }
}

pub(crate) fn confirm_update(ctx: &Context, profile: &Profile, filters: &Filters) -> Option<bool> {
    let mut accepted = false;
    let dialog = egui::Modal::new(egui::Id::unique("liquibase-update")).show(ctx, |ui| {
        ui.set_max_width(570.);
        ui.heading("Применить миграции?");
        target(ui, profile);
        ui.label(format!("Метки — {}", or_default(&filters.labels, "все")));
        ui.label(format!(
            "Контексты — {}",
            or_default(&filters.contexts, "все")
        ));
        ui.horizontal_wrapped(|ui| {
            accepted = ui.button("Выполнить update").clicked();
            if ui.button("Отмена").clicked() {
                ui.close();
            }
        });
    });
    if accepted {
        Some(true)
    } else {
        dialog.should_close().then_some(false)
    }
}

pub(crate) fn wait_on_close(ctx: &Context, operation: Operation, running: bool) -> bool {
    let dialog = egui::Modal::new(egui::Id::unique("liquibase-wait")).show(ctx, |ui| {
        if running {
            ui.heading(format!("Выполняется {}", operation.title()));
            ui.label("Дождитесь результата перед закрытием редактора.");
        } else {
            ui.heading(format!("{} завершена", operation.title()));
        }
        if ui
            .button(if running {
                "Продолжить ожидание"
            } else {
                "Вернуться в редактор"
            })
            .clicked()
        {
            ui.close();
        }
    });
    dialog.should_close()
}
