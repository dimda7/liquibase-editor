//! Runs the configured Liquibase installation with an isolated configuration.

use super::{Event, Filters, Operation, Profile, Result, RunResult, Secret};
use std::{
    env,
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    thread,
};
use tempfile::{NamedTempFile, TempPath};

const DISPLAY_LIMIT: usize = 512 * 1024;
const HIDDEN: &str = "[скрыто]";

pub(super) struct Run {
    executable: String,
    operation: Operation,
    connection: Option<Connection>,
}

struct Connection {
    directory: PathBuf,
    profile: Profile,
    password: Secret,
    filters: Filters,
}

impl Run {
    pub(super) fn version(executable: String) -> Self {
        Self {
            executable,
            operation: Operation::Version,
            connection: None,
        }
    }

    pub(super) fn new(
        executable: String,
        operation: Operation,
        directory: PathBuf,
        profile: Profile,
        password: Secret,
        filters: Filters,
    ) -> Self {
        Self {
            executable,
            operation,
            connection: Some(Connection {
                directory,
                profile,
                password,
                filters,
            }),
        }
    }

    pub(super) fn execute(self, publish: &(impl Fn(Event) + Sync)) -> RunResult {
        let password = self.connection.as_ref().map_or("", |c| c.password.as_str());
        self.execute_inner(publish)
            .unwrap_or_else(|message| RunResult {
                success: false,
                message: sanitize(&message, password),
                sql: None,
            })
    }

