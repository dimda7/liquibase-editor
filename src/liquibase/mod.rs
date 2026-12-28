//! Liquibase profiles and requests served by the editor's background worker.

mod credentials;
mod redaction;
mod runner;
#[cfg(all(test, target_os = "linux"))]
mod tests;

use crate::{project::Result, storage::Storage};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use tempfile::TempPath;

pub(crate) type Secret = zeroize::Zeroizing<String>;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Profile {
    #[serde(skip)]
    pub id: i64,
    pub name: String,
    pub directory: String,
    pub changelog: String,
    pub url: String,
    pub username: String,
    pub schema: String,
    pub log_file: String,
    pub log_level: String,
}

impl Profile {
    pub fn for_project(master: &Path) -> Self {
        let directory = master
            .parent()
            .map(|parent| parent.parent().unwrap_or(parent));
        let changelog = directory
            .and_then(|root| master.strip_prefix(root).ok())
            .map_or_else(|| "master.xml".into(), path_text);
        Self {
            directory: directory.map_or_else(String::new, path_text),
            changelog: format!("./{}", changelog.replace('\\', "/")),
            schema: "version".into(),
            log_level: "INFO".into(),
            ..Self::default()
        }
    }

    fn check_fields(&self) -> Result<()> {
        if self.name.trim().is_empty()
            || self.url.trim().is_empty()
            || self.username.trim().is_empty()
        {
            return Err("Заполните имя профиля, JDBC URL и имя пользователя.".into());
        }
        if self.url != self.url.trim()
            || !self.url.starts_with("jdbc:")
            || self.url.chars().any(char::is_control)
        {
            return Err("Укажите корректный JDBC URL.".into());
        }
        if redaction::masked_url(&self.url) != self.url {
            return Err("Вынесите реквизиты из JDBC URL в отдельные поля подключения.".into());
        }
        Ok(())
    }

    fn check(&self, master: &Path) -> Result<PathBuf> {
        self.check_fields()?;
        let directory = Path::new(&self.directory)
            .canonicalize()
            .map_err(|e| format!("Рабочая папка Liquibase — {e}"))?;
        let changelog = Path::new(&self.changelog);
        if !directory.is_dir() || changelog.is_absolute() {
            return Err("Укажите рабочую папку и относительный путь к master.xml.".into());
        }
        let resolved = directory
            .join(changelog)
            .canonicalize()
            .map_err(|e| format!("Открытие changelog профиля — {e}"))?;
        if resolved != master {
            return Err(
                "Путь changelog относительно рабочей папки должен вести к открытому master.xml."
                    .into(),
            );
        }
        Ok(directory)
    }

    pub fn displayed_url(&self) -> String {
        redaction::masked_url(&self.url)
    }
}

fn path_text(path: &Path) -> String {
    crate::path::display_path(path).into_owned()
}

#[derive(Clone, Default)]
pub(crate) struct Filters {
    pub labels: String,
    pub contexts: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operation {
    Version,
    Validate,
    Status,
    Preview,
    Update,
}

impl Operation {
    pub fn title(self) -> &'static str {
        match self {
            Self::Version => "--version",
            Self::Validate => "validate",
            Self::Status => "status --verbose",
            Self::Preview => "updateSQL",
            Self::Update => "update",
        }
    }
}

pub(crate) enum Request {
    Load(Option<PathBuf>),
    Import {
        path: PathBuf,
        master: PathBuf,
    },
    CopyProfiles {
        previous: String,
        master: PathBuf,
    },
    Save {
        master: PathBuf,
        profile: Profile,
        password: Option<Secret>,
        remember: bool,
    },
    SetExecutable(String),
    CheckVersion(String),
    Run {
        master: PathBuf,
        profile_id: i64,
        operation: Operation,
        filters: Filters,
    },
    Export {
        sql: Arc<TempPath>,
        destination: PathBuf,
    },
}

pub(crate) struct RunResult {
    pub success: bool,
    pub message: String,
    pub sql: Option<Arc<TempPath>>,
}

pub(crate) enum Event {
    Loaded {
        profiles: Vec<Profile>,
        executable: String,
        previous_projects: Vec<String>,
    },
    Copied(Vec<Profile>),
    Imported {
        profile: Profile,
        password: Secret,
    },
    Saved {
        profile: Profile,
        warning: Option<String>,
    },
    ExecutableSaved(String),
    Output {
        is_error: bool,
        text: String,
    },
    Finished(RunResult),
    Exported,
    Failed(String),
    Rejected(String),
}

