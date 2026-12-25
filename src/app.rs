//! Owns the file picker state and drives background directory reads.

use std::{
    io,
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
};

use eframe::egui;

use crate::{filesystem, ui};

pub(crate) struct FilePicker {
    directory: Option<filesystem::Directory>,
    address: String,
    selected_file: Option<PathBuf>,
    load: LoadState,
}

enum LoadState {
    Idle,
    Loading {
        path: PathBuf,
        result: mpsc::Receiver<io::Result<filesystem::Directory>>,
        // The worker holds a weak reference so dropping the request cancels its scan.
        _active: Arc<()>,
    },
    Failed {
        path: PathBuf,
        message: String,
    },
}

impl FilePicker {
    pub(crate) fn new(ctx: &egui::Context) -> Self {
        let mut picker = Self {
            directory: None,
            address: ".".to_owned(),
            selected_file: None,
            load: LoadState::Idle,
        };
        picker.open(PathBuf::from("."), ctx);
        picker
    }

    fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        if matches!(self.load, LoadState::Loading { .. }) {
            return;
        }
        let (sender, result) = mpsc::channel();
        let target = path.clone();
        let ctx = ctx.clone();
        let active = Arc::new(());
        let request = Arc::downgrade(&active);
        let worker = thread::Builder::new()
            .name("directory-reader".to_owned())
            .spawn(move || {
                let directory = filesystem::read_directory(&target, || request.strong_count() == 0);
                // A cancelled request drops its receiver and needs no repaint.
                if sender.send(directory).is_ok() {
                    ctx.request_repaint();
                }
            });
        self.load = match worker {
            Ok(_) => LoadState::Loading {
                path,
                result,
                _active: active,
            },
            Err(error) => LoadState::Failed {
                path,
                message: format!("Не удалось запустить чтение папки: {error}"),
            },
        };
    }

    fn poll_directory(&mut self) {
        let LoadState::Loading { path, result, .. } = &self.load else {
            return;
        };
        match result.try_recv() {
            Ok(Ok(directory)) => {
                self.address = ui::display_path(&directory.path).into_owned();
                self.selected_file = None;
                self.directory = Some(directory);
                self.load = LoadState::Idle;
            }
            Ok(Err(error)) => {
                self.load = LoadState::Failed {
                    path: path.clone(),
                    message: error.to_string(),
                };
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.load = LoadState::Failed {
                    path: path.clone(),
                    message: "Чтение папки прервалось".to_owned(),
                };
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

impl eframe::App for FilePicker {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let status = match &self.load {
            LoadState::Idle => ui::Status::Idle,
            LoadState::Loading { path, .. } => ui::Status::Loading(path),
            LoadState::Failed { path, message } => ui::Status::Failed(path, message),
        };
        let action = egui::CentralPanel::default_margins()
            .show(ui, |ui| {
                ui::show(
                    ui,
                    &mut self.address,
                    self.directory.as_ref(),
                    self.selected_file.as_deref(),
                    status,
                )
            })
            .inner;
        let Some(action) = action else {
            return;
        };
        match action {
            ui::Action::Open(path) => self.open(path, ui.ctx()),
            ui::Action::Cancel => self.load = LoadState::Idle,
            ui::Action::Select(path) => self.selected_file = Some(path),
            ui::Action::CopyPath => {
                if let Some(path) = self
                    .selected_file
                    .as_deref()
                    .filter(|path| path.to_str().is_some())
                {
                    ui.ctx().copy_text(ui::display_path(path).into_owned());
                }
            }
        }
        ui.ctx().request_repaint();
    }

    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_directory();
    }
}
