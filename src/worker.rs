//! Serializes filesystem and database operations away from the event loop.
use crate::{
    changelog::Form,
    filesystem::{self, EntryKind},
    liquibase,
    project::{Project, Result, is_master, read},
    storage::{Catalog, Preferences, Storage},
};
use eframe::egui;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
};

#[derive(Clone, Copy)]
pub(crate) enum SaveMode {
    Auto,
    Explicit,
    CloseProject,
    Exit,
}

pub(crate) enum Job {
    Open(PathBuf, String),
    Refresh(Arc<Project>, String),
    Browse(PathBuf, Arc<()>, bool),
    Preview(Arc<Project>, String),
    Save(Preferences, String, Box<Form>, SaveMode),
    Apply(Arc<Project>, String, Box<Form>, bool),
    Undo(Arc<Project>, String),
    List(String, usize, String, String),
    Liquibase(Box<liquibase::Request>),
    Stop,
}
pub(crate) enum Reply {
    Ready(Preferences, Catalog),
    Loaded(Arc<Project>, String, Option<Box<Form>>, Catalog, String),
    Directory(Arc<()>, Result<filesystem::Directory>),
    Preview(String, Result<String>),
    Catalog(Catalog),
    Confirm(Vec<String>),
    Saved(SaveMode, Result<()>),
    Failed(String),
    Liquibase(liquibase::Event),
    Stopped,
}

pub(crate) fn start(ctx: egui::Context) -> Result<(mpsc::Sender<Job>, mpsc::Receiver<Reply>)> {
    let (send, requests) = mpsc::channel();
    let (responses, receive) = mpsc::channel();
    thread::Builder::new()
        .name("editor-storage".into())
        .spawn(move || {
            let publish = move |reply| {
                let ok = responses.send(reply).is_ok();
                ctx.request_repaint();
                ok
            };
            let init = || -> Result<_> {
                let path = std::env::current_exe()
                    .map_err(|e| e.to_string())?
                    .with_file_name("liquibase-editor.db");
                let db = Storage::open(&path)?;
                let prefs = db.preferences()?;
                let catalog = db.catalog(&prefs.last)?;
                publish(Reply::Ready(prefs, catalog));
                Ok(db)
            };
            let mut db = match init() {
                Ok(db) => db,
                Err(e) => {
                    publish(Reply::Failed(e));
                    return;
                }
            };
            let mut liquibase = liquibase::Service::default();
            while let Ok(job) = requests.recv() {
                if matches!(job, Job::Stop) {
                    publish(Reply::Stopped);
                    break;
                }
                if let Job::Liquibase(request) = job {
                    let publish = publish.clone();
                    liquibase.handle(&mut db, *request, move |event| {
                        publish(Reply::Liquibase(event));
                    });
                    continue;
                }
                if !publish(process(&mut db, job).unwrap_or_else(Reply::Failed)) {
                    break;
                }
            }
        })
        .map_err(|e| format!("Запуск фоновой задачи — {e}"))?;
    Ok((send, receive))
}