    fn execute_inner(&self, publish: &(impl Fn(Event) + Sync)) -> Result<RunResult> {
        let executable = find_executable(&self.executable)?;
        let scratch = tempfile::tempdir().map_err(|e| format!("Рабочие файлы Liquibase — {e}"))?;
        let defaults = scratch.path().join("liquibase.properties");
        let file = File::create(&defaults).map_err(|e| format!("Файл настроек Liquibase — {e}"))?;
        let mut command = isolated_command(&executable, &defaults);
        command.current_dir(scratch.path());
        let mut log = None;
        let raw_log = scratch.path().join("liquibase.log");
        let raw_sql = scratch.path().join("preview.sql");
        let mut password = "";
        if let Some(connection) = &self.connection {
            let profile = &connection.profile;
            let directory = &connection.directory;
            let mut properties = java_properties::PropertiesWriter::new(file);
            for (key, value) in [
                ("changelog-file", &profile.changelog),
                ("liquibase.liquibaseSchemaName", &profile.schema),
                ("liquibase.logLevel", &profile.log_level),
            ] {
                if !value.is_empty() {
                    properties
                        .write(key, value)
                        .map_err(|e| format!("Запись настроек Liquibase — {e}"))?;
                }
            }
            properties
                .flush()
                .map_err(|e| format!("Запись настроек Liquibase — {e}"))?;
            let cli =
                self.cli_arguments(&executable, &defaults, scratch.path(), &connection.filters)?;
            command
                .current_dir(directory)
                .args(cli.arguments)
                .env("LIQUIBASE_COMMAND_URL", &profile.url)
                .env("LIQUIBASE_COMMAND_USERNAME", &profile.username)
                .env("LIQUIBASE_COMMAND_PASSWORD", connection.password.as_str());
            password = &connection.password;
            for (key, value) in cli.filters {
                command.env(key, value);
            }
            if !profile.log_file.is_empty() {
                let target = directory.join(&profile.log_file);
                log = Some(open_log(&target)?);
                command.env("LIQUIBASE_LOG_FILE", &raw_log);
            }
            if self.operation == Operation::Preview {
                command.env("LIQUIBASE_OUTPUT_FILE", &raw_sql);
            }
        } else {
            drop(file);
            command.arg("--version");
        }

        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Запуск Liquibase — {e}"))?;
        let stdout = child.stdout.take().ok_or("Вывод Liquibase недоступен.")?;
        let stderr = child
            .stderr
            .take()
            .ok_or("Диагностика Liquibase недоступна.")?;
        let (status, stdout, stderr) = thread::scope(|scope| {
            let stdout = scope.spawn(|| relay(stdout, password, false, publish));
            let stderr = scope.spawn(|| relay(stderr, password, true, publish));
            (child.wait(), stdout.join(), stderr.join())
        });
        let status = status.map_err(|e| format!("Ожидание Liquibase — {e}"))?;
        let finish = || -> Result<Option<Arc<TempPath>>> {
            if let Some(mut log) = log {
                match File::open(&raw_log) {
                    Ok(source) => redact_file(source, &mut log, password, |_| {})
                        .and_then(|_| log.sync_all())
                        .map_err(|e| format!("Запись журнала Liquibase — {e}"))?,
                    Err(e) if !status.success() && e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("Чтение журнала Liquibase — {e}")),
                }
            }
            for stream in [stdout, stderr] {
                stream
                    .map_err(|_| "Обработка вывода Liquibase прервана.")?
                    .map_err(|e| format!("Чтение вывода Liquibase — {e}"))?;
            }
            if self.operation != Operation::Preview || !status.success() {
                return Ok(None);
            }
            let source =
                File::open(raw_sql).map_err(|e| format!("Чтение SQL предпросмотра — {e}"))?;
            let mut sql = NamedTempFile::new().map_err(|e| format!("Подготовка SQL — {e}"))?;
            let mut remaining = DISPLAY_LIMIT;
            redact_file(source, &mut sql, password, |text| {
                show_chunk(publish, false, text, &mut remaining);
            })
            .map_err(|e| format!("Подготовка SQL — {e}"))?;
            Ok(Some(Arc::new(sql.into_temp_path())))
        };
        let message = format!("{} — {}", self.operation.title(), status);
        match finish() {
            Ok(sql) => Ok(RunResult {
                success: status.success(),
                message,
                sql,
            }),
            Err(e) => Err(format!("{message}. {e}")),
        }
    }

    fn cli_arguments<'a>(
        &self,
        executable: &Path,
        defaults: &Path,
        directory: &Path,
        filters: &'a Filters,
    ) -> Result<CliArguments<'a>> {
        let mut command = match self.operation {
            Operation::Validate => "validate",
            Operation::Status => "status",
            Operation::Preview => "update-sql",
            Operation::Update => "update",
            Operation::Version => {
                return Err("Для проверки версии используется отдельная команда.".into());
            }
        };
        let probe = |name: &str| -> Result<String> {
            // Probe only the installed CLI syntax. The probe has no connection credentials.
            let output = isolated_command(executable, defaults)
                .current_dir(directory)
                .stdin(Stdio::null())
                .args([name, "--help"])
                .output()
                .map_err(|e| format!("Проверка параметров Liquibase — {e}"))?;
            if output.status.success() {
                Ok(String::from_utf8_lossy(&output.stdout).into_owned())
            } else {
                Ok(String::new())
            }
        };
        let mut help = probe(command)?;
        if self.operation == Operation::Preview && !help.contains("LIQUIBASE_COMMAND_PASSWORD") {
            command = "updateSQL";
            help = probe(command)?;
        }
        if !help.contains("LIQUIBASE_COMMAND_PASSWORD") {
            return Err(format!(
                "Установленный Liquibase не объявляет поддержку {command} с паролем через окружение. Проверьте версию."
            ));
        }
        let mut arguments = vec![command];
        if self.operation == Operation::Status {
            arguments.push("--verbose");
        }
        let mut environment = Vec::new();
        for (value, names, title) in [
            (
                filters.labels.trim(),
                ["LIQUIBASE_COMMAND_LABEL_FILTER", "LIQUIBASE_COMMAND_LABELS"],
                "меток",
            ),
            (
                filters.contexts.trim(),
                [
                    "LIQUIBASE_COMMAND_CONTEXT_FILTER",
                    "LIQUIBASE_COMMAND_CONTEXTS",
                ],
                "контекстов",
            ),
        ] {
            if !value.is_empty() {
                let name = names
                    .into_iter()
                    .find(|name| help.contains(name))
                    .ok_or_else(|| {
                        format!(
                            "{command} в установленном Liquibase не поддерживает фильтр {title}."
                        )
                    })?;
                environment.push((name, value));
            }
        }
        Ok(CliArguments {
            arguments,
            filters: environment,
        })
    }
}

struct CliArguments<'a> {
    arguments: Vec<&'static str>,
    filters: Vec<(&'static str, &'a str)>,
}

fn find_executable(configured: &str) -> Result<PathBuf> {
    let path = if configured.is_empty() {
        let names: &[&str] = if cfg!(windows) {
            &["liquibase.exe", "liquibase.bat"]
        } else {
            &["liquibase"]
        };
        env::var_os("PATH")
            .into_iter()
            .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
            .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
            .find(|path| is_executable(path))
            .ok_or("Liquibase не найден в PATH. Укажите путь в настройках.")?
    } else {
        PathBuf::from(configured)
    };
    let path = std::path::absolute(path).map_err(|e| format!("Путь к Liquibase — {e}"))?;
    if !is_executable(&path) {
        return Err(format!(
            "Файл Liquibase недоступен для запуска — {}",
            path.display()
        ));
    }
    #[cfg(windows)]
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bat"))
        && path
            .to_string_lossy()
            .contains(['%', '!', '"', '^', '&', '|', '<', '>', '(', ')', '\r', '\n'])
    {
        return Err(
            "Путь к liquibase.bat содержит символы подстановки командной строки Windows.".into(),
        );
    }
    Ok(path)
}

