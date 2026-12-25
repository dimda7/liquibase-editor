//! Editor widgets, browser and read-only previews.
pub(crate) mod browser;
mod path;
mod sql;
use crate::{
    changelog::{Flags, Form, Item},
    project::Project,
    storage::{Catalog, Preferences},
};
use eframe::egui::{self, ComboBox, Panel, ScrollArea, TextEdit, Ui};
pub(crate) use path::display_path;
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Default, PartialEq)]
enum Tab {
    #[default]
    Xml,
    Sql,
    Current,
    History,
}
#[derive(Default)]
pub(crate) struct View {
    pub address: String,
    pub search: String,
    pub focus_search: bool,
    pub all: bool,
    pub fresh: bool,
    pub settings: bool,
    pub sql_path: String,
    sql_text: String,
    sql_lines: Vec<usize>,
    pub preview: String,
    tab: Tab,
    collapsed: BTreeSet<String>,
    section: usize,
    old: String,
    value: String,
}

pub(crate) enum Action {
    Open(PathBuf),
    Browse(Option<String>),
    Version(String),
    Refresh,
    Preview(String),
    Apply,
    Undo,
    Clear,
    List(usize, String, String),
    Manual,
}

fn field(ui: &mut Ui, label: &str, value: &mut String, choices: &[String], hint: &str) {
    ui.push_id(label, |ui| {
        ui.horizontal(|ui| {
            ui.label(label);
            ui.add(
                TextEdit::singleline(value)
                    .hint_text(hint)
                    .desired_width(132.),
            );
            if !choices.is_empty() {
                ComboBox::from_id_salt("choices")
                    .width(25.)
                    .show_ui(ui, |ui| {
                        for choice in choices {
                            ui.selectable_value(value, choice.clone(), choice);
                        }
                    });
            }
        });
    });
}
fn flags(ui: &mut Ui, f: &mut Flags) {
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut f.on_change, "runOnChange");
        ui.checkbox(&mut f.transaction, "runInTransaction");
        ui.checkbox(&mut f.split, "splitStatements");
        ui.checkbox(&mut f.strip, "stripComments");
        ui.checkbox(&mut f.relative, "relativeToChangelogFile");
    });
}

fn parameters(
    ui: &mut Ui,
    form: &mut Form,
    catalog: &Catalog,
    project: &Project,
) -> Option<Action> {
    let mut action = None;
    ui.heading("Параметры changeSet");
    ui.horizontal_wrapped(|ui| {
        field(
            ui,
            "Автор",
            &mut form.author,
            &catalog.lists[0],
            "Введите автора",
        );
        field(ui, "Префикс", &mut form.prefix, &catalog.lists[2], "GROM");
        field(ui, "Номер", &mut form.number, &[], "6500");
    });
    let task = form.task();
    ui.horizontal_wrapped(|ui| {
        field(ui, "Context", &mut form.context, &catalog.lists[1], "grom");
        field(ui, "Labels", &mut form.labels, &[], &task);
    });
    flags(ui, &mut form.flags);
    ui.add(
        TextEdit::singleline(&mut form.comment)
            .hint_text("Комментарий к изменениям")
            .desired_width(f32::INFINITY),
    );
    ui.separator();
    ui.strong(format!("Выбранные файлы ({})", form.items.len()));
    if form.items.is_empty() {
        ui.weak("Отметьте SQL-файлы в дереве слева.");
    }
    let ids = form.ids(&project.ids);
    let count = form.items.len();
    let mut reorder = None;
    for (i, item) in form.items.iter_mut().enumerate() {
        ui.push_id(item.path.as_str(), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(i > 0, egui::Button::new("↑")).clicked() {
                    reorder = Some((i, i - 1))
                }
                if ui
                    .add_enabled(i + 1 < count, egui::Button::new("↓"))
                    .clicked()
                {
                    reorder = Some((i, i + 1))
                }
                if ui.button("×").on_hover_text("Убрать из списка").clicked() {
                    reorder = Some((i, i))
                }
                ui.label(format!("{}.", i + 1));
                if ui.link(&item.path).clicked() {
                    action = Some(Action::Preview(item.path.clone()))
                }
                ui.label("ID");
                ui.add(
                    TextEdit::singleline(&mut item.id)
                        .hint_text(&ids[i])
                        .desired_width(145.),
                );
            });
            if let Some(ids) = project.used.get(&item.path) {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!("Уже подключён — {}", ids.join(", ")),
                );
            }
            if !item.rollback.is_empty() {
                ui.small(format!("Откат — {}", item.rollback));
            }
            ui.collapsing("Параметры файла и rollback", |ui| {
                ui.horizontal_wrapped(|ui| {
                    field(
                        ui,
                        "Context",
                        &mut item.context,
                        &catalog.lists[1],
                        &form.context,
                    );
                    field(
                        ui,
                        "Labels",
                        &mut item.labels,
                        &[],
                        if form.labels.is_empty() {
                            &task
                        } else {
                            &form.labels
                        },
                    );
                });
                let mut own = item.flags.is_some();
                if ui.checkbox(&mut own, "Свои флажки").changed() {
                    item.flags = own.then(|| form.flags.clone())
                }
                if let Some(local) = &mut item.flags {
                    flags(ui, local)
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Выбрать rollback…").clicked() {
                        action = Some(Action::Browse(Some(item.path.clone())))
                    }
                    if !item.rollback.is_empty() {
                        ui.label(&item.rollback);
                        if ui.button("Убрать откат").clicked() {
                            item.rollback.clear();
                            item.rollback_search.clear();
                        }
                    }
                });
            });
            if !item.flags.as_ref().unwrap_or(&form.flags).relative {
                field(
                    ui,
                    "Путь от корня поиска",
                    &mut item.search_path,
                    &[],
                    "Путь SQL",
                );
                if !item.rollback.is_empty() {
                    field(
                        ui,
                        "Путь отката",
                        &mut item.rollback_search,
                        &[],
                        "Путь SQL",
                    )
                }
            }
        });
    }
    if let Some((i, j)) = reorder {
        if i == j {
            form.items.remove(i);
        } else {
            form.items.swap(i, j)
        }
    }
    action
}

