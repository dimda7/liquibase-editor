//! ChangeSet form and per-file options.

use super::{Action, theme};
use crate::{
    changelog::{Flags, Form},
    project::Project,
    storage::Catalog,
};
use eframe::egui::{self, ComboBox, RichText, TextEdit, Ui};

pub(super) fn field(ui: &mut Ui, label: &str, value: &mut String, choices: &[String], hint: &str) {
    ui.push_id(label, |ui| {
        let label_response = ui.label(RichText::new(label).small().weak());
        ui.horizontal(|ui| {
            let spacing = ui.spacing();
            let choices_width = if choices.is_empty() {
                0.
            } else {
                spacing.icon_width + 2. * spacing.button_padding.x + spacing.item_spacing.x + 18.
            };
            ui.add(
                TextEdit::singleline(value)
                    .hint_text(hint)
                    .desired_width((ui.available_width() - choices_width - 8.).max(40.)),
            )
            .labelled_by(label_response.id);
            if !choices.is_empty() {
                ComboBox::from_id_salt("choices")
                    .width(24.)
                    .selected_text("…")
                    .show_ui(ui, |ui| {
                        for choice in choices {
                            ui.selectable_value(value, choice.clone(), choice);
                        }
                    });
            }
        });
    });
}
pub(super) fn flags(ui: &mut Ui, f: &mut Flags) {
    ui.checkbox(&mut f.on_change, "runOnChange");
    ui.checkbox(&mut f.transaction, "runInTransaction");
    ui.checkbox(&mut f.relative, "relativeToChangelogFile");
    ui.checkbox(&mut f.split, "splitStatements");
    ui.checkbox(&mut f.strip, "stripComments");
}

fn section(ui: &mut Ui, title: &str, open: bool, contents: impl FnOnce(&mut Ui)) {
    theme::card(ui).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        egui::CollapsingHeader::new(RichText::new(title).strong())
            .default_open(open)
            .show_unindented(ui, contents);
    });
}

pub(super) fn show(
    ui: &mut Ui,
    form: &mut Form,
    catalog: &Catalog,
    project: &Project,
) -> Option<Action> {
    let mut action = None;
    ui.heading("Параметры");
    ui.add_space(4.);
    let task = form.task();
    section(ui, "Идентификация", true, |ui| {
        field(
            ui,
            "Автор",
            &mut form.author,
            &catalog.lists[0],
            "Введите автора",
        );
        field(ui, "Префикс", &mut form.prefix, &catalog.lists[2], "GROM");
        field(
            ui,
            "Номер или код",
            &mut form.number,
            &[],
            "6500 или my_test",
        );
    });
    section(ui, "Поведение", false, |ui| {
        flags(ui, &mut form.flags)
    });
    section(ui, "Метаданные", true, |ui| {
        field(ui, "Context", &mut form.context, &catalog.lists[1], "grom");
        field(ui, "Labels", &mut form.labels, &[], &task);
    });
    section(ui, "Комментарий", false, |ui| {
        ui.add(
            TextEdit::multiline(&mut form.comment)
                .hint_text("К изменениям")
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
    });

    ui.add_space(6.);
    ui.strong(format!("Выбранные файлы ({})", form.items.len()));
    if form.items.is_empty() {
        ui.weak("Отметьте SQL-файлы в списке.");
    }
    let ids = form.ids(&project.ids);
    let count = form.items.len();
    let mut reorder = None;
    for (i, item) in form.items.iter_mut().enumerate() {
        ui.push_id(item.path.as_str(), |ui| {
            theme::card(ui).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                if ui.link(&item.path).clicked() {
                    action = Some(Action::Preview(item.path.clone()))
                }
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
                });
                ui.horizontal(|ui| {
                    ui.label("ID");
                    ui.add(
                        TextEdit::singleline(&mut item.id)
                            .hint_text(&ids[i])
                            .desired_width((ui.available_width() - 8.).max(40.)),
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
                let details = egui::CollapsingHeader::new("Параметры файла и rollback")
                    .wrap_mode(egui::TextWrapMode::Wrap)
                    .show_unindented(ui, |ui| {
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
                            if !item.rollback.is_empty() && ui.button("Убрать откат").clicked()
                            {
                                item.rollback.clear();
                                item.rollback_search.clear();
                            }
                        });
                    });
                let header = &details.header_response;
                let scroll_id = header.id.with("scroll_on_open");
                if header.changed() {
                    let open = egui::collapsing_header::CollapsingState::load(ui.ctx(), header.id)
                        .is_some_and(|state| state.is_open());
                    ui.data_mut(|data| data.insert_temp(scroll_id, open));
                }
                // Scroll after the opening animation, when the body has its full height.
                if details.fully_open()
                    && let Some(body) = details.body_response
                    && ui.data_mut(|data| data.remove_temp::<bool>(scroll_id)) == Some(true)
                {
                    ui.scroll_to_rect(header.rect.union(body.rect), None);
                }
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
