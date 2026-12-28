//! Application state, action routing and asynchronous persistence.
mod liquibase;

use crate::{
    changelog::Form,
    filesystem::Directory,
    project::{Project, is_master},
    storage::{Catalog, Preferences},
    ui::{self, Action, browser},
    worker::{self, Job, Reply, SaveMode},
};
use eframe::egui::{self, Key, Modifiers, ViewportCommand};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

struct Browser {
    rollback: Option<String>,
    directory: Option<Directory>,
    path: PathBuf,
    address: String,
    token: Option<Arc<()>>,
    error: String,
}
enum Confirm {
    Duplicates(Vec<String>),
    Undo,
    Discard(Box<Form>),
}
pub(crate) struct Editor {
    jobs: Option<mpsc::Sender<Job>>,
    replies: Option<mpsc::Receiver<Reply>>,
    prefs: Preferences,
    catalog: Catalog,
    project: Option<Arc<Project>>,
    version: String,
    form: Form,
    previous_form: Form,
    view: ui::View,
    browser: Option<Browser>,
    confirm: Option<Confirm>,
    busy: bool,
    ready: bool,
    message: String,
    error: String,
    autosave_error: String,
    save_due: Option<Instant>,
    closing: bool,
    commands: liquibase::Commands,
    stopped: bool,
}

impl Editor {
    pub fn new(ctx: &egui::Context) -> Self {
        ui::theme::install(ctx);
        let (jobs, replies, error) = match worker::start(ctx.clone()) {
            Ok((jobs, replies)) => (Some(jobs), Some(replies), String::new()),
            Err(error) => (None, None, error),
        };
        Self {
            jobs,
            replies,
            error,
            prefs: Preferences::default(),
            catalog: Catalog::default(),
            project: None,
            version: String::new(),
            form: Form::default(),
            previous_form: Form::default(),
            view: ui::View::default(),
            browser: None,
            confirm: None,
            busy: false,
            ready: false,
            message: String::new(),
            autosave_error: String::new(),
            save_due: None,
            closing: false,
            commands: liquibase::Commands::default(),
            stopped: false,
        }
    }

    fn send(&mut self, job: Job) {
        if self.jobs.as_ref().is_none_or(|tx| tx.send(job).is_err()) {
            self.busy = false;
            self.commands.disconnected();
            self.closing = false;
            self.message.clear();
            self.error = "Фоновая задача остановлена. Перезапустите программу.".into();
        }
    }
    fn save(&mut self, mode: SaveMode) {
        if self.ready && (!self.closing || matches!(mode, SaveMode::Exit)) {
            let editable = self
                .project
                .as_ref()
                .is_some_and(|p| p.version(&self.version).is_ok_and(|v| v.active));
            let version = if editable {
                self.version.clone()
            } else {
                String::new()
            };
            if !matches!(mode, SaveMode::Auto) {
                self.busy = true;
                self.message.clear();
                self.error.clear();
            }
            self.send(Job::Save(
                self.prefs.clone(),
                version,
                Box::new(self.form.clone()),
                mode,
            ));
            self.save_due = None;
        }
    }
    fn run(&mut self, job: Job) {
        self.save(SaveMode::Auto);
        self.busy = true;
        self.message.clear();
        self.error.clear();
        self.send(job);
    }
    fn browse(&mut self, path: PathBuf) {
        if let Some(browser) = &mut self.browser {
            let token = Arc::new(());
            browser.token = Some(token.clone());
            browser.path = path.clone();
            browser.error.clear();
            let master_only = browser.rollback.is_none();
            self.send(Job::Browse(path, token, master_only))
        }
    }
    fn changed(&mut self) {
        self.previous_form.clone_from(&self.form);
        if let Some(p) = &self.project
            && let Ok(v) = p.version(&self.version)
        {
            self.view
                .set_preview(self.form.generate(&self.version, &p.ids, &v.indent));
        }
        self.save_due = Some(Instant::now() + Duration::from_millis(300));
    }