fn is_executable(path: &Path) -> bool {
    path.metadata().is_ok_and(|metadata| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        metadata.is_file()
    })
}

fn isolated_command(executable: &Path, defaults: &Path) -> Command {
    let mut command = Command::new(executable);
    for (name, _) in env::vars_os() {
        let key = name.to_string_lossy().to_ascii_uppercase();
        if key.starts_with("LIQUIBASE_")
            || matches!(
                key.as_str(),
                "JAVA_OPTS"
                    | "JAVA_TOOL_OPTIONS"
                    | "_JAVA_OPTIONS"
                    | "JDK_JAVA_OPTIONS"
                    | "JAVA_ARGS"
                    | "JAVA_OPTIONS"
                    | "JVM_OPTS"
                    | "BASH_ENV"
                    | "ENV"
                    | "CLASSPATH"
                    | "CLASSPATH_PREFIX"
            )
        {
            command.env_remove(name);
        }
    }
    // Rust launches .bat with cmd.exe. Keep data paths out of that command line.
    if cfg!(windows) {
        command.env("LIQUIBASE_DEFAULTS_FILE", defaults);
    } else {
        let mut arg = OsString::from("--defaults-file=");
        arg.push(defaults);
        command.arg(arg);
    }
    command.env("LIQUIBASE_SHOW_BANNER", "false");
    command
}

fn open_log(path: &Path) -> Result<File> {
    if path.exists() && !path.is_file() {
        return Err("Путь журнала Liquibase должен указывать на обычный файл.".into());
    }
    OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .map_err(|e| format!("Открытие журнала Liquibase — {e}"))
}

fn relay(
    input: impl io::Read,
    password: &str,
    is_error: bool,
    publish: &impl Fn(Event),
) -> io::Result<()> {
    let mut remaining = DISPLAY_LIMIT;
    redact_file(input, &mut io::sink(), password, |text| {
        show_chunk(publish, is_error, text, &mut remaining);
    })
}

fn redact_file(
    input: impl io::Read,
    output: &mut impl Write,
    password: &str,
    mut display: impl FnMut(String),
) -> io::Result<()> {
    let mut reader = BufReader::new(input);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? != 0 {
        let text = sanitize(&String::from_utf8_lossy(&line), password);
        output.write_all(text.as_bytes())?;
        display(text);
        line.clear();
    }
    Ok(())
}

fn show_chunk(publish: &impl Fn(Event), is_error: bool, mut text: String, remaining: &mut usize) {
    if *remaining == 0 {
        return;
    }
    let truncated = text.len() > *remaining;
    text.truncate(text.floor_char_boundary(text.len().min(*remaining)));
    *remaining -= text.len();
    if truncated || *remaining == 0 {
        *remaining = 0;
        text.push_str("\n[Вывод ограничен]\n");
    }
    publish(Event::Output { is_error, text });
}

fn sanitize(text: &str, password: &str) -> String {
    let mut text = masked_url(text);
    if !password.is_empty() {
        text = text.replace(password, HIDDEN);
    }
    text
}

pub(super) fn masked_url(text: &str) -> String {
    let mut result = String::new();
    let mut tail = text;
    while let Some(start) = tail.to_ascii_lowercase().find("jdbc:") {
        result.push_str(&tail[..start]);
        tail = &tail[start..];
        let end = tail
            .find(['\n', '\r', '\t', '\'', '"', '<', '>'])
            .unwrap_or(tail.len());
        let candidate = &tail[..end];
        let lower = candidate.to_ascii_lowercase();
        let credential_parameter = lower.split(['?', '&', ';']).skip(1).any(|part| {
            part.split_once('=').is_some_and(|(key, _)| {
                let key = key.trim();
                key.contains("password")
                    || key.contains("token")
                    || matches!(key, "pwd" | "user" | "username" | "user id")
            })
        });
        let userinfo = candidate.split_once("://").is_some_and(|(_, rest)| {
            rest.split(['/', '?', ';', ' '])
                .next()
                .is_some_and(|authority| authority.contains('@'))
        });
        let oracle_login = lower.strip_prefix("jdbc:oracle:thin:").is_some_and(|rest| {
            rest.split_once('@')
                .is_some_and(|(login, _)| !login.is_empty())
        });
        result.push_str(if credential_parameter || userinfo || oracle_login {
            HIDDEN
        } else {
            candidate
        });
        tail = &tail[end..];
    }
    result.push_str(tail);
    result
}
