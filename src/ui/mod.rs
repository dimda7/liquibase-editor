//! Draws the file picker and translates widget input into actions.

use std::path::{Path, PathBuf};

use eframe::egui;

use crate::filesystem::{Directory, EntryKind};

mod path;
pub(crate) use path::display_path;

pub(crate) enum Action {
    Open(PathBuf),
    Cancel,
    Select(PathBuf),
    CopyPath,
}

pub(crate) enum Status<'a> {
    Idle,
    Loading(&'a Path),
    Failed(&'a Path, &'a str),
}

pub(crate) fn show(
    ui: &mut egui::Ui,
    address: &mut String,
    directory: Option<&Directory>,
    selected: Option<&Path>,
    status: Status<'_>,
) -> Option<Action> {
    let mut action = None;
    let loading = matches!(status, Status::Loading(_));
    ui.add_enabled_ui(!loading, |ui| {
        ui.horizontal_wrapped(|ui| {
            let parent = directory.and_then(|directory| directory.path.parent());
            if ui
                .add_enabled(parent.is_some(), egui::Button::new("Вверх"))
                .clicked()
            {
                action = parent.map(|path| Action::Open(path.to_path_buf()));
            }
            let label = ui.label("Путь к папке");
            let response = ui
                .add(
                    egui::TextEdit::singleline(address)
                        .id_salt("directory_address")
                        .desired_width((ui.available_width() - 90.0).max(100.0)),
                )
                .labelled_by(label.id);
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let go = ui
                .add_enabled(!address.is_empty(), egui::Button::new("Перейти"))
                .clicked();
            if go || (enter && !address.is_empty()) {
                let target = match directory {
                    Some(directory) if display_path(&directory.path) == address.as_str() => {
                        directory.path.clone()
                    }
                    Some(directory) => directory.path.join(address.as_str()),
                    None => PathBuf::from(address.as_str()),
                };
                action = Some(Action::Open(target));
            }
        });
    });

    match status {
        Status::Idle => {}
        Status::Loading(path) => {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Чтение папки {}…", display_path(path)));
                if ui.button("Отменить").clicked() {
                    action = Some(Action::Cancel);
                }
            });
        }
        Status::Failed(path, message) => {
            ui.label(format!(
                "Не удалось открыть {}: {message}",
                display_path(path)
            ));
            if ui.button("Повторить").clicked() {
                action = Some(Action::Open(path.to_path_buf()));
            }
        }
    }

    if let Some(path) = selected {
        ui.horizontal_wrapped(|ui| {
            ui.label("Выбранный файл");
            if ui
                .add_enabled(
                    path.to_str().is_some(),
                    egui::Button::new("Копировать путь"),
                )
                .on_disabled_hover_text("В пути есть символы, которые нельзя скопировать как текст")
                .clicked()
            {
                action = Some(Action::CopyPath);
            }
        });
        let text = display_path(path);
        ui.add(egui::Label::new(text.as_ref()).truncate())
            .on_hover_text(text.as_ref());
    }

    ui.separator();
    ui.add_enabled_ui(!loading, |ui| {
        if let Some(entry_action) =
            directory.and_then(|directory| show_directory(ui, directory, selected))
        {
            action = Some(entry_action);
        }
    });
    action
}

fn show_directory(
    ui: &mut egui::Ui,
    directory: &Directory,
    selected: Option<&Path>,
) -> Option<Action> {
    if directory.entries.is_empty() {
        ui.label("В папке нет файлов и подпапок.");
        return None;
    }

    let mut action = None;
    let row_height = ui.spacing().interact_size.y;
    egui::ScrollArea::vertical()
        .id_salt(&directory.path)
        .show_rows(ui, row_height, directory.entries.len(), |ui, rows| {
            for entry in &directory.entries[rows] {
                ui.push_id(&entry.path, |ui| {
                    let kind = match entry.kind {
                        EntryKind::Folder => "Папка",
                        EntryKind::File => "Файл",
                        EntryKind::Unavailable(_) => "Недоступно",
                    };
                    let name = entry.name.to_string_lossy();
                    let label = format!("{kind}  ·  {}", name.replace('\n', "\\n"));
                    let is_selected = selected == Some(entry.path.as_path());
                    let button = egui::Button::selectable(is_selected, label).truncate();
                    let response = ui
                        .add_enabled_ui(!matches!(entry.kind, EntryKind::Unavailable(_)), |ui| {
                            ui.add_sized([ui.available_width(), row_height], button)
                        })
                        .inner;
                    if let EntryKind::Unavailable(error) = &entry.kind {
                        response.on_disabled_hover_text(error.to_string());
                    } else if response.on_hover_text(name.as_ref()).clicked() {
                        action = Some(match entry.kind {
                            EntryKind::Folder => Action::Open(entry.path.clone()),
                            _ => Action::Select(entry.path.clone()),
                        });
                    }
                });
            }
        });
    action
}