    fn show_status(&self, ui: &mut egui::Ui) {
        ui::Feedback {
            error: &self.error,
            message: if self.busy { "" } else { &self.message },
            autosave_error: &self.autosave_error,
        }
        .show(ui);
    }

    fn receive(&mut self, ctx: &egui::Context, reply: Reply) {
        match reply {
            Reply::Ready(prefs, catalog) => {
                self.ready = true;
                let request = self.commands.initialize();
                self.send(Job::Liquibase(Box::new(request)));
                self.prefs = prefs;
                self.catalog = catalog;
                ui::theme::select(ctx, self.prefs.theme);
                let p = &self.prefs;
                if p.width > 0. && p.height > 0. {
                    ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(
                        p.width, p.height,
                    )));
                    if p.positioned {
                        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(p.x, p.y)))
                    }
                }
                let path = std::env::args_os()
                    .nth(1)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.prefs.last.clone().into());
                if !path.as_os_str().is_empty() {
                    self.run(Job::Open(path, String::new()))
                }
            }
            Reply::Loaded(project, version, form, catalog, message) => {
                self.busy = false;
                self.prefs.last = project.key();
                self.view.address = ui::display_path(&project.master).into_owned();
                if let Some(request) = self.commands.project(Some(&project.master)) {
                    self.send(Job::Liquibase(Box::new(request)));
                }
                self.project = Some(project);
                self.version = version;
                self.catalog = catalog;
                self.view.reset_preview();
                if let Some(form) = form {
                    self.form = *form;
                }
                self.message = message;
                self.changed();
            }
            Reply::Directory(token, result) => {
                if let Some(b) = &mut self.browser
                    && b.token
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, &token))
                {
                    b.token = None;
                    match result {
                        Ok(dir) => {
                            b.address = ui::display_path(&dir.path).into_owned();
                            b.directory = Some(dir)
                        }
                        Err(e) => b.error = e,
                    }
                }
            }
            Reply::Preview(path, result) => {
                if path == self.view.sql_path {
                    self.view.set_sql(result.unwrap_or_else(|e| e))
                }
            }
            Reply::Catalog(catalog) => {
                self.catalog = catalog;
                self.busy = false;
                self.view.clear_catalog_input();
                self.message = "Всё сохранено.".into();
            }
            Reply::Confirm(files) => {
                self.busy = false;
                self.confirm = Some(Confirm::Duplicates(files))
            }
            Reply::Failed(e) => {
                self.busy = false;
                self.error = e;
            }
            Reply::Saved(mode, result) => {
                self.autosave_error.clear();
                if !matches!(mode, SaveMode::Auto) {
                    self.busy = false;
                }
                match (mode, result) {
                    (SaveMode::Auto, Err(error)) => {
                        self.autosave_error =
                            format!("Не удалось автоматически сохранить данные. {error}");
                    }
                    (_, Err(error)) => {
                        self.closing = false;
                        self.error = format!("Не удалось сохранить данные проекта. {error}");
                    }
                    (SaveMode::Explicit, Ok(())) => {
                        self.message = "Всё сохранено.".into();
                    }
                    (SaveMode::CloseProject, Ok(())) => {
                        self.prefs.last.clear();
                        self.project = None;
                        if let Some(request) = self.commands.project(None) {
                            self.send(Job::Liquibase(Box::new(request)));
                        }
                        self.version.clear();
                        self.form = Form::default();
                        self.previous_form = Form::default();
                        self.view = ui::View::default();
                        self.catalog.history.clear();
                        self.catalog.backups.clear();
                        self.message = "Данные сохранены. Проект закрыт.".into();
                    }
                    (SaveMode::Exit, Ok(())) => {
                        self.busy = true;
                        self.send(Job::Stop);
                    }
                    (SaveMode::Auto, Ok(())) => {}
                }
            }
            Reply::Liquibase(event) => self.commands.receive(event),
            Reply::Stopped => {
                self.stopped = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn action(&mut self, action: Action) {
        match action {
            Action::Open(path) => {
                self.view.address = ui::display_path(&path).into_owned();
                self.run(Job::Open(path, String::new()));
            }
            Action::Browse(rollback) => {
                let path = self
                    .project
                    .as_ref()
                    .map_or_else(|| PathBuf::from("."), |p| p.root().to_owned());
                self.browser = Some(Browser {
                    rollback,
                    directory: None,
                    path: path.clone(),
                    address: ui::display_path(&path).into_owned(),
                    token: None,
                    error: String::new(),
                });
                self.browse(path);
            }
            Action::List(index, old, new) => {
                self.run(Job::List(self.prefs.last.clone(), index, old, new))
            }
            other => {
                let Some(project) = self.project.clone() else {
                    return;
                };
                match other {
                    Action::SaveProject => self.save(SaveMode::Explicit),
                    Action::CloseProject => self.save(SaveMode::CloseProject),
                    Action::Version(version) => {
                        if project.version(&version).is_ok_and(|v| !v.active) {
                            self.save(SaveMode::Auto);
                            self.version = version;
                            self.form = Form::default();
                            self.changed();
                        } else {
                            self.run(Job::Open(project.master.clone(), version))
                        }
                    }
                    Action::Refresh => self.run(Job::Refresh(project, self.version.clone())),
                    Action::Preview(path) => {
                        self.view.select_sql(path.clone());
                        self.send(Job::Preview(project, path));
                    }
                    Action::Apply => self.run(Job::Apply(
                        project,
                        self.version.clone(),
                        Box::new(self.form.clone()),
                        false,
                    )),
                    Action::Undo => self.confirm = Some(Confirm::Undo),
                    Action::Clear => {
                        let cleared = Form {
                            author: self.form.author.clone(),
                            prefix: self.form.prefix.clone(),
                            context: self.form.context.clone(),
                            flags: self.form.flags.clone(),
                            ..Default::default()
                        };
                        if self.form.manual {
                            self.confirm = Some(Confirm::Discard(Box::new(cleared)));
                        } else {
                            self.form = cleared;
                        }
                    }
                    Action::Manual => {
                        if self.form.manual {
                            let mut next = self.form.clone();
                            next.manual = false;
                            next.xml.clear();
                            self.confirm = Some(Confirm::Discard(Box::new(next)));
                        } else {
                            self.form.xml = self.view.preview.clone();
                            self.form.manual = true;
                        }
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    fn browser(&mut self, ctx: &egui::Context) {
        let Some(b) = &mut self.browser else { return };
        let status = if b.token.is_some() {
            browser::Status::Loading(&b.path)
        } else if !b.error.is_empty() {
            browser::Status::Failed(&b.path, &b.error)
        } else {
            browser::Status::Idle
        };
        let mut open = true;
        let mut action = None;
        let title = if b.rollback.is_some() {
            "Выберите SQL отката"
        } else {
            "Выберите master.xml"
        };
        egui::Window::new(title)
            .open(&mut open)
            .default_size([700., 460.])
            .show(ctx, |ui| {
                action = browser::show(ui, &mut b.address, b.directory.as_ref(), status);
            });
        if !open || ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.browser = None;
            return;
        }
        match action {
            Some(browser::Action::Open(path)) if b.rollback.is_none() && is_master(&path) => {
                self.browser = None;
                self.action(Action::Open(path));
            }
            Some(browser::Action::Open(path)) => self.browse(path),
            Some(browser::Action::Cancel) => b.token = None,
            Some(browser::Action::Select(path)) => {
                if let Some(target) = &b.rollback
                    && let Some(project) = &self.project
                {
                    let Ok(name) = path.strip_prefix(project.root()) else {
                        b.error = "Выберите SQL внутри проекта".into();
                        return;
                    };
                    let name = name.to_string_lossy().replace('\\', "/");
                    if !project.files.contains(&name) {
                        b.error = "Выберите SQL внутри проекта".into();
                        return;
                    }
                    if let Some(item) = self.form.items.iter_mut().find(|i| &i.path == target) {
                        item.rollback = name.clone();
                        item.rollback_search = name;
                    }
                    self.browser = None;
                } else if is_master(&path) {
                    self.browser = None;
                    self.action(Action::Open(path))
                } else {
                    b.error = "Выберите master.xml проекта Liquibase".into()
                }
            }
            None => {}
        }
    }

    fn confirm(&mut self, ctx: &egui::Context) {
        let Some(confirm) = &self.confirm else { return };
        let mut accepted = false;
        let modal = egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_max_width(520.);
            match confirm {
                Confirm::Duplicates(files) => {
                    ui.heading("Повторно подключить SQL?");
                    egui::ScrollArea::vertical()
                        .max_height(300.)
                        .show(ui, |ui| {
                            for file in files {
                                ui.label(file);
                            }
                        });
                }
                Confirm::Undo => {
                    ui.heading("Отменить последнее добавление в эту версию?");
                }
                Confirm::Discard(_) => {
                    ui.heading("Заменить ручные правки XML данными формы?");
                }
            }
            ui.horizontal(|ui| {
                accepted = ui.button("Да, продолжить").clicked();
                if ui.button("Отмена").clicked() {
                    ui.close()
                }
            });
        });
        if accepted {
            if let (Some(confirm), Some(p)) = (self.confirm.take(), self.project.clone()) {
                match confirm {
                    Confirm::Duplicates(_) => self.run(Job::Apply(
                        p,
                        self.version.clone(),
                        Box::new(self.form.clone()),
                        true,
                    )),
                    Confirm::Undo => self.run(Job::Undo(p, self.version.clone())),
                    Confirm::Discard(next) => {
                        self.form = *next;
                        self.changed();
                    }
                }
            }
        } else if modal.should_close() {
            self.confirm = None
        }
    }
}

impl eframe::App for Editor {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        while let Some(rx) = &self.replies {
            match rx.try_recv() {
                Ok(reply) => self.receive(ctx, reply),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.replies = None;
                    self.commands.disconnected();
                    self.busy = false;
                    if self.error.is_empty() && !self.stopped {
                        self.error = "Фоновая задача остановлена".into()
                    }
                    break;
                }
            }
        }
        if ctx.input(|i| i.viewport().close_requested())
            && self.ready
            && !self.stopped
            && self.replies.is_some()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.closing = !self.commands.request_close();
        }
        if self.closing && !self.busy && !self.stopped && self.replies.is_some() {
            self.save(SaveMode::Exit);
        }
        if let Some(due) = self.save_due
            && !self.busy
            && !self.closing
        {
            if due <= Instant::now() {
                self.save(SaveMode::Auto)
            } else {
                ctx.request_repaint_after(due.saturating_duration_since(Instant::now()))
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let old_prefs = self.prefs.clone();
        if self.ready {
            ctx.input(|i| {
                let viewport = i.viewport();
                if viewport.maximized != Some(true) && viewport.minimized != Some(true) {
                    if let Some(size) = viewport.inner_rect {
                        self.prefs.width = size.width();
                        self.prefs.height = size.height();
                    }
                    if let Some(rect) = viewport.outer_rect {
                        self.prefs.x = rect.left();
                        self.prefs.y = rect.top();
                        self.prefs.positioned = true;
                    }
                }
            });
        }
        let blocked = self.busy
            || self.closing
            || !self.ready
            || self.confirm.is_some()
            || self.browser.is_some()
            || self.view.settings
            || self.commands.is_open();
        let editor_blocked = blocked || self.commands.running();
        let mut action = None;
        let active = self
            .project
            .as_ref()
            .is_some_and(|p| p.version(&self.version).is_ok_and(|v| v.active));
        if !editor_blocked {
            let shortcut = |key| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, key));
            if shortcut(Key::O) {
                action = Some(Action::Browse(None))
            }
            if self.project.is_some() && shortcut(Key::S) {
                action = Some(Action::SaveProject)
            }
            if shortcut(Key::F) {
                self.view.focus_search = true;
            }
            if active && shortcut(Key::Enter) {
                action = Some(Action::Apply)
            }
            let typing = ctx
                .memory(|m| m.focused())
                .is_some_and(|id| egui::TextEdit::load_state(&ctx, id).is_some());
            if active && !typing && shortcut(Key::Z) {
                action = Some(Action::Undo)
            }
            if ctx.input(|i| i.key_pressed(Key::F5)) {
                action = Some(Action::Refresh)
            }
        }
        egui::Panel::top("header")
            .frame(ui::theme::surface(ui))
            .show(ui, |ui| {
                ui.add_enabled_ui(!editor_blocked, |ui| {
                    action = self
                        .view
                        .header(ui, self.project.as_deref(), &self.version, &self.catalog)
                        .or(action.take());
                });
                self.commands.menu(ui, !blocked);
                if self.project.is_none() {
                    self.show_status(ui);
                    if !self.error.is_empty()
                        && !self.ready
                        && ui.button("Повторить запуск").clicked()
                    {
                        *self = Self::new(&ctx);
                    }
                }
            });
        if let Some(project) = &self.project {
            egui::Panel::bottom("footer")
                .frame(ui::theme::surface(ui))
                .show(ui, |ui| {
                    self.show_status(ui);
                    action = self
                        .view
                        .footer(ui, active, editor_blocked, self.busy, &self.form)
                        .or(action.take());
                });
            ui.add_enabled_ui(!editor_blocked, |ui| {
                action = self
                    .view
                    .editor(ui, project, &self.version, &mut self.form, &self.catalog)
                    .or(action.take());
            });
        } else {
            action = self
                .view
                .welcome(
                    ui,
                    !editor_blocked,
                    self.busy || !self.ready && self.error.is_empty(),
                )
                .or(action.take());
        }
        if self.view.settings {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.view.settings = false;
            }
            if !self.busy && self.confirm.is_none() {
                action = self
                    .view
                    .settings(
                        &ctx,
                        &mut self.prefs,
                        active.then_some(&mut self.form),
                        &self.catalog,
                        ui::Feedback {
                            error: &self.error,
                            message: &self.message,
                            autosave_error: &self.autosave_error,
                        },
                    )
                    .or(action)
            }
        }
        self.browser(&ctx);
        if let Some(action) = action {
            self.action(action);
            ctx.request_repaint();
        }
        if self.previous_form != self.form {
            self.message.clear();
            if self.previous_form.manual
                && self.form.manual
                && self.previous_form.xml == self.form.xml
                && self.confirm.is_none()
            {
                let mut next = std::mem::replace(&mut self.form, self.previous_form.clone());
                next.manual = false;
                next.xml.clear();
                self.confirm = Some(Confirm::Discard(Box::new(next)));
            } else {
                self.changed()
            }
            ctx.request_repaint();
        }
        self.confirm(&ctx);
        if !self.closing
            && let Some(request) = self.commands.window(&ctx)
        {
            self.send(Job::Liquibase(Box::new(request)));
            ctx.request_repaint();
        }
        if self.prefs.theme != old_prefs.theme {
            ui::theme::select(&ctx, self.prefs.theme)
        }
        if self.ready && (old_prefs != self.prefs || self.save_due.is_some()) {
            if self.prefs != old_prefs {
                self.save_due = Some(Instant::now() + Duration::from_millis(300))
            }
            ctx.request_repaint_after(Duration::from_millis(320));
        }
    }
}
