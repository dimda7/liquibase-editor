//! Editor widgets, browser and read-only previews.
pub(crate) mod browser;
pub(crate) mod liquibase;
mod parameters;
mod sql;
pub(crate) mod theme;
mod xml;
pub(crate) use crate::path::display_path;
use crate::{
    changelog::{Form, Item},
    project::{Project, is_master},
    storage::{Catalog, Preferences},
};
use eframe::egui::{self, Button, ComboBox, Panel, RichText, ScrollArea, TextEdit, Ui};
use parameters::{field, flags};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Default, PartialEq)]
enum Tab {
    #[default]
    Xml,
    Sql,
    Current,
    History,
}
#[derive(Default, PartialEq)]
enum Workspace {
    Files,
    #[default]
    Preview,
    Parameters,
}

#[derive(Default)]
pub(crate) struct View {
    pub address: String,
    pub search: String,
    pub focus_search: bool,
    pub all: bool,
    include_used: bool,
    pub settings: bool,
    pub sql_path: String,
    sql_text: String,
    sql_lines: Vec<usize>,
    pub preview: String,
    preview_lines: Vec<usize>,
    tab: Tab,
    workspace: Workspace,
    collapsed: BTreeSet<String>,
    section: usize,
    old: String,
    value: String,
}

pub(crate) enum Action {
    Open(PathBuf),
    CloseProject,
    SaveProject,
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

pub(crate) struct Feedback<'a> {
    pub error: &'a str,
    pub message: &'a str,
    pub autosave_error: &'a str,
}

impl Feedback<'_> {
    pub fn show(&self, ui: &mut Ui) {
        let error_color = ui.visuals().error_fg_color;
        if !self.error.is_empty() {
            ui.colored_label(error_color, self.error);
        } else if !self.message.is_empty() {
            ui.label(self.message);
        }
        if !self.autosave_error.is_empty() {
            ui.colored_label(error_color, self.autosave_error);
        }
    }
}

impl View {
    pub fn clear_catalog_input(&mut self) {
        self.old.clear();
        self.value.clear();
    }

