//! Reads project snapshots and prepares edits without changing project files.
use crate::changelog::{self, Form};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

pub(crate) type Result<T> = std::result::Result<T, String>;

pub(crate) fn is_master(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "master.xml")
}

#[derive(Debug)]
pub(crate) struct Version {
    pub name: String,
    pub active: bool,
    pub source: String,
    pub indent: String,
}
#[derive(Debug, Default)]
pub(crate) struct Project {
    pub master: PathBuf,
    pub source: String,
    pub versions: Vec<Version>,
    pub files: BTreeSet<String>,
    pub used: BTreeMap<String, Vec<String>>,
    pub ids: BTreeSet<String>,
    pub lists: [BTreeSet<String>; 3],
}
pub(crate) struct Edit {
    pub text: String,
    pub ids: Vec<String>,
    pub duplicates: Vec<String>,
}

fn resolve(base: &str, name: &str) -> Result<String> {
    let mut parts = Vec::new();
    let normalized = name.replace('\\', "/");
    if normalized.contains(':') || normalized.starts_with('/') {
        return Err(format!("Путь вне проекта — {name}"));
    }
    for part in Path::new(base).join(normalized).components() {
        match part {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir if !parts.is_empty() => {
                parts.pop();
            }
            _ => return Err(format!("Путь вне проекта — {name}")),
        }
    }
    Ok(parts.join("/"))
}

fn directory(name: &str) -> &str {
    name.rsplit_once('/').map_or("", |(dir, _)| dir)
}

pub(crate) fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|e| format!("{} — {e}", path.display()))
}

fn scan(root: &Path, folder: &Path, files: &mut BTreeSet<String>) -> std::io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() && entry.file_name() != ".git" {
            scan(root, &path, files)?;
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("sql"))
        {
            let relative = path
                .strip_prefix(root)
                .expect("walk starts at the project root");
            if let Some(name) = relative.to_str() {
                files.insert(name.replace(std::path::MAIN_SEPARATOR, "/"));
            }
        }
    }
    Ok(())
}

impl Project {
    pub fn root(&self) -> &Path {
        self.master
            .parent()
            .expect("canonical master file has a parent")
    }
    pub fn key(&self) -> String {
        self.master.to_string_lossy().into_owned()
    }
    pub fn load(master: &Path) -> Result<Arc<Self>> {
        if !is_master(master) {
            return Err("Выберите master.xml проекта Liquibase".into());
        }
        let master = master
            .canonicalize()
            .map_err(|e| format!("{} — {e}", master.display()))?;
        if !is_master(&master) {
            return Err("Ссылка должна указывать на master.xml проекта Liquibase".into());
        }
        let source = read(&master)?;
        let doc = changelog::parse(&source, false).map_err(|e| format!("master.xml — {e}"))?;
        let mut project = Self {
            master,
            source,
            ..Self::default()
        };
        let root = project.root().to_path_buf();
        scan(&root, &root, &mut project.files).map_err(|e| format!("Чтение дерева SQL — {e}"))?;
        for (name, active) in doc.includes {
            let name = resolve("", &name)?;
            let path = project.root().join(&name);
            if !active && !path.is_file() {
                continue;
            }
            let real = path.canonicalize().map_err(|e| format!("{name} — {e}"))?;
            if real != path || real == project.master {
                return Err(format!("Недопустимый include — {name}"));
            }
            let text = read(&path)?;
            if active {
                let content =
                    changelog::parse(&text, false).map_err(|e| format!("{name} — {e}"))?;
                if content.includes.iter().any(|(_, active)| *active) {
                    return Err(format!("{name} — вложенный include не поддерживается"));
                }
                for change in content.changes {
                    project.ids.insert(change.id.clone());
                    project.lists[0].insert(change.author);
                    if !change.context.is_empty() {
                        project.lists[1].insert(change.context);
                    }
                    if let Some((prefix, _)) = change.labels.split_once('-') {
                        project.lists[2].insert(prefix.into());
                    }
                    for sql in change.files {
                        let file = project.sql_path(&name, &sql)?;
                        project
                            .used
                            .entry(file)
                            .or_default()
                            .push(change.id.clone());
                    }
                }
            }
            let indent = text
                .lines()
                .find(|l| l.trim_start().starts_with("<changeSet "))
                .map(|l| &l[..l.len() - l.trim_start().len()])
                .filter(|s| !s.is_empty())
                .unwrap_or("\t")
                .to_owned();
            project.versions.push(Version {
                name,
                active,
                source: text,
                indent,
            });
        }
        if !project.versions.iter().any(|v| v.active) {
            return Err("В master.xml нет активных include".into());
        }
        Ok(Arc::new(project))
    }

