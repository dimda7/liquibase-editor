//! Portable SQLite settings, drafts, history and guarded XML replacement.
use crate::{
    changelog::Form,
    liquibase::Profile,
    project::{Project, Result},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::Path};

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub theme: u8,
    pub width: f32,
    pub height: f32,
    pub x: f32,
    pub y: f32,
    pub positioned: bool,
    pub last: String,
}

#[derive(Default, Clone)]
pub(crate) struct Catalog {
    pub projects: Vec<String>,
    pub lists: [Vec<String>; 3],
    pub history: Vec<String>,
    pub backups: Vec<String>,
}

pub(crate) struct Storage(Connection);
fn error(e: impl std::fmt::Display) -> String {
    format!("SQLite — {e}")
}

fn open_error(path: &Path, cause: rusqlite::Error) -> String {
    let message = match cause.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            "База занята. Закройте другой экземпляр редактора и нажмите «Повторить запуск». Если он приостановлен через Ctrl+Z, сначала возобновите его командой fg в том же терминале."
        }
        _ => "Не удалось открыть базу редактора.",
    };
    format!("{message}\n{} — {cause}", path.display())
}
fn encode(value: &impl Serialize) -> Result<String> {
    quick_xml::se::to_string(value).map_err(error)
}
fn decode<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    quick_xml::de::from_str(s).map_err(error)
}