fn process(db: &mut Storage, job: Job) -> Result<Reply> {
    let (project, version, form, message) = match job {
        Job::Open(path, requested) => {
            let project = Project::load(&path)?;
            let previous = db.register(&project)?;
            let version = if requested.is_empty() {
                previous
            } else {
                requested
            };
            let version = project
                .version(&version)
                .ok()
                .filter(|v| v.active)
                .or_else(|| project.versions.iter().rev().find(|v| v.active))
                .ok_or("Нет активной версии")?
                .name
                .clone();
            let form = db.form(&project.key(), &version)?;
            (
                project,
                version,
                Some(Box::new(form)),
                "Проект открыт".to_owned(),
            )
        }
        Job::Browse(path, token, master_only) => {
            let result = filesystem::read_directory(&path, || Arc::strong_count(&token) == 1)
                .map(|mut directory| {
                    if master_only {
                        directory.entries.retain(|entry| {
                            matches!(entry.kind, EntryKind::Folder) || is_master(&entry.path)
                        });
                    }
                    directory
                })
                .map_err(|e| e.to_string());
            return Ok(Reply::Directory(token, result));
        }
        Job::Preview(project, name) => {
            let text = if project.files.contains(&name) {
                read(&project.root().join(&name))
            } else {
                Err("Файл не найден".into())
            };
            return Ok(Reply::Preview(name, text));
        }
        Job::Refresh(project, version) => {
            let fresh = Project::load(&project.master)?;
            fresh.version(&version)?;
            (fresh, version, None, "Данные обновлены".into())
        }
        Job::Save(mut prefs, version, form, mode) => {
            let project = prefs.last.clone();
            if matches!(mode, SaveMode::CloseProject) {
                prefs.last.clear();
            }
            return Ok(Reply::Saved(
                mode,
                db.save(&prefs, &project, &version, &form),
            ));
        }
        Job::List(key, index, old, new) => {
            db.update_list(index, &old, &new)?;
            return Ok(Reply::Catalog(db.catalog(&key)?));
        }
        Job::Apply(project, version, form, confirmed) => {
            project.verify()?;
            let edit = project.prepare(&version, &form)?;
            if !confirmed && !edit.duplicates.is_empty() {
                return Ok(Reply::Confirm(edit.duplicates));
            }
            db.remember_form(&form)?;
            let message = format!("Добавлены {} в {}", edit.ids.join(", "), version);
            db.write(&project, &version, &edit.text, &message)?;
            let fresh = Project::load(&project.master)
                .map_err(|error| format!("XML сохранён, но проект не обновился. {error}"))?;
            let mut next = *form;
            next.items.clear();
            next.xml.clear();
            next.manual = false;
            next.number.clear();
            next.labels.clear();
            next.comment.clear();
            (
                fresh,
                version,
                Some(Box::new(next)),
                format!("Всё сохранено. {message}"),
            )
        }
        Job::Undo(project, version) => {
            db.undo(&project, &version)?;
            (
                Project::load(&project.master)?,
                version,
                None,
                "Всё сохранено. Добавление отменено.".into(),
            )
        }
        Job::Stop | Job::Liquibase(_) => unreachable!("job is handled by receiver"),
    };
    let catalog = db.catalog(&project.key())?;
    Ok(Reply::Loaded(project, version, form, catalog, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changelog::Item;
    use std::fs;

    #[test]
    fn confirms_existing_scripts_and_round_trips_version() {
        let root = std::env::temp_dir().join(format!("editor-{}-workflow", std::process::id()));
        fs::create_dir(&root).unwrap();
        let master = root.join("master.xml");
        fs::write(
            &master,
            r#"<databaseChangeLog>
            <!-- <include file="old.xml" relativeToChangelogFile="true"/> -->
            <include file="active.xml" relativeToChangelogFile="true"/>
        </databaseChangeLog>"#,
        )
        .unwrap();
        fs::write(root.join("old.xml"), "<databaseChangeLog/>").unwrap();
        fs::write(
            root.join("active.xml"),
            r#"<databaseChangeLog>
            <changeSet id="GROM-1" author="Author" context="grom" labels="GROM-1">
                <sqlFile path="sample.sql" relativeToChangelogFile="true"/>
            </changeSet>
        </databaseChangeLog>"#,
        )
        .unwrap();
        fs::write(root.join("sample.sql"), "select 1;").unwrap();
        let alternate = root.join("alternate.xml");
        fs::copy(&master, &alternate).unwrap();
        assert_eq!(
            Project::load(&alternate).unwrap_err(),
            "Выберите master.xml проекта Liquibase"
        );
        exercise(&master, "sample.sql");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn closes_project_and_keeps_its_latest_draft() {
        let mut db = Storage::open(std::path::Path::new(":memory:")).unwrap();
        let prefs = Preferences {
            last: "/project/master.xml".into(),
            ..Default::default()
        };
        let version = "version.xml".to_owned();
        let mut form = Form {
            number: "12".into(),
            ..Default::default()
        };
        assert!(matches!(
            process(
                &mut db,
                Job::Save(
                    prefs.clone(),
                    version.clone(),
                    Box::new(form.clone()),
                    SaveMode::Explicit,
                ),
            )
            .unwrap(),
            Reply::Saved(SaveMode::Explicit, Ok(()))
        ));
        assert_eq!(db.preferences().unwrap().last, prefs.last);
        assert_eq!(db.form(&prefs.last, &version).unwrap(), form);

        form.number = "13".into();
        assert!(matches!(
            process(
                &mut db,
                Job::Save(
                    prefs.clone(),
                    version.clone(),
                    Box::new(form.clone()),
                    SaveMode::CloseProject,
                ),
            )
            .unwrap(),
            Reply::Saved(SaveMode::CloseProject, Ok(()))
        ));
        assert!(db.preferences().unwrap().last.is_empty());
        assert_eq!(db.form(&prefs.last, &version).unwrap(), form);
    }

    fn exercise(master: &std::path::Path, sql: &str) {
        let mut db = Storage::open(std::path::Path::new(":memory:")).unwrap();
        let Reply::Loaded(project, version, _, catalog, _) =
            process(&mut db, Job::Open(master.into(), String::new())).unwrap()
        else {
            panic!("expected loaded project")
        };
        assert!(!catalog.lists[0].is_empty());
        let original = project.version(&version).unwrap().source.clone();
        let mut form = Form {
            author: "Tester".into(),
            number: "999999".into(),
            items: vec![Item {
                path: sql.into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut view = crate::ui::View::default();
        for width in [1200., 620.] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 670.),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default_margins().show(ui, |ui| {
                    view.header(ui, Some(&project), &version, &catalog);
                    view.editor(ui, &project, &version, &mut form, &catalog);
                });
            });
            output.textures_delta.clear();
            assert!(!output.shapes.is_empty());
        }
        let job = |confirmed| {
            Job::Apply(
                project.clone(),
                version.clone(),
                Box::new(form.clone()),
                confirmed,
            )
        };
        assert!(matches!(
            process(&mut db, job(false)).unwrap(),
            Reply::Confirm(_)
        ));
        project.verify().unwrap();
        let Reply::Loaded(updated, _, _, _, _) = process(&mut db, job(true)).unwrap() else {
            panic!("expected updated project")
        };
        assert!(updated.ids.contains("GROM-999999"));
        let Reply::Loaded(restored, _, _, _, _) =
            process(&mut db, Job::Undo(updated, version.clone())).unwrap()
        else {
            panic!("expected restored project")
        };
        assert_eq!(restored.version(&version).unwrap().source, original);
        project.verify().unwrap();
    }
}
