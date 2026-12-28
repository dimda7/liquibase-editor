use super::*;
use std::{fs, sync::mpsc, time::Duration};

#[cfg(unix)]
#[test]
fn saved_profile_runs_preview_from_its_working_directory() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let master = root.join("grom/master.xml");
    fs::create_dir(master.parent().unwrap()).unwrap();
    fs::write(&master, "<databaseChangeLog/>").unwrap();
    let cli = root.join("liquibase");
    fs::write(
        &cli,
        r#"#!/bin/sh
set -eu
if [ "${3-}" = --help ]; then
    printf '%s\n' LIQUIBASE_COMMAND_PASSWORD LIQUIBASE_COMMAND_LABEL_FILTER
    exit
fi
[ "$2" = update-sql ]
[ -f ./grom/master.xml ]
[ "$LIQUIBASE_COMMAND_URL" = jdbc:postgresql://fixture/test ]
[ "$LIQUIBASE_COMMAND_PASSWORD" = fixture-secret ]
[ "$LIQUIBASE_COMMAND_LABEL_FILTER" = GROM-7 ]
defaults=${1#--defaults-file=}
grep -Fx 'changelog-file=./grom/master.xml' "$defaults" >/dev/null
! grep -F fixture-secret "$defaults"
printf '%s\n' 'select 7;' '-- jdbc:mysql://address=(host=db)(user=alice)(password=url-secret)/app' '-- fixture-secret' >"$LIQUIBASE_OUTPUT_FILE"
test "$(stat -c '%a' "$(dirname "$defaults")")" = 700
printf '%s\n' 'diagnostic fixture-secret' >&2
"#,
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();

    let mut db = Storage::open(&root.join("profiles.db")).unwrap();
    let mut service = Service::default();
    let (sender, receiver) = mpsc::channel();
    let publish = move |event| sender.send(event).unwrap();
    let mut profile = Profile::for_project(&master);
    profile.name = "Fixture".into();
    profile.url = "jdbc:postgresql://fixture/test".into();
    profile.username = "tester".into();
    service.handle(
        &mut db,
        Request::Save {
            master: master.clone(),
            profile,
            password: Some(Secret::new("fixture-secret".into())),
            remember: false,
        },
        publish.clone(),
    );
    let Event::Saved { profile, .. } = receiver.recv().unwrap() else {
        panic!("expected a saved profile");
    };
    service.handle(
        &mut db,
        Request::SetExecutable(cli.to_str().unwrap().into()),
        publish.clone(),
    );
    assert!(matches!(
        receiver.recv().unwrap(),
        Event::ExecutableSaved(_)
    ));
    service.handle(
        &mut db,
        Request::Run {
            master,
            profile_id: profile.id,
            operation: Operation::Preview,
            filters: Filters {
                labels: "GROM-7".into(),
                contexts: String::new(),
            },
        },
        publish,
    );
    let mut stdout = String::new();
    let mut stderr = String::new();
    let sql = loop {
        match receiver.recv_timeout(Duration::from_secs(5)).unwrap() {
            Event::Output { is_error, text } if is_error => stderr.push_str(&text),
            Event::Output { text, .. } => stdout.push_str(&text),
            Event::Finished(result) => {
                assert!(result.success, "{}", result.message);
                break result.sql.expect("SQL from a successful preview");
            }
            _ => panic!("unexpected event"),
        }
    };
    let cleaned = "select 7;\n-- [скрыто]\n-- [скрыто]\n";
    assert_eq!(stdout, cleaned);
    assert!(stderr.starts_with("diagnostic [скрыто]\n"));
    assert!(stderr.contains("В SQL-предпросмотре скрыты"));
    assert!(!stderr.contains("fixture-secret"));
    let target = root.join("preview.sql");
    let (tx, rx) = mpsc::channel();
    let publish = move |event| tx.send(event).unwrap();
    service.handle(
        &mut db,
        Request::Export {
            sql: sql.clone(),
            destination: target.clone(),
        },
        publish.clone(),
    );
    assert!(matches!(rx.recv().unwrap(), Event::Exported));
    let exported = fs::read_to_string(&target).unwrap();
    assert!(exported.starts_with(cleaned));
    assert!(exported.contains("-- В SQL-предпросмотре скрыты"));
    assert!(!exported.contains("url-secret"));
    assert!(!exported.contains("fixture-secret"));
    service.handle(
        &mut db,
        Request::Export {
            sql,
            destination: target.clone(),
        },
        publish,
    );
    assert!(matches!(rx.recv().unwrap(), Event::Failed(_)));
    assert_eq!(fs::read_to_string(target).unwrap(), exported);
}

#[test]
fn imports_and_reopens_profiles_across_projects_and_recovers_unavailable_password() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let db_path = root.join("settings.db");
    let first = root.join("first/master.xml");
    let second = root.join("second/master.xml");
    for master in [&first, &second] {
        fs::create_dir(master.parent().unwrap()).unwrap();
        fs::write(master, "<databaseChangeLog/>").unwrap();
    }
    let previous = rusqlite::Connection::open(&db_path).unwrap();
    previous
        .execute_batch(
            "
        CREATE TABLE schema_version(version INTEGER PRIMARY KEY);
        INSERT INTO schema_version VALUES(1);
        CREATE TABLE settings(id INTEGER PRIMARY KEY, data TEXT NOT NULL);
        INSERT INTO settings VALUES(1,'<Preferences><width>850</width></Preferences>');
        CREATE TABLE drafts(project TEXT, version TEXT, data TEXT, PRIMARY KEY(project,version));
        INSERT INTO drafts VALUES('previous','v1','<Form><number>42</number></Form>');
    ",
        )
        .unwrap();
    drop(previous);

    let props = root.join("ТК.properties");
    fs::write(
        &props,
        concat!(
            "changelog-file=./first/master.xml\n",
            "url=jdbc:postgresql://fixture/test\n",
            "username=тест\n",
            "password=новый-секрет\n",
            "liquibaseSchemaName=version\n",
            "log-file=logs/тк.log\n",
            "log-level=WARNING\n",
        ),
    )
    .unwrap();

    let (tx, rx) = mpsc::channel();
    let publish = move |event| tx.send(event).unwrap();
    let mut db = Storage::open(&db_path).unwrap();
    assert_eq!(db.preferences().unwrap().width, 850.);
    assert_eq!(db.form("previous", "v1").unwrap().number, "42");
    let mut service = Service::default();
    service.handle(
        &mut db,
        Request::Import {
            path: props,
            master: first.clone(),
        },
        publish.clone(),
    );
    let Event::Imported { profile, password } = rx.recv_timeout(Duration::from_secs(3)).unwrap()
    else {
        panic!("expected imported fields");
    };
    assert_eq!(profile.username, "тест");
    assert_eq!(&*password, "новый-секрет");
    assert_eq!(profile.directory, root.to_str().unwrap());
    assert_eq!(profile.log_file, "logs/тк.log");
    assert_eq!(profile.schema, "version");
    assert_eq!(profile.log_level, "WARNING");

    let saved =
        |service: &mut Service, db: &mut Storage, master: &Path, profile: Profile, password| {
            service.handle(
                db,
                Request::Save {
                    master: master.into(),
                    profile,
                    password,
                    remember: false,
                },
                publish.clone(),
            );
            let Event::Saved { profile, .. } = rx.recv_timeout(Duration::from_secs(3)).unwrap()
            else {
                panic!("expected saved profile");
            };
            profile
        };
    let mut tk = saved(
        &mut service,
        &mut db,
        &first,
        profile.clone(),
        Some(password),
    );
    tk.name = "Тестовый контур".into();
    tk = saved(&mut service, &mut db, &first, tk, None);
    let prod = Profile {
        name: "Прод".into(),
        ..profile
    };
    saved(
        &mut service,
        &mut db,
        &first,
        prod.clone(),
        Some(Secret::default()),
    );
    saved(
        &mut service,
        &mut db,
        &second,
        Profile {
            name: prod.name,
            url: prod.url,
            username: prod.username,
            ..Profile::for_project(&second)
        },
        Some(Secret::default()),
    );
    assert!(
        !fs::read(&db_path)
            .unwrap()
            .windows("новый-секрет".len())
            .any(|chunk| chunk == "новый-секрет".as_bytes())
    );
    drop(db);

    // Simulate a credential copied from a different OS in a portable database.
    let external = rusqlite::Connection::open(&db_path).unwrap();
    external
        .execute(
            "UPDATE liquibase_profiles SET credential=? WHERE id=?",
            rusqlite::params![b"foreign-credential".as_slice(), tk.id],
        )
        .unwrap();
    drop(external);
    let mut db = Storage::open(&db_path).unwrap();
    let mut service = Service::default();
    for (master, expected) in [
        (&first, vec!["Прод", "Тестовый контур"]),
        (&second, vec!["Прод"]),
    ] {
        service.handle(
            &mut db,
            Request::Load(Some(master.clone())),
            publish.clone(),
        );
        let Event::Loaded { profiles, .. } = rx.recv_timeout(Duration::from_secs(3)).unwrap()
        else {
            panic!("expected reopened profiles");
        };
        assert_eq!(
            profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            expected
        );
    }
    service.handle(
        &mut db,
        Request::Run {
            master: first.clone(),
            profile_id: tk.id,
            operation: Operation::Validate,
            filters: Filters::default(),
        },
        publish.clone(),
    );
    let Event::Finished(result) = rx.recv_timeout(Duration::from_secs(3)).unwrap() else {
        panic!("expected unavailable password error");
    };
    assert!(!result.success && result.message.contains("пароль в профиле"));
    saved(
        &mut service,
        &mut db,
        &first,
        tk,
        Some(Secret::new("новый-секрет".into())),
    );
    let moved = root.join("moved/first/master.xml");
    fs::create_dir_all(moved.parent().unwrap()).unwrap();
    fs::copy(&first, &moved).unwrap();
    service.handle(&mut db, Request::Load(Some(moved.clone())), publish.clone());
    assert!(
        matches!(rx.recv().unwrap(), Event::Loaded { profiles, previous_projects, .. }
        if profiles.is_empty() && previous_projects.contains(&first.to_string_lossy().into_owned()))
    );
    service.handle(
        &mut db,
        Request::CopyProfiles {
            previous: first.to_string_lossy().into_owned(),
            master: moved.clone(),
        },
        publish.clone(),
    );
    let Event::Copied(profiles) = rx.recv().unwrap() else {
        panic!("expected copied profiles")
    };
    assert_eq!(profiles.len(), 2);
    assert_eq!(profiles[0].changelog, "./first/master.xml");
    assert_eq!(profiles[0].directory, root.join("moved").to_string_lossy());
    assert_eq!(profiles[0].url, "jdbc:postgresql://fixture/test");
    service.handle(
        &mut db,
        Request::Run {
            master: moved,
            profile_id: profiles[0].id,
            operation: Operation::Validate,
            filters: Filters::default(),
        },
        publish,
    );
    assert!(
        matches!(rx.recv().unwrap(), Event::Finished(result) if result.message.contains("пароль в профиле"))
    );
}

#[test]
fn runs_fixed_cli_commands_in_isolation_and_rejects_concurrent_runs() {
    use std::{env, os::unix::fs::PermissionsExt, process::Command};

    // Run the scenario in its own process so the inherited settings do not affect other tests.
    if env::var_os("EDITOR_LIQUIBASE_TEST_INHERITANCE").is_none() {
        let directory = tempfile::tempdir().unwrap();
        let mut paths = vec![directory.path().to_owned()];
        paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
        let output = Command::new(env::current_exe().unwrap())
            .args(["--exact", "liquibase::tests::runs_fixed_cli_commands_in_isolation_and_rejects_concurrent_runs", "--nocapture"])
            .env("EDITOR_LIQUIBASE_TEST_INHERITANCE", directory.path())
            .env("PATH", env::join_paths(paths).unwrap())
            .env("LIQUIBASE_COMMAND_UPDATE_URL", "jdbc:postgresql://wrong/prod")
            .env("LIQUIBASE_COMMAND_CONTEXT_FILTER", "wrong")
            .env("LIQUIBASE_LIQUIBASE_SCHEMA_NAME", "wrong")
            .env("LIQUIBASE_COMMAND_CHANGELOG_FILE", "wrong.xml")
            .env("LIQUIBASE_DEFAULTS_FILE", "wrong.properties")
            .env("JAVA_OPTS", "-Dliquibase.command.url=wrong")
            .env("LIQUIBASE_HOME", directory.path().join("wrong-installation"))
            .output().unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let root = PathBuf::from(env::var_os("EDITOR_LIQUIBASE_TEST_INHERITANCE").unwrap());
    let master = root.join("master.xml");
    fs::write(&master, "<databaseChangeLog/>").unwrap();
    let cli = root.join("liquibase");
    fs::write(&cli, r#"#!/bin/sh
set -eu
[ -z "${LIQUIBASE_COMMAND_UPDATE_URL+x}${LIQUIBASE_COMMAND_CHANGELOG_FILE+x}${JAVA_OPTS+x}" ]
case "$2" in
--version)
    [ -z "${LIQUIBASE_COMMAND_URL+x}${LIQUIBASE_COMMAND_PASSWORD+x}" ]
    echo "Fixture Liquibase 4.33"
    exit
    ;;
esac
if [ "${3-}" = --help ]; then
    [ -z "${LIQUIBASE_COMMAND_PASSWORD+x}" ]
    echo 'LIQUIBASE_COMMAND_PASSWORD LIQUIBASE_COMMAND_CONTEXT_FILTER'
    exit
fi
defaults=${1#--defaults-file=}
grep -Fx 'liquibase.liquibaseSchemaName=fixture_schema' "$defaults" >/dev/null
[ "$LIQUIBASE_COMMAND_URL" = "jdbc:postgresql://fixture/test" ]
[ "$LIQUIBASE_COMMAND_CONTEXT_FILTER" = "test and !prod" ]
[ "$LIQUIBASE_COMMAND_PASSWORD" = "fixture-secret" ]
case "$2" in
validate)
    echo checking
    retries=0
    while [ ! -f continue ] && [ "$retries" -lt 200 ]; do sleep .05; retries=$((retries + 1)); done
    [ -f continue ]
    ;;
status)
    [ "$3" = --verbose ]
    printf '%s\n' 'status fixture-secret' >&2
    exit 7
    ;;
update)
    echo applied
    if [ -f skip-log ]; then exit 0; fi
    ;;
*) exit 9 ;;
esac
printf '%s\n' 'jdbc:postgresql://fixture/test?password=other-secret; fixture-secret' >"$LIQUIBASE_LOG_FILE"
"#).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();

    let mut db = Storage::open(&root.join("settings.db")).unwrap();
    let mut service = Service::default();
    let (tx, rx) = mpsc::channel();
    let publish = move |event| tx.send(event).unwrap();
    let recv = || rx.recv_timeout(Duration::from_secs(8)).unwrap();
    let mut profile = Profile::for_project(&master);
    profile.directory = root.to_string_lossy().into_owned();
    profile.changelog = "./master.xml".into();
    profile.name = "Тест".into();
    profile.url = "jdbc:postgresql://fixture/test".into();
    profile.username = "tester".into();
    profile.schema = "fixture_schema".into();
    profile.log_file = "fixture.log".into();
    let save = |profile, remember| Request::Save {
        master: master.clone(),
        profile,
        password: Some(Secret::new("fixture-secret".into())),
        remember,
    };
    service.handle(&mut db, save(profile, true), publish.clone());
    let Event::Saved {
        profile,
        warning: None,
    } = recv()
    else {
        panic!("expected saved profile with OS-protected password")
    };
    let database = root.join("settings.db");
    drop(db);
    let raw = fs::read(&database).unwrap();
    assert!(raw.windows(4).any(|v| v == b"LB1L"));
    assert!(!raw.windows(14).any(|v| v == b"fixture-secret"));
    let mut db = Storage::open(&database).unwrap();
    let mut service = Service::default();
    let request = |operation| Request::Run {
        master: master.clone(),
        profile_id: profile.id,
        operation,
        filters: Filters {
            contexts: "test and !prod".into(),
            ..Filters::default()
        },
    };
    let finished = |expected, snippet: &str| loop {
        match recv() {
            Event::Finished(result) => {
                assert_eq!(result.success, expected, "{}", result.message);
                assert!(result.message.contains(snippet), "{}", result.message);
                break;
            }
            Event::Output { text, .. } => assert!(!text.contains("fixture-secret"), "{text}"),
            _ => panic!("unexpected event"),
        }
    };

    service.handle(
        &mut db,
        Request::CheckVersion(String::new()),
        publish.clone(),
    );
    finished(true, "--version");
    service.handle(&mut db, request(Operation::Validate), publish.clone());
    let Event::Output { text, .. } = recv() else {
        panic!("expected live output")
    };
    assert_eq!(text, "checking\n");
    service.handle(&mut db, request(Operation::Update), publish.clone());
    assert!(matches!(recv(), Event::Rejected(error) if error.contains("Дождитесь")));
    fs::write(root.join("continue"), "").unwrap();
    finished(true, "validate");
    service.handle(&mut db, request(Operation::Status), publish.clone());
    finished(false, "7");
    service.handle(&mut db, request(Operation::Update), publish.clone());
    finished(true, "update");
    let log = fs::read_to_string(root.join("fixture.log")).unwrap();
    assert!(log.contains("[скрыто]"));
    assert!(!log.contains("secret"), "{log}");

    fs::write(root.join("skip-log"), "").unwrap();
    service.handle(&mut db, request(Operation::Update), publish.clone());
    let mut logged_error = false;
    loop {
        match recv() {
            Event::Output {
                is_error: true,
                text,
            } => logged_error |= text.contains("Чтение журнала Liquibase"),
            Event::Output { .. } => {}
            Event::Finished(result) => {
                assert!(result.success, "{}", result.message);
                break;
            }
            _ => panic!("expected update outcome"),
        }
    }
    assert!(logged_error);

    service.handle(
        &mut db,
        Request::SetExecutable(root.join("missing").to_string_lossy().into_owned()),
        publish.clone(),
    );
    assert!(matches!(recv(), Event::ExecutableSaved(_)));
    service.handle(&mut db, request(Operation::Update), publish.clone());
    finished(false, "недоступен");
    service.handle(&mut db, save(profile.clone(), false), publish.clone());
    assert!(matches!(recv(), Event::Saved { .. }));
    let mut restarted = Service::default();
    restarted.handle(&mut db, request(Operation::Status), publish);
    finished(false, "пароль в профиле");
}