impl View {
    pub fn header(
        &mut self,
        ui: &mut Ui,
        project: Option<&Project>,
        version: &str,
        catalog: &Catalog,
    ) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.heading("Liquibase");
            if ui
                .button("Открыть…")
                .on_hover_text("Выбрать master.xml  Ctrl+O")
                .clicked()
            {
                action = Some(Action::Browse(None))
            }
            ComboBox::from_id_salt("recent")
                .selected_text("Недавние")
                .show_ui(ui, |ui| {
                    for path in &catalog.projects {
                        if ui
                            .button(display_path(std::path::Path::new(path)).as_ref())
                            .clicked()
                        {
                            action = Some(Action::Open(path.into()));
                            ui.close()
                        }
                    }
                });
            if ui.button("Настройки").clicked() {
                self.settings = true
            }
            if let Some(project) = project {
                ui.label(display_path(&project.master).as_ref());
            }
        });
        if let Some(project) = project {
            ui.horizontal_wrapped(|ui| {
                ui.label("Версия");
                ComboBox::from_id_salt("version")
                    .selected_text(version)
                    .show_ui(ui, |ui| {
                        for v in &project.versions {
                            if !v.active && !self.all {
                                continue;
                            }
                            let label = if v.active {
                                v.name.clone()
                            } else {
                                format!("{} (отключена)", v.name)
                            };
                            if ui.selectable_label(v.name == version, label).clicked() {
                                action = Some(Action::Version(v.name.clone()))
                            }
                        }
                    });
                ui.checkbox(&mut self.all, "Все версии");
                if ui.button("Обновить  F5").clicked() {
                    action = Some(Action::Refresh)
                }
                if ui
                    .add_enabled(
                        project.version(version).is_ok_and(|v| v.active),
                        egui::Button::new("Отменить добавление"),
                    )
                    .clicked()
                {
                    action = Some(Action::Undo)
                }
            });
        }
        action
    }

    fn tree(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        version: &str,
        form: &mut Form,
    ) -> Option<Action> {
        let mut action = None;
        let response = ui.add(
            TextEdit::singleline(&mut self.search)
                .desired_width(f32::INFINITY)
                .hint_text("Поиск SQL   Ctrl+F"),
        );
        if self.focus_search {
            response.request_focus();
            self.focus_search = false
        }
        ui.checkbox(&mut self.fresh, "Только новые");
        let filter = self.search.to_lowercase();
        let folder = version.rsplit_once('/').map_or("", |(dir, _)| dir);
        let mut rows = Vec::new();
        let mut dirs = BTreeSet::new();
        let mut total = 0;
        let mut new = 0;
        for path in &project.files {
            if !self.all && !std::path::Path::new(path).starts_with(folder) {
                continue;
            }
            total += 1;
            let used = project.used.contains_key(path);
            if !used {
                new += 1
            }
            if (self.fresh && used) || !path.to_lowercase().contains(&filter) {
                continue;
            }
            let mut hidden = false;
            let mut depth = 0;
            for (end, _) in path.match_indices('/') {
                let dir = &path[..end];
                if dirs.insert(dir) {
                    rows.push((dir, depth, true))
                }
                if filter.is_empty() && self.collapsed.contains(dir) {
                    hidden = true;
                    break;
                }
                depth += 1;
            }
            if !hidden {
                rows.push((path.as_str(), depth, false))
            }
        }
        ui.small(format!("Новых {new}   ·   Всего {total}"));
        if rows.is_empty() {
            ui.weak("Нет подходящих SQL-файлов");
        }
        let height = ui.spacing().interact_size.y;
        ScrollArea::vertical().show_rows(ui, height, rows.len(), |ui, range| {
            for &(path, depth, folder) in &rows[range] {
                let name = path.rsplit('/').next().unwrap_or(path);
                ui.push_id(path, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(depth as f32 * 12.);
                        if folder {
                            let closed = self.collapsed.contains(path) && filter.is_empty();
                            let label = format!("{} {name}", if closed { "▶" } else { "▼" });
                            if ui.button(label).clicked() && !self.collapsed.remove(path) {
                                self.collapsed.insert(path.to_owned());
                            }
                        } else {
                            let mut checked = form.items.iter().any(|item| item.path == path);
                            if ui
                                .add_enabled(
                                    project.version(version).is_ok_and(|v| v.active),
                                    egui::Checkbox::new(&mut checked, ""),
                                )
                                .on_hover_text(path)
                                .changed()
                            {
                                if checked {
                                    let mut item = Item {
                                        path: path.to_owned(),
                                        search_path: path.to_owned(),
                                        ..Default::default()
                                    };
                                    if let Some(stem) = path.strip_suffix("_commit.sql") {
                                        let candidate = format!("{stem}_rollback.sql");
                                        if project.files.contains(&candidate) {
                                            item.rollback = candidate.clone();
                                            item.rollback_search = candidate;
                                        }
                                    }
                                    form.items.push(item);
                                } else {
                                    form.items.retain(|item| item.path != path)
                                }
                            }
                            let label = if let Some(ids) = project.used.get(path) {
                                format!("✓ {name}  {}", ids.join(", "))
                            } else {
                                name.to_owned()
                            };
                            if ui
                                .add(
                                    egui::Button::selectable(self.sql_path == path, label)
                                        .truncate(),
                                )
                                .on_hover_text(path)
                                .clicked()
                            {
                                action = Some(Action::Preview(path.to_owned()))
                            }
                        }
                    })
                });
            }
        });
        action
    }

    pub fn reset_preview(&mut self) {
        self.sql_path.clear();
        self.sql_text.clear();
        self.sql_lines.clear();
        self.tab = Tab::Xml;
    }
    pub fn set_sql(&mut self, text: String) {
        self.sql_lines = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        self.sql_text = text;
    }
    pub fn select_sql(&mut self, path: String) {
        self.sql_path = path;
        self.set_sql("Чтение SQL…".into());
        self.tab = Tab::Sql;
    }
    pub fn editor(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        version: &str,
        form: &mut Form,
        catalog: &Catalog,
    ) -> Option<Action> {
        let mut action = None;
        let Ok(current) = project.version(version) else {
            return None;
        };
        Panel::bottom("preview")
            .default_size(255.)
            .resizable(true)
            .size_range(100.0..=ui.available_height().max(220.) * 0.7)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut self.tab, Tab::Xml, "Предпросмотр XML");
                    ui.selectable_value(&mut self.tab, Tab::Sql, "Содержимое SQL");
                    ui.selectable_value(&mut self.tab, Tab::Current, "Текущий ChangeLog");
                    ui.selectable_value(&mut self.tab, Tab::History, "Журнал");
                    if current.active
                        && self.tab == Tab::Xml
                        && ui
                            .selectable_label(form.manual, "Редактировать XML")
                            .clicked()
                    {
                        action = Some(Action::Manual)
                    }
                });
                if self.tab == Tab::Sql {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&self.sql_path);
                        if ui.button("Копировать SQL").clicked() {
                            ui.ctx().copy_text(self.sql_text.clone())
                        }
                    });
                    sql::show(ui, &self.sql_text, &self.sql_lines);
                    return;
                }
                ScrollArea::both()
                    .id_salt("source")
                    .show(ui, |ui| match self.tab {
                        Tab::Xml if form.manual => {
                            ui.add(
                                TextEdit::multiline(&mut form.xml)
                                    .code_editor()
                                    .desired_width(ui.available_width())
                                    .desired_rows(8),
                            );
                        }
                        Tab::Xml => {
                            ui.monospace(&self.preview);
                        }
                        Tab::Current => {
                            ui.monospace(&current.source);
                        }
                        Tab::History => {
                            for message in &catalog.history {
                                ui.label(message);
                            }
                        }
                        Tab::Sql => unreachable!("SQL uses a virtualized list"),
                    });
            });
        Panel::left("tree")
            .default_size(360.)
            .size_range(150.0..=ui.available_width().max(350.) * 0.55)
            .resizable(true)
            .show(ui, |ui| {
                action = self.tree(ui, project, version, form).or(action.take());
            });
        ScrollArea::vertical().id_salt("fields").show(ui, |ui| {
            if !current.active {
                ui.strong("Версия отключена. Доступен только просмотр.");
            }
            ui.add_enabled_ui(current.active, |ui| {
                action = parameters(ui, form, catalog, project).or(action.take());
            });
        });
        action
    }

    pub fn settings(
        &mut self,
        ctx: &egui::Context,
        prefs: &mut Preferences,
        defaults: Option<&mut Form>,
        catalog: &Catalog,
    ) -> Option<Action> {
        let mut action = None;
        egui::Window::new("Настройки")
            .open(&mut self.settings)
            .default_width(540.)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Тема");
                    for (i, label) in ["Системная", "Светлая", "Тёмная"].iter().enumerate()
                    {
                        ui.selectable_value(&mut prefs.theme, i as u8, *label);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (i, label) in [
                        "Авторы",
                        "Контексты",
                        "Префиксы",
                        "Проекты",
                        "Копии",
                        "История",
                        "Параметры проекта",
                    ]
                    .iter()
                    .enumerate()
                    {
                        if ui.selectable_value(&mut self.section, i, *label).clicked() {
                            self.old.clear();
                            self.value.clear();
                        }
                    }
                });
                if self.section==6 {
                    if let Some(form)=defaults{
                        ui.label("Эти параметры применяются к текущей форме и сохраняются для следующей задачи.");
                        field(ui,"Автор",&mut form.author,&catalog.lists[0],"Автор");
                        field(ui,"Префикс",&mut form.prefix,&catalog.lists[2],"GROM");
                        field(ui,"Context",&mut form.context,&catalog.lists[1],"grom");
                        flags(ui,&mut form.flags);
                    }else{ui.label("Откройте активную версию проекта.");}
                    return;
                }
                let entries = match self.section {
                    3 => &catalog.projects,
                    4 => &catalog.backups,
                    5 => &catalog.history,
                    i => &catalog.lists[i],
                };
                ScrollArea::vertical().max_height(280.).show(ui, |ui| {
                    for value in entries {
                        if self.section >= 4 {
                            ui.label(value);
                        } else if ui.selectable_label(&self.old == value, display_path(std::path::Path::new(value)).as_ref()).clicked() {
                            self.old = value.clone();
                            self.value = display_path(std::path::Path::new(value)).into_owned()
                        }
                    }
                    if entries.is_empty() {
                        ui.weak("Пока нет записей");
                    }
                });
                if self.section < 4 {
                    ui.text_edit_singleline(&mut self.value);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Новая запись").clicked() {
                            self.value.clear();
                            self.old.clear();
                        }
                        if ui
                            .add_enabled(
                                !self.value.trim().is_empty(),
                                egui::Button::new("Сохранить"),
                            )
                            .clicked()
                        {
                            action = Some(Action::List(
                                self.section,
                                self.old.clone(),
                                self.value.trim().to_owned(),
                            ));
                        }
                        if ui
                            .add_enabled(!self.old.is_empty(), egui::Button::new("Удалить"))
                            .clicked()
                        {
                            action =
                                Some(Action::List(self.section, self.old.clone(), String::new()))
                        }
                    });
                    if action.is_some() {
                        self.old.clear();
                        self.value.clear()
                    }
                }
                ui.small("Параметры формы сохраняются для каждого проекта автоматически.");
            });
        action
    }
}
