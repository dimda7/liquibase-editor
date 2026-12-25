//! Serializes filesystem and database operations away from the event loop.
use crate::{
    changelog::Form,
    filesystem,
    project::{Project, Result, read},
    storage::{Catalog, Preferences, Storage},
};
use eframe::egui;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
};

pub(crate) enum Job {
    Open(PathBuf, String),
    Refresh(Arc<Project>, String),
    Browse(PathBuf, Arc<()>),
    Preview(Arc<Project>, String),
    Save(Preferences, String, Box<Form>),
    Apply(Arc<Project>, String, Box<Form>, bool),
    Undo(Arc<Project>, String),
    List(String, usize, String, String),
    Stop,
}
pub(crate) enum Reply {
    Ready(Preferences, Catalog),
    Loaded(Arc<Project>, String, Option<Box<Form>>, Catalog, String),
    Directory(Arc<()>, Result<filesystem::Directory>),
    Preview(String, Result<String>),
    Catalog(Catalog),
    Confirm(Vec<String>),
    Saved(Result<()>),
    Failed(String),
    Stopped,
}

pub(crate) fn start(ctx: egui::Context) -> Result<(mpsc::Sender<Job>, mpsc::Receiver<Reply>)> {
    let (send, requests) = mpsc::channel();
    let (responses, receive) = mpsc::channel();
    thread::Builder::new()
        .name("editor-storage".into())
        .spawn(move || {
            let publish = |reply| {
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
            while let Ok(job) = requests.recv() {
                if matches!(job, Job::Stop) {
                    publish(Reply::Stopped);
                    break;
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
        Job::Browse(path, token) => {
            let result = filesystem::read_directory(&path, || Arc::strong_count(&token) == 1)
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
        Job::Save(prefs, version, form) => {
            return Ok(Reply::Saved(db.save(&prefs, &version, &form)));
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
            let fresh = Project::load(&project.master)?;
            let mut next = *form;
            next.items.clear();
            next.xml.clear();
            next.manual = false;
            next.number.clear();
            next.labels.clear();
            next.comment.clear();
            (fresh, version, Some(Box::new(next)), message)
        }
        Job::Undo(project, version) => {
            db.undo(&project, &version)?;
            (
                Project::load(&project.master)?,
                version,
                None,
                "Добавление отменено".into(),
            )
        }
        Job::Stop => unreachable!("stop handled by receiver"),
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
        exercise(&master, "sample.sql");
        fs::remove_dir_all(root).unwrap();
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
