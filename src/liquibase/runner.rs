//! Runs the configured Liquibase installation with an isolated configuration.

use super::{Event, Filters, Operation, Profile, Result, RunResult, Secret};
use std::{
    env,
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{ChildStderr, Command, ExitStatus, Stdio},
    sync::{Arc, mpsc},
    thread,
};
use tempfile::{NamedTempFile, TempPath};

use super::redaction::sanitize;

const DISPLAY_LIMIT: usize = 512 * 1024;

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
        let mut scratch = tempfile::Builder::new();
        scratch.prefix("liquibase-editor-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Liquibase owns its intermediate SQL and log until they can be redacted.
            scratch.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let scratch = scratch
            .tempdir()
            .map_err(|e| format!("Рабочие файлы Liquibase — {e}"))?;
        let defaults = scratch.path().join("liquibase.properties");
        let file = File::create(&defaults).map_err(|e| format!("Файл настроек Liquibase — {e}"))?;
        let mut command = isolated_command(&executable, &defaults);
        command.current_dir(scratch.path());
        let mut log = None;
        let raw_log = scratch.path().join("liquibase.log");
        let raw_sql = scratch.path().join("preview.sql");
        let mut password = "";
        let mut log_target = None;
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
                log_target = Some(target);
                command.env("LIQUIBASE_LOG_FILE", &raw_log);
            }
            if self.operation == Operation::Preview {
                command.env("LIQUIBASE_OUTPUT_FILE", &raw_sql);
            }
        } else {
            drop(file);
            command.arg("--version");
        }

        // The launcher can print file destinations. Only expose paths to cleaned output.
        let relay_output = |event| {
            let Event::Output { is_error, mut text } = event else {
                return;
            };
            if let Some(target) = &log_target {
                text = text.replace(
                    raw_log.to_string_lossy().as_ref(),
                    &sanitize(&target.to_string_lossy(), password),
                );
            }
            text = text.replace(
                raw_sql.to_string_lossy().as_ref(),
                "предпросмотр в редакторе",
            );
            publish(Event::Output { is_error, text });
        };
        let (status, stream_errors) = capture(command, password, &relay_output)?;
        let diagnostic = |message: String| {
            publish(Event::Output {
                is_error: true,
                text: format!("{}\n", sanitize(&message, password)),
            })
        };
        for message in stream_errors {
            diagnostic(message);
        }
        if let Some(mut log) = log {
            let result = File::open(&raw_log);
            match result {
                Ok(source) => {
                    if let Err(e) =
                        redact_file(source, &mut log, password, |_| {}).and_then(|_| log.sync_all())
                    {
                        diagnostic(format!("Запись журнала Liquibase — {e}"));
                    }
                }
                Err(e) if !status.success() && e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => diagnostic(format!("Чтение журнала Liquibase — {e}")),
            }
        }
        let sql = if self.operation == Operation::Preview && status.success() {
            match preview(&raw_sql, password, publish) {
                Ok(sql) => Some(sql),
                Err(error) => {
                    diagnostic(error);
                    None
                }
            }
        } else {
            None
        };
        Ok(RunResult {
            success: status.success(),
            message: format!("{} — {status}", self.operation.title()),
            sql,
        })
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
        let mut reason = String::new();
        let mut probe = |name: &str| -> Result<String> {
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
                reason = format!(
                    "{} {}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                );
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
                "Установленный Liquibase не объявляет поддержку {command} с паролем через окружение. Проверьте версию. {reason}"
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
            .contains(['%', '!', '"', '^', '&', '|', '<', '>', '\r', '\n'])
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
    #[cfg(not(windows))]
    if let Ok(launcher) = executable.canonicalize()
        && let Some(home) = launcher
            .ancestors()
            .skip(1)
            .take(2)
            .find(|dir| dir.join("internal/lib/liquibase-core.jar").is_file())
    {
        // Packaged launchers can live in bin/ while the libraries live one level up.
        command.env("LIQUIBASE_HOME", home);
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

fn capture(
    mut command: Command,
    password: &str,
    publish: &(impl Fn(Event) + Sync),
) -> Result<(ExitStatus, Vec<String>)> {
    thread::scope(|scope| {
        let (send, receive) = mpsc::sync_channel::<ChildStderr>(1);
        // Arrange both readers before launching any command that can change the database.
        let stderr = thread::Builder::new()
            .name("liquibase-stderr".into())
            .spawn_scoped(scope, move || {
                receive
                    .recv()
                    .map_or(Ok(()), |input| relay(input, password, true, publish))
            })
            .map_err(|e| format!("Запуск чтения диагностики Liquibase — {e}"))?;
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Запуск Liquibase — {e}"))?;
        let mut errors = Vec::new();
        if child
            .stderr
            .take()
            .is_none_or(|pipe| send.send(pipe).is_err())
        {
            errors.push("Диагностика Liquibase недоступна.".into());
        }
        drop(send);
        match child.stdout.take() {
            Some(pipe) => {
                if let Err(error) = relay(pipe, password, false, publish) {
                    errors.push(format!("Чтение вывода Liquibase — {error}"));
                }
            }
            None => errors.push("Вывод Liquibase недоступен.".into()),
        }
        let status = child
            .wait()
            .map_err(|e| format!("Ожидание Liquibase — {e}"))?;
        match stderr.join() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => errors.push(format!("Чтение диагностики Liquibase — {e}")),
            Err(_) => errors.push("Чтение диагностики Liquibase прервано.".into()),
        }
        Ok((status, errors))
    })
}

fn preview(path: &Path, password: &str, publish: &impl Fn(Event)) -> Result<Arc<TempPath>> {
    let source = File::open(path).map_err(|e| format!("Чтение SQL предпросмотра — {e}"))?;
    let mut sql = NamedTempFile::new().map_err(|e| format!("Подготовка SQL — {e}"))?;
    let mut remaining = DISPLAY_LIMIT;
    let redacted = redact_file(source, &mut sql, password, |text| {
        show_chunk(publish, false, text, &mut remaining);
    })
    .map_err(|e| format!("Подготовка SQL — {e}"))?;
    if redacted {
        let note = "В SQL-предпросмотре скрыты фрагменты с реквизитами. Проверьте файл перед использованием.";
        writeln!(sql, "\n-- {note}").map_err(|e| format!("Подготовка SQL — {e}"))?;
        publish(Event::Output {
            is_error: true,
            text: format!("{note}\n"),
        });
    }
    Ok(Arc::new(sql.into_temp_path()))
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
    .map(|_| ())
}

fn redact_file(
    input: impl io::Read,
    output: &mut impl Write,
    password: &str,
    mut display: impl FnMut(String),
) -> io::Result<bool> {
    let mut reader = BufReader::new(input);
    let mut line = Vec::new();
    let mut changed = false;
    while reader.read_until(b'\n', &mut line)? != 0 {
        let original = String::from_utf8_lossy(&line);
        let text = sanitize(&original, password);
        changed |= text != original;
        output.write_all(text.as_bytes())?;
        display(text);
        line.clear();
    }
    Ok(changed)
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