    pub fn header(
        &mut self,
        ui: &mut Ui,
        project: Option<&Project>,
        version: &str,
        catalog: &Catalog,
    ) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Liquibase")
                    .strong()
                    .size(22.)
                    .color(ui.visuals().hyperlink_color),
            );
            if let Some(project) = project {
                let master = project
                    .master
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                let folder = project
                    .root()
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                ui.add(
                    egui::Label::new(RichText::new(format!("{folder}  /  {master}")).strong())
                        .truncate(),
                )
                .on_hover_text(display_path(&project.master).as_ref());
                if ui.button("Копировать путь").clicked() {
                    ui.ctx()
                        .copy_text(display_path(&project.master).into_owned());
                }
            }
            if ui
                .button("Открыть проект")
                .on_hover_text("Выбрать master.xml  Ctrl+O")
                .clicked()
            {
                action = Some(Action::Browse(None))
            }
            if ui
                .add_enabled(project.is_some(), Button::new("Сохранить проект"))
                .on_hover_text("Сохранить черновик  Ctrl+S")
                .clicked()
            {
                action = Some(Action::SaveProject);
            }
            if ui
                .add_enabled(project.is_some(), Button::new("Закрыть проект"))
                .clicked()
            {
                action = Some(Action::CloseProject);
            }
            ComboBox::from_id_salt("recent")
                .selected_text("Недавние")
                .show_ui(ui, |ui| {
                    for path in catalog.projects.iter().filter(|p| is_master(Path::new(p))) {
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
        });
        if let Some(project) = project {
            ui.horizontal_wrapped(|ui| {
                ui.label("Версия");
                ComboBox::from_id_salt("version")
                    .width(200.)
                    .selected_text(version)
                    .truncate()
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
                    })
                    .response
                    .on_hover_text(version);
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

    pub fn welcome(&mut self, ui: &mut Ui, enabled: bool, loading: bool) -> Option<Action> {
        let mut action = None;
        ScrollArea::vertical().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.16).clamp(16., 100.));
                let width = (ui.available_width() - 24.).clamp(1., 510.);
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 0.),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        theme::card(ui).show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.heading("Откройте проект Liquibase");
                            ui.weak("Выберите master.xml или введите путь к нему.");
                            ui.add_space(8.);
                            ui.add_enabled_ui(enabled, |ui| {
                                let response = ui.add(
                                    TextEdit::singleline(&mut self.address)
                                        .hint_text("Путь к master.xml")
                                        .desired_width(f32::INFINITY),
                                );
                                ui.horizontal_wrapped(|ui| {
                                    if theme::primary(ui, true, "Открыть проект").clicked()
                                        || response.lost_focus()
                                            && ui.input(|input| input.key_pressed(egui::Key::Enter))
                                    {
                                        let path = self.address.trim();
                                        action = Some(if path.is_empty() {
                                            Action::Browse(None)
                                        } else {
                                            Action::Open(path.into())
                                        });
                                    }
                                    if ui.button("Выбрать файл…").clicked() {
                                        action = Some(Action::Browse(None));
                                    }
                                });
                            });
                            if loading {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label("Загрузка…");
                                });
                            }
                        })
                    },
                );
            });
        });
        action
    }

    pub fn footer(
        &self,
        ui: &mut Ui,
        active: bool,
        blocked: bool,
        busy: bool,
        form: &Form,
    ) -> Option<Action> {
        let mut action = None;
        ui.with_layout(
            egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true),
            |ui| {
                if theme::primary(ui, active && !blocked, "Применить")
                    .on_hover_text("Ctrl+Enter")
                    .clicked()
                {
                    action = Some(Action::Apply);
                }
                if ui.add_enabled(!blocked, Button::new("Очистить")).clicked() {
                    action = Some(Action::Clear);
                }
                if ui.available_width() >= 280. {
                    ui.weak("Ctrl+Enter");
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if busy {
                        ui.spinner();
                        ui.label("Обработка…");
                    } else if !active {
                        ui.weak("Режим просмотра");
                    } else if form.manual {
                        ui.label("Ручное редактирование XML");
                    } else {
                        ui.label(format!("Выбрано SQL: {}", form.items.len()));
                    }
                });
            },
        );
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
        ui.heading("SQL-файлы");
        ui.add_space(4.);
        let response = ui.add(
            TextEdit::singleline(&mut self.search)
                .desired_width(f32::INFINITY)
                .hint_text("Поиск SQL   Ctrl+F"),
        );
        if self.focus_search {
            response.request_focus();
            self.focus_search = false
        }
        let mut only_new = !self.include_used;
        ui.checkbox(&mut only_new, "Только новые");
        self.include_used = !only_new;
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
            if (only_new && used) || !path.to_lowercase().contains(&filter) {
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
        ui.weak(format!("Новых {new}   ·   Всего {total}"));
        ui.separator();
        if rows.is_empty() {
            ui.weak("Нет подходящих SQL-файлов");
        }
        let height = ui.spacing().interact_size.y;
        ScrollArea::vertical().show_rows(ui, height, rows.len(), |ui, range| {
            for &(path, depth, folder) in &rows[range] {
                let name = path.rsplit('/').next().unwrap_or(path);
                ui.push_id(path, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space((depth as f32 * 10.).min(ui.available_width() * 0.2));
                        if folder {
                            let closed = self.collapsed.contains(path) && filter.is_empty();
                            let label = format!("{} {name}", if closed { "▶" } else { "▼" });
                            if ui
                                .add(Button::new(label).truncate().frame(false))
                                .on_hover_text(path)
                                .clicked()
                                && !self.collapsed.remove(path)
                            {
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
                            let used = project.used.get(path);
                            let (status, color) = if used.is_some() {
                                ("✓", ui.visuals().weak_text_color())
                            } else {
                                ("Новый", ui.visuals().hyperlink_color)
                            };
                            ui.label(RichText::new(status).small().strong().color(color))
                                .on_hover_text(used.map_or_else(
                                    || "Ещё не подключён".to_owned(),
                                    |ids| format!("Подключён в {}", ids.join(", ")),
                                ));
                            if ui
                                .add_sized(
                                    [ui.available_width(), height],
                                    Button::selectable(self.sql_path == path, name).truncate(),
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
    pub fn set_preview(&mut self, text: String) {
        self.preview_lines = line_starts(&text);
        self.preview = text;
    }

    pub fn set_sql(&mut self, text: String) {
        self.sql_lines = line_starts(&text);
        self.sql_text = text;
    }
    pub fn select_sql(&mut self, path: String) {
        self.sql_path = path;
        self.set_sql("Чтение SQL…".into());
        self.tab = Tab::Sql;
        self.workspace = Workspace::Preview;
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
            ui.weak("Нет доступных версий ChangeLog.");
            return None;
        };
        let width = ui.available_width();
        let compact = width < 880.;
        let fields = |ui: &mut Ui, form: &mut Form| {
            ScrollArea::vertical()
                .id_salt("fields")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if !current.active {
                        ui.strong("Версия отключена. Доступен только просмотр.");
                    }
                    ui.add_enabled_ui(current.active, |ui| {
                        parameters::show(ui, form, catalog, project)
                    })
                    .inner
                })
                .inner
        };
        if compact {
            if self.focus_search {
                self.workspace = Workspace::Files;
            }
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.workspace, Workspace::Files, "Файлы");
                ui.selectable_value(&mut self.workspace, Workspace::Preview, "Просмотр");
                ui.selectable_value(&mut self.workspace, Workspace::Parameters, "Параметры");
            });
            ui.separator();
            match self.workspace {
                Workspace::Files => return self.tree(ui, project, version, form),
                Workspace::Parameters => return fields(ui, form),
                Workspace::Preview => {}
            }
        } else {
            let side = egui::Frame::new()
                .fill(ui.visuals().panel_fill)
                .inner_margin(12);
            Panel::left("tree")
                .default_size(270.)
                .size_range(200.0..=width * 0.34)
                .resizable(true)
                .frame(side)
                .show(ui, |ui| action = self.tree(ui, project, version, form));
            Panel::right("parameters")
                .default_size(320.)
                .size_range(250.0..=width * 0.39)
                .resizable(true)
                .frame(side)
                .show(ui, |ui| action = fields(ui, form).or(action.take()));
        }

        egui::CentralPanel::no_frame()
            .frame(theme::surface(ui))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut self.tab, Tab::Xml, "XML");
                    ui.selectable_value(&mut self.tab, Tab::Sql, "SQL");
                    ui.selectable_value(&mut self.tab, Tab::Current, "ChangeLog");
                    ui.selectable_value(&mut self.tab, Tab::History, "Журнал");
                });
                ui.add_space(4.);
                match self.tab {
                    Tab::Xml if current.active => {
                        let label = if form.manual {
                            "Вернуться к форме"
                        } else {
                            "Редактировать XML"
                        };
                        if ui.button(label).clicked() {
                            action = Some(Action::Manual);
                        }
                    }
                    Tab::Sql if !self.sql_path.is_empty() => {
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&self.sql_path).strong()).truncate(),
                            )
                            .on_hover_text(&self.sql_path);
                            if ui.button("Копировать SQL").clicked() {
                                ui.ctx().copy_text(self.sql_text.clone());
                            }
                        });
                    }
                    _ => {}
                }
                theme::card(ui).show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    match self.tab {
                        Tab::Xml if form.manual => {
                            ScrollArea::both().id_salt("manual_xml").show(ui, |ui| {
                                ui.add(
                                    TextEdit::multiline(&mut form.xml)
                                        .code_editor()
                                        .frame(egui::Frame::NONE)
                                        .desired_width(ui.available_width())
                                        .desired_rows(8),
                                );
                            });
                        }
                        Tab::Xml if self.preview.is_empty() => {
                            ui.weak("Отметьте SQL-файлы, чтобы увидеть XML.");
                        }
                        Tab::Xml => xml::show(ui, &self.preview, &self.preview_lines),
                        Tab::Sql if self.sql_path.is_empty() => {
                            ui.weak("Откройте SQL-файл из списка.");
                        }
                        Tab::Sql => sql::show(ui, &self.sql_text, &self.sql_lines),
                        Tab::Current => {
                            ScrollArea::both().id_salt("changelog").show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(&current.source).monospace())
                                        .extend()
                                        .selectable(true),
                                );
                            });
                        }
                        Tab::History => {
                            ScrollArea::vertical().id_salt("history").show(ui, |ui| {
                                if catalog.history.is_empty() {
                                    ui.weak("Журнал пока пуст.");
                                }
                                for message in &catalog.history {
                                    ui.label(message);
                                }
                            });
                        }
                    }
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
        feedback: Feedback<'_>,
    ) -> Option<Action> {
        let mut action = None;
        egui::Window::new("Настройки")
            .open(&mut self.settings)
            .default_width(540.)
            .show(ctx, |ui| {
                feedback.show(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Тема");
                    for (value, label) in theme::CHOICES {
                        ui.selectable_value(&mut prefs.theme, value, label);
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
                }
                ui.small("Параметры формы сохраняются для каждого проекта автоматически.");
            });
        action
    }
}

fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(index, _)| index + 1))
        .collect()
}