#[derive(Default)]
pub(crate) struct Service {
    passwords: HashMap<i64, Secret>,
    running: Arc<AtomicBool>,
}

impl Service {
    pub fn handle(
        &mut self,
        db: &mut Storage,
        request: Request,
        publish: impl Fn(Event) + Send + Sync + Clone + 'static,
    ) {
        if matches!(request, Request::CheckVersion(_) | Request::Run { .. })
            && self.running.load(Ordering::Acquire)
        {
            publish(Event::Rejected(
                "Дождитесь завершения команды Liquibase.".into(),
            ));
            return;
        }
        let result = match request {
            Request::CheckVersion(executable) => Ok(runner::Run::version(executable)),
            Request::Run {
                master,
                profile_id,
                operation,
                filters,
            } => self.prepare(db, master, profile_id, operation, filters),
            request => {
                publish(self.process(db, request).unwrap_or_else(Event::Failed));
                return;
            }
        };
        if let Err(message) = result.and_then(|run| self.launch(run, publish.clone())) {
            publish(Event::Finished(RunResult {
                success: false,
                message,
                sql: None,
            }));
        }
    }

    fn process(&mut self, db: &mut Storage, request: Request) -> Result<Event> {
        match request {
            Request::Load(master) => Ok(Event::Loaded {
                profiles: master
                    .as_deref()
                    .map_or_else(|| Ok(Vec::new()), |master| db.liquibase_profiles(master))?,
                executable: db.liquibase_executable()?,
                previous_projects: db.liquibase_project_paths(master.as_deref())?,
            }),
            Request::Import { path, master } => {
                let (profile, password) = import(&path, &master)?;
                Ok(Event::Imported { profile, password })
            }
            Request::CopyProfiles { previous, master } => {
                let mut profiles = db.liquibase_profiles(Path::new(&previous))?;
                if profiles.is_empty() || master.to_string_lossy() == previous {
                    return Err("Выберите прежний проект с профилями подключения.".into());
                }
                for profile in &mut profiles {
                    #[cfg(not(windows))]
                    {
                        profile.changelog = profile.changelog.replace('\\', "/");
                        profile.log_file = profile.log_file.replace('\\', "/");
                    }
                    let directory =
                        directory_for(&master, &profile.changelog, None).ok_or_else(|| {
                            format!(
                                "Путь changelog профиля «{}» не ведёт к открытому master.xml.",
                                profile.name
                            )
                        })?;
                    profile.directory = path_text(directory);
                    profile.check(&master)?;
                }
                db.copy_liquibase_profiles(&master, &profiles)?;
                Ok(Event::Copied(db.liquibase_profiles(&master)?))
            }
            Request::Save {
                master,
                mut profile,
                password,
                remember,
            } => {
                profile.name = profile.name.trim().into();
                profile.directory = path_text(&profile.check(&master)?);
                let (credential, warning) = match &password {
                    None => (None, None),
                    Some(password) if password.chars().any(char::is_control) => {
                        return Err("Пароль не должен содержать управляющие символы.".into());
                    }
                    Some(password) if remember => match credentials::protect(password) {
                        Ok(bytes) => (Some(Some(bytes)), None),
                        Err(error) => (
                            Some(None),
                            Some(format!(
                                "Профиль сохранён. Пароль доступен только на сеанс. {error}"
                            )),
                        ),
                    },
                    Some(_) => (Some(None), None),
                };
                profile.id = db.save_liquibase_profile(&master, &profile, credential)?;
                if let Some(password) = password {
                    self.passwords.insert(profile.id, password);
                }
                Ok(Event::Saved { profile, warning })
            }
            Request::SetExecutable(path) => {
                db.set_liquibase_executable(path.trim())?;
                Ok(Event::ExecutableSaved(path.trim().into()))
            }
            Request::Export { sql, destination } => {
                let source =
                    File::open(&**sql).map_err(|e| format!("Чтение результата updateSQL — {e}"))?;
                let mut target = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&destination)
                    .map_err(|e| format!("Открытие файла SQL — {e}"))?;
                if let Err(error) = io::copy(&mut io::BufReader::new(source), &mut target)
                    .and_then(|_| target.sync_all())
                {
                    drop(target);
                    let cleanup = fs::remove_file(&destination)
                        .err()
                        .map_or_else(String::new, |e| {
                            format!(". Не удалось удалить неполный файл — {e}")
                        });
                    return Err(format!("Сохранение SQL — {error}{cleanup}"));
                }
                Ok(Event::Exported)
            }
            Request::CheckVersion(_) | Request::Run { .. } => {
                unreachable!("run requests are handled separately")
            }
        }
    }

    fn prepare(
        &self,
        db: &Storage,
        master: PathBuf,
        profile_id: i64,
        operation: Operation,
        filters: Filters,
    ) -> Result<runner::Run> {
        if operation == Operation::Version {
            return Err("Выберите команду для профиля.".into());
        }
        let (profile, credential) = db.liquibase_profile(&master, profile_id)?;
        let directory = profile.check(&master)?;
        let password = match (self.passwords.get(&profile_id), credential) {
            (Some(password), _) => password.clone(),
            (None, Some(bytes)) => credentials::unprotect(&bytes).map_err(|error| {
                format!("Введите пароль в профиле и сохраните его на сеанс. {error}")
            })?,
            (None, None) => return Err("Введите пароль в профиле и сохраните его на сеанс.".into()),
        };
        Ok(runner::Run::new(
            db.liquibase_executable()?,
            operation,
            directory,
            profile,
            password,
            filters,
        ))
    }

    fn launch(
        &self,
        run: runner::Run,
        publish: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<()> {
        if self.running.swap(true, Ordering::AcqRel) {
            return Err("Дождитесь завершения команды Liquibase.".into());
        }
        let running = self.running.clone();
        let started = thread::Builder::new()
            .name("liquibase-cli".into())
            .spawn(move || {
                let result = run.execute(&publish);
                running.store(false, Ordering::Release);
                publish(Event::Finished(result));
            });
        if let Err(error) = started {
            self.running.store(false, Ordering::Release);
            return Err(format!("Запуск фоновой команды Liquibase — {error}"));
        }
        Ok(())
    }
}