    pub fn version(&self, name: &str) -> Result<&Version> {
        self.versions
            .iter()
            .find(|v| v.name == name)
            .ok_or_else(|| "Версия не найдена".into())
    }

    pub fn verify(&self) -> Result<()> {
        for (path, text) in std::iter::once((self.master.clone(), &self.source)).chain(
            self.versions
                .iter()
                .filter(|v| v.active)
                .map(|v| (self.root().join(&v.name), &v.source)),
        ) {
            if path.canonicalize().map_err(|e| e.to_string())? != path || read(&path)? != *text {
                return Err("XML изменился на диске. Нажмите F5, проверьте обновлённые данные и повторите запись.".into());
            }
        }
        Ok(())
    }

    // A Liquibase search root can be a parent of master.xml or a subfolder.
    // Resolve a custom path only when it identifies a unique project file.
    fn sql_path(&self, version: &str, sql: &changelog::Sql) -> Result<String> {
        if sql.relative {
            return resolve(directory(version), &sql.path);
        }
        let requested = resolve("", &sql.path)?;
        if self.files.contains(&requested) {
            return Ok(requested);
        }
        let mut candidates = self.files.iter().filter(|path| {
            Path::new(path).ends_with(&requested) || self.root().join(path).ends_with(&requested)
        });
        match (candidates.next(), candidates.next()) {
            (Some(path), None) => Ok(path.clone()),
            (None, _) => Ok(requested),
            _ => Err(format!("Неоднозначный путь от корня поиска — {requested}")),
        }
    }

    pub fn prepare(&self, name: &str, form: &Form) -> Result<Edit> {
        let version = self.version(name)?;
        if !version.active {
            return Err("Версия отключена в master.xml".into());
        }
        form.validate()?;
        let xml = if form.manual {
            form.xml.clone()
        } else {
            form.generate(name, &self.ids, &version.indent)
        };
        let changes = changelog::parse_fragment(&xml)?;
        if changes.len() != form.items.len() {
            return Err("Количество changeSet должно совпадать с количеством выбранных SQL".into());
        }
        let mut ids = vec![];
        let mut duplicates = vec![];
        let mut paths = BTreeSet::new();
        for (change, item) in changes.into_iter().zip(&form.items) {
            if self.ids.contains(&change.id) || ids.contains(&change.id) {
                return Err(format!("ID уже существует — {}", change.id));
            }
            if change.files.iter().any(|file| file.rollback) == item.rollback.is_empty() {
                return Err(format!("Проверьте SQL отката для {}", item.path));
            }
            ids.push(change.id);
            for sql in change.files {
                let file = self.sql_path(name, &sql)?;
                let selected = if sql.rollback {
                    &item.rollback
                } else {
                    &item.path
                };
                if *selected != file {
                    return Err(format!(
                        "Путь в XML отличается от выбранного файла — {file}"
                    ));
                }
                let path = self.root().join(selected);
                if !self.files.contains(selected)
                    || !path.is_file()
                    || path.canonicalize().ok().as_ref() != Some(&path)
                {
                    return Err(format!("Недоступен SQL — {selected}"));
                }
                if let Some(existing) = self.used.get(selected) {
                    duplicates.push(format!("{selected} — {}", existing.join(", ")))
                }
                if !paths.insert(selected) {
                    duplicates.push(format!("{selected} выбран несколько раз"))
                }
            }
        }
        Ok(Edit {
            text: changelog::append(&version.source, &xml, &version.indent)?,
            ids,
            duplicates,
        })
    }
}