const TABLES: [&str; 3] = ["authors", "contexts", "task_prefixes"];
impl Storage {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path).map_err(|cause| open_error(path, cause))?;
        db.busy_timeout(std::time::Duration::from_secs(3))
            .map_err(|cause| open_error(path, cause))?;
        // Keep recovery and XML replacement exclusive across editor processes.
        db.execute_batch("
        PRAGMA locking_mode=EXCLUSIVE;
        BEGIN EXCLUSIVE;
        CREATE TABLE IF NOT EXISTS schema_version(version INTEGER PRIMARY KEY);
        INSERT OR IGNORE INTO schema_version VALUES(1);
        CREATE TABLE IF NOT EXISTS settings(id INTEGER PRIMARY KEY, data TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS projects(path TEXT PRIMARY KEY, opened INTEGER);
        CREATE TABLE IF NOT EXISTS project_settings(project TEXT PRIMARY KEY, version TEXT, defaults TEXT);
        CREATE TABLE IF NOT EXISTS drafts(project TEXT, version TEXT, data TEXT, PRIMARY KEY(project,version));
        CREATE TABLE IF NOT EXISTS authors(value TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS contexts(value TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS task_prefixes(value TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS history(id INTEGER PRIMARY KEY, project TEXT, date TEXT DEFAULT (datetime('now','localtime')), message TEXT);
        CREATE TABLE IF NOT EXISTS backups(id INTEGER PRIMARY KEY, project TEXT, version TEXT, date TEXT DEFAULT (datetime('now','localtime')), original BLOB, written BLOB, action TEXT, pending INTEGER);
        CREATE UNIQUE INDEX IF NOT EXISTS one_pending_write ON backups(project) WHERE pending=1;
        CREATE TABLE IF NOT EXISTS liquibase_profiles(
            id INTEGER PRIMARY KEY, project TEXT NOT NULL, name TEXT NOT NULL,
            data TEXT NOT NULL, credential BLOB, UNIQUE(project, name)
        );
        CREATE TABLE IF NOT EXISTS liquibase_settings(id INTEGER PRIMARY KEY, executable TEXT NOT NULL);
        INSERT OR IGNORE INTO schema_version VALUES(2);
        COMMIT;").map_err(|cause| open_error(path, cause))?;
        Ok(Self(db))
    }
    pub fn liquibase_profiles(&self, master: &Path) -> Result<Vec<Profile>> {
        let mut statement = self
            .0
            .prepare("SELECT id, data FROM liquibase_profiles WHERE project=? ORDER BY name")
            .map_err(error)?;
        let rows = statement
            .query_map([master.to_string_lossy()], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(error)?;
        rows.map(|row| {
            let (id, data) = row.map_err(error)?;
            let mut profile: Profile = decode(&data)?;
            profile.id = id;
            Ok(profile)
        })
        .collect()
    }

    pub fn liquibase_project_paths(&self, current: Option<&Path>) -> Result<Vec<String>> {
        let mut query = self.0.prepare(
            "SELECT DISTINCT project FROM liquibase_profiles WHERE project <> ? ORDER BY project",
        ).map_err(error)?;
        query
            .query_map(
                [current.map_or_else(String::new, |path| path.to_string_lossy().into_owned())],
                |row| row.get(0),
            )
            .map_err(error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(error)
    }

    pub fn copy_liquibase_profiles(&mut self, master: &Path, profiles: &[Profile]) -> Result<()> {
        let tx = self.0.transaction().map_err(error)?;
        {
            let mut insert = tx
                .prepare("INSERT INTO liquibase_profiles(project, name, data) VALUES(?, ?, ?)")
                .map_err(error)?;
            for profile in profiles {
                insert
                    .execute(params![
                        master.to_string_lossy(),
                        profile.name,
                        encode(profile)?
                    ])
                    .map_err(error)?;
            }
        }
        tx.commit().map_err(error)
    }

    pub fn liquibase_profile(&self, master: &Path, id: i64) -> Result<(Profile, Option<Vec<u8>>)> {
        let (data, credential): (String, _) = self
            .0
            .query_row(
                "SELECT data, credential FROM liquibase_profiles WHERE project=? AND id=?",
                params![master.to_string_lossy(), id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(error)?
            .ok_or("Профиль не найден в открытом проекте.")?;
        let mut profile: Profile = decode(&data)?;
        profile.id = id;
        Ok((profile, credential))
    }

    pub fn save_liquibase_profile(
        &self,
        master: &Path,
        profile: &Profile,
        credential: Option<Option<Vec<u8>>>,
    ) -> Result<i64> {
        let data = encode(profile)?;
        let project = master.to_string_lossy();
        if profile.id == 0 {
            self.0
                .query_row(
                    "INSERT INTO liquibase_profiles(project, name, data, credential)
                 VALUES(?, ?, ?, ?) RETURNING id",
                    params![project, profile.name, data, credential.flatten()],
                    |row| row.get(0),
                )
                .map_err(error)
        } else {
            self.0
                .query_row(
                    "UPDATE liquibase_profiles SET name=?1, data=?2,
                    credential=CASE WHEN ?3 THEN ?4 ELSE credential END
                 WHERE project=?5 AND id=?6 RETURNING id",
                    params![
                        profile.name,
                        data,
                        credential.is_some(),
                        credential.flatten(),
                        project,
                        profile.id
                    ],
                    |row| row.get(0),
                )
                .optional()
                .map_err(error)?
                .ok_or_else(|| "Профиль не найден в открытом проекте.".into())
        }
    }

    pub fn liquibase_executable(&self) -> Result<String> {
        Ok(self
            .0
            .query_row(
                "SELECT executable FROM liquibase_settings WHERE id=1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(error)?
            .unwrap_or_default())
    }

    pub fn set_liquibase_executable(&self, value: &str) -> Result<()> {
        self.0
            .execute(
                "INSERT OR REPLACE INTO liquibase_settings VALUES(1,?)",
                [value],
            )
            .map_err(error)?;
        Ok(())
    }

    pub fn preferences(&self) -> Result<Preferences> {
        let data: Option<String> = self
            .0
            .query_row("SELECT data FROM settings WHERE id=1", [], |r| r.get(0))
            .optional()
            .map_err(error)?;
        data.map_or_else(|| Ok(Preferences::default()), |s| decode(&s))
    }
    pub fn catalog(&self, key: &str) -> Result<Catalog> {
        let query = |sql: &str| -> Result<Vec<String>> {
            let mut stmt = self.0.prepare(sql).map_err(error)?;
            let params = if stmt.parameter_count() == 1 {
                vec![key]
            } else {
                vec![]
            };
            stmt.query_map(rusqlite::params_from_iter(params), |r| r.get(0))
                .map_err(error)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(error)
        };
        let mut lists: [Vec<String>; 3] = Default::default();
        for (i, table) in TABLES.iter().enumerate() {
            lists[i] = query(&format!("SELECT value FROM {table} ORDER BY value"))?;
        }
        Ok(Catalog {
            lists,
            projects: query("SELECT path FROM projects ORDER BY opened DESC")?,
            history: query(
                "SELECT date || '   ' || message FROM history WHERE project=? ORDER BY id DESC LIMIT 500",
            )?,
            backups: query(
                "SELECT date || '   ' || version || '   ' || action FROM backups WHERE project=? AND pending=0 ORDER BY id DESC",
            )?,
        })
    }
    pub fn register(&mut self, project: &Project) -> Result<String> {
        let key = project.key();
        project.verify()?;
        self.recover(project)?;
        let tx = self.0.transaction().map_err(error)?;
        tx.execute(
            "INSERT OR REPLACE INTO projects VALUES(?,(SELECT coalesce(max(opened),0)+1 FROM projects))",
            [&key],
        ).map_err(error)?;
        let version = tx
            .query_row(
                "SELECT version FROM project_settings WHERE project=?",
                [&key],
                |r| r.get(0),
            )
            .optional()
            .map_err(error)?;
        if version.is_none() {
            for (table, values) in TABLES.iter().zip(&project.lists) {
                for value in values {
                    tx.execute(&format!("INSERT OR IGNORE INTO {table} VALUES(?)"), [value])
                        .map_err(error)?;
                }
            }
        }
        tx.execute(
            "INSERT INTO history(project,message) VALUES(?,?)",
            params![
                key,
                format!("Открыт проект, changeSet — {}", project.ids.len())
            ],
        )
        .map_err(error)?;
        tx.commit().map_err(error)?;
        Ok(version.unwrap_or_default())
    }
    pub fn form(&self, key: &str, version: &str) -> Result<Form> {
        let value: Option<String> = self
            .0
            .query_row(
                "SELECT data FROM drafts WHERE project=?1 AND version=?2
             UNION ALL SELECT defaults FROM project_settings WHERE project=?1 LIMIT 1",
                params![key, version],
                |r| r.get(0),
            )
            .optional()
            .map_err(error)?;
        value.map_or_else(|| Ok(Form::default()), |s| decode(&s))
    }
    pub fn save(
        &mut self,
        prefs: &Preferences,
        project: &str,
        version: &str,
        form: &Form,
    ) -> Result<()> {
        let tx = self.0.transaction().map_err(error)?;
        tx.execute(
            "INSERT OR REPLACE INTO settings VALUES(1,?)",
            [encode(prefs)?],
        )
        .map_err(error)?;
        if !version.is_empty() && !project.is_empty() {
            let defaults = Form {
                author: form.author.clone(),
                prefix: form.prefix.clone(),
                context: form.context.clone(),
                flags: form.flags.clone(),
                ..Default::default()
            };
            tx.execute(
                "INSERT OR REPLACE INTO project_settings VALUES(?,?,?)",
                params![project, version, encode(&defaults)?],
            )
            .map_err(error)?;
            tx.execute(
                "INSERT OR REPLACE INTO drafts VALUES(?,?,?)",
                params![project, version, encode(form)?],
            )
            .map_err(error)?;
        }
        tx.commit().map_err(error)
    }
    pub fn remember_form(&mut self, form: &Form) -> Result<()> {
        let tx = self.0.transaction().map_err(error)?;
        for (table, value) in TABLES
            .iter()
            .zip([&form.author, &form.context, &form.prefix])
        {
            tx.execute(
                &format!("INSERT OR IGNORE INTO {table} VALUES(?)"),
                [value.trim()],
            )
            .map_err(error)?;
        }
        tx.commit().map_err(error)
    }

    pub fn update_list(&mut self, index: usize, old: &str, new: &str) -> Result<()> {
        let tx = self.0.transaction().map_err(error)?;
        if index == 3 {
            if !old.is_empty() {
                tx.execute("DELETE FROM projects WHERE path=?", [old])
                    .map_err(error)?;
            }
            if !new.is_empty() {
                tx.execute("INSERT INTO projects VALUES(?,0)", [new])
                    .map_err(error)?;
            }
        } else {
            let table = TABLES[index];
            if !old.is_empty() {
                tx.execute(&format!("DELETE FROM {table} WHERE value=?"), [old])
                    .map_err(error)?;
            }
            if !new.is_empty() {
                tx.execute(&format!("INSERT INTO {table} VALUES(?)"), [new])
                    .map_err(error)?;
            }
        }
        tx.commit().map_err(error)
    }

    // A durable pending row bridges the filesystem rename and the SQLite commit.
    fn recover(&mut self, project: &Project) -> Result<()> {
        let key = project.key();
        let pending = self
            .0
            .query_row(
                "SELECT id,version,original,written FROM backups WHERE project=? AND pending=1",
                [&key],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(error)?;
        if let Some((id, version, original, written)) = pending {
            let current = project.version(&version)?.source.as_bytes();
            if current == written {
                self.finish(&key, id)?;
            } else if current == original {
                self.0
                    .execute("DELETE FROM backups WHERE id=?", [id])
                    .map_err(error)?;
            } else {
                return Err(
                    "После незавершённой записи XML изменился. Резервная копия сохранена.".into(),
                );
            }
        }
        Ok(())
    }
    fn finish(&mut self, key: &str, id: i64) -> Result<()> {
        let tx = self.0.transaction().map_err(error)?;
        tx.execute(
            "INSERT INTO history(project,message) SELECT project,action FROM backups WHERE id=?",
            [id],
        )
        .map_err(error)?;
        tx.execute(
            "DELETE FROM drafts WHERE project=? AND version=(
                SELECT version FROM backups WHERE id=? AND action LIKE 'Добавлены%')",
            params![key, id],
        )
        .map_err(error)?;
        tx.execute("UPDATE backups SET pending=0 WHERE id=?", [id])
            .map_err(error)?;
        tx.execute(
            "DELETE FROM backups WHERE project=?1 AND pending=0 AND id NOT IN (
                SELECT id FROM backups WHERE project=?1 AND pending=0 ORDER BY id DESC LIMIT 10)",
            [key],
        )
        .map_err(error)?;
        tx.commit().map_err(error)
    }
    pub fn write(
        &mut self,
        project: &Project,
        version: &str,
        text: &str,
        action: &str,
    ) -> Result<()> {
        let key = project.key();
        let target = project.version(version)?;
        if !target.active {
            return Err("Версия отключена".into());
        }
        let original = &target.source;
        let path = project.root().join(version);
        project.verify()?;
        self.0.execute(
            "INSERT INTO backups(project,version,original,written,action,pending) VALUES(?,?,?,?,?,1)",
            params![key, version, original.as_bytes(), text.as_bytes(), action],
        ).map_err(error)?;
        let id = self.0.last_insert_rowid();
        if let Err(reason) = replace(&path, original, text) {
            self.0
                .execute("DELETE FROM backups WHERE id=?", [id])
                .map_err(error)?;
            return Err(reason);
        }
        self.finish(&key, id)
            .map_err(|error| format!("XML сохранён, но журнал записи не обновился. {error}"))
    }
    pub fn undo(&mut self, project: &Project, version: &str) -> Result<()> {
        let (before, after, action): (Vec<u8>, Vec<u8>, String) = self
            .0
            .query_row(
                "SELECT original,written,action FROM backups
             WHERE project=? AND version=? AND pending=0 ORDER BY id DESC LIMIT 1",
                params![project.key(), version],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(error)?
            .ok_or("Нет сохранённых добавлений")?;
        if !action.starts_with("Добавлены") || project.version(version)?.source.as_bytes() != after
        {
            return Err("Отмена недоступна. XML изменён или добавление уже отменено".into());
        }
        self.write(
            project,
            version,
            std::str::from_utf8(&before).map_err(error)?,
            "Отменено последнее добавление",
        )
    }
}

fn replace(path: &Path, original: &str, text: &str) -> Result<()> {
    let temp = path.with_extension("xml.liquibase-editor.tmp");
    let mut file =
        fs::File::create_new(&temp).map_err(|e| format!("Создание временного файла — {e}"))?;
    let result = (|| -> std::io::Result<()> {
        file.set_permissions(fs::metadata(path)?.permissions())?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if fs::read(path)? != original.as_bytes() {
            return Err(std::io::Error::other("XML изменился, нажмите F5"));
        }
        fs::rename(&temp, path)
    })();
    if let Err(e) = result {
        fs::remove_file(&temp)
            .map_err(|cleanup| format!("{e}. Удаление временного файла — {cleanup}"))?;
        return Err(format!("Запись {} — {e}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changelog::Item;
    #[test]
    fn restores_manual_draft_and_project_defaults() {
        let mut db = Storage::open(Path::new(":memory:")).unwrap();
        let prefs = Preferences {
            last: "C:\\temp\\test & master.xml".into(),
            ..Default::default()
        };
        let form = Form {
            author: "Автор".into(),
            number: "12".into(),
            manual: true,
            xml: "<test> &\n".into(),
            items: vec![
                Item {
                    path: "test.sql".into(),
                    ..Default::default()
                },
                Item {
                    path: "файл.sql".into(),
                    flags: Some(Default::default()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        db.save(&prefs, &prefs.last, "version.xml", &form).unwrap();
        assert_eq!(db.preferences().unwrap(), prefs);
        assert_eq!(db.form(&prefs.last, "version.xml").unwrap(), form);
        assert_eq!(
            db.form(&prefs.last, "different.xml").unwrap().author,
            form.author
        );
    }

    #[test]
    fn guards_writes_and_restores_exact_original() {
        let dir = std::env::temp_dir().join(format!("editor-{}-write-test", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let master = dir.join("master.xml");
        let version = dir.join("version.xml");
        let original = "<databaseChangeLog>\r\n  <!-- пример -->\r\n</databaseChangeLog>";
        fs::write(&master,r#"<databaseChangeLog><include file="version.xml" relativeToChangelogFile="true"/></databaseChangeLog>"#).unwrap();
        fs::write(&version, original).unwrap();
        fs::write(dir.join("test.sql"), "select 1;").unwrap();
        let project = Project::load(&master).unwrap();
        let mut db = Storage::open(&dir.join("test.db")).unwrap();
        db.register(&project).unwrap();
        let form = Form {
            author: "Test".into(),
            number: "1".into(),
            items: vec![Item {
                path: "test.sql".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let edit = project.prepare("version.xml", &form).unwrap();
        db.write(&project, "version.xml", &edit.text, "Добавлены GROM-1")
            .unwrap();
        assert!(project.verify().is_err());
        let updated = Project::load(&master).unwrap();
        assert!(updated.ids.contains("GROM-1"));
        assert_eq!(
            updated
                .prepare("version.xml", &form)
                .unwrap()
                .duplicates
                .len(),
            1
        );
        let mut duplicate = form.clone();
        duplicate.items[0].id = "GROM-1".into();
        assert!(updated.prepare("version.xml", &duplicate).is_err());
        fs::write(&version, format!("{}\n", edit.text)).unwrap();
        assert!(db.undo(&updated, "version.xml").is_err());
        fs::write(&version, &edit.text).unwrap();
        db.undo(&updated, "version.xml").unwrap();
        assert_eq!(fs::read_to_string(version).unwrap(), original);
        assert_eq!(db.catalog(&project.key()).unwrap().backups.len(), 2);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }
}