fn directory_for<'a>(
    master: &'a Path,
    relative: &str,
    extra: Option<&'a Path>,
) -> Option<&'a Path> {
    master
        .ancestors()
        .skip(1)
        .chain(extra)
        .find(|root| root.join(relative).canonicalize().as_deref().ok() == Some(master))
}

fn import(path: &Path, master: &Path) -> Result<(Profile, Secret)> {
    let source =
        zeroize::Zeroizing::new(fs::read(path).map_err(|e| format!("Чтение .properties — {e}"))?);
    let encoding = if std::str::from_utf8(&source).is_ok() {
        encoding_rs::UTF_8
    } else {
        encoding_rs::WINDOWS_1252
    };
    let mut properties = HashMap::new();
    java_properties::PropertiesIter::new_with_encoding(&source[..], encoding)
        .read_into(|key, value| {
            properties.insert(key, value);
        })
        .map_err(|_| "Не удалось разобрать файл .properties.".to_owned())?;
    let mut get = |keys: &[&str]| keys.iter().find_map(|key| properties.remove(*key));
    let mut profile = Profile::for_project(master);
    profile.name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Liquibase")
        .to_owned();
    if let Some(value) = get(&[
        "changelog-file",
        "changeLogFile",
        "liquibase.command.changelogFile",
    ]) {
        // Match a relative changelog against the open project's ancestors.
        #[cfg(not(windows))]
        let value = value.replace('\\', "/");
        if Path::new(&value).is_absolute() {
            return Err("Для импорта укажите относительный путь changelog в .properties.".into());
        }
        if let Some(root) = directory_for(master, &value, path.parent()) {
            profile.directory = path_text(root);
        }
        profile.changelog = value;
    }
    profile.url = get(&["url", "liquibase.command.url"]).unwrap_or_default();
    if redaction::masked_url(&profile.url) != profile.url {
        return Err("Вынесите реквизиты из JDBC URL в отдельные поля файла .properties.".into());
    }
    profile.username = get(&["username", "liquibase.command.username"]).unwrap_or_default();
    profile.schema = get(&[
        "liquibase-schema-name",
        "liquibaseSchemaName",
        "liquibase.liquibaseSchemaName",
    ])
    .unwrap_or_default();
    profile.log_file = get(&["log-file", "logFile", "liquibase.logFile"])
        .unwrap_or_default()
        .replace('\\', "/");
    profile.log_level =
        get(&["log-level", "logLevel", "liquibase.logLevel"]).unwrap_or_else(|| "INFO".into());
    let password =
        Secret::new(get(&["password", "liquibase.command.password"]).unwrap_or_default());
    Ok((profile, password))
}
