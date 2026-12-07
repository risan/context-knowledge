mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Output;

use ck::model::{
    self, Action, Author, Change, Link, Quote, RecordContent, RecordState, Source, Status,
};
use ck::portable::format;
use ck::store::{Store, StoredRecord};
use common::{TestServer, base_command, ck_bin, run_with_timeout};

const REPO: &str = "github.com/acme/api";

fn at(text: &str) -> jiff::Timestamp {
    text.parse().unwrap()
}

fn content(kind: &str, title: &str, body: &str, scope: &str) -> RecordContent {
    RecordContent {
        kind: kind.to_string(),
        title: title.to_string(),
        body: body.to_string(),
        aliases: Vec::new(),
        scope: scope.to_string(),
        valid_from: None,
        valid_until: None,
    }
}

fn add_change() -> Change {
    Change {
        action: Action::Add,
        device: Some("seed".to_string()),
        restored_from: None,
    }
}

fn edit_change(action: Action, restored_from: Option<i64>) -> Change {
    Change {
        action,
        device: Some("seed".to_string()),
        restored_from,
    }
}

fn create(store: &mut Store, title: &str, body: &str, scope: &str) -> StoredRecord {
    store
        .create_record(
            RecordState::new_from_client(content("fact", title, body, scope), "seed", model::now()),
            &add_change(),
        )
        .unwrap()
}

fn edit(
    store: &mut Store,
    record: &StoredRecord,
    state: RecordState,
    action: Action,
    restored_from: Option<i64>,
) -> StoredRecord {
    store
        .write_version(
            &record.id,
            record.version,
            state,
            &edit_change(action, restored_from),
        )
        .unwrap()
        .record
}

fn edit_body(store: &mut Store, record: &StoredRecord, body: &str) -> StoredRecord {
    let mut state = record.state.clone();
    state.content.body = body.to_string();

    edit(store, record, state, Action::Edit, None)
}

struct Seeded {
    deploy: String,
    kafka: String,
    check: String,
    left: String,
    right: String,
    old: String,
    empty: String,
}

fn seed_rich_store(store: &mut Store) -> Seeded {
    let now = model::now();

    let mut deploy_content = content(
        "procedure",
        "Deploy policy",
        "Deploys happen on Fridays.\n+++\nnot a fence",
        "global",
    );
    deploy_content.aliases = vec!["release policy".to_string()];
    let mut deploy = store
        .create_record(
            RecordState::new_from_client(deploy_content, "seed", now),
            &add_change(),
        )
        .unwrap();
    deploy = edit_body(store, &deploy, "\nDeploys happen on Thursdays.\n---\nend");
    let confirmed = deploy
        .state
        .owner_confirm(Some("checked with ops".to_string()), now);
    deploy = edit(store, &deploy, confirmed, Action::Confirm, None);
    let first = store.get_version(&deploy.id, 1).unwrap().unwrap().state;
    deploy = edit(store, &deploy, first, Action::Restore, Some(1));

    let mut kafka_content = content(
        "fact",
        "Kafka retention \"7 days\" | ünïcode",
        "Kafka keeps messages seven days.",
        REPO,
    );
    kafka_content.aliases = vec!["retention".to_string()];
    kafka_content.valid_from = Some(at("2026-11-01T00:00:00Z"));
    kafka_content.valid_until = Some(at("2026-11-30T00:00:00Z"));
    let mut kafka = store
        .create_record(
            RecordState::new_from_client(kafka_content, "seed", now),
            &add_change(),
        )
        .unwrap();
    let mut kafka_state = kafka.state.clone();
    kafka_state.sources.push(Source::Session {
        harness: "claude".to_string(),
        session: "s-1".to_string(),
        quotes: vec![
            Quote {
                author: Author::User,
                at: Some(at("2026-11-02T00:00:00Z")),
                text: "we keep 7 days\n+++\nreally".to_string(),
            },
            Quote {
                author: Author::Assistant,
                at: None,
                text: "'''ok''' \"\"\" \\ tab\t".to_string(),
            },
        ],
        added_at: at("2026-11-02T00:00:00Z"),
    });
    kafka = edit(store, &kafka, kafka_state, Action::Edit, None);

    let check_content = content(
        "gotcha",
        "Cargo build jobs",
        "The build runs cargo with quokka limits.\r\nSecond line keeps its CRLF.",
        "global",
    );
    let mut check = store
        .create_record(
            RecordState::new_from_client(check_content, "seed", now),
            &add_change(),
        )
        .unwrap();
    let mut check_state = check.state.clone();
    check_state.sources.push(Source::RepoCheck {
        repo: REPO.to_string(),
        commit: "0123abc".to_string(),
        paths: vec!["Cargo.toml".to_string()],
        result: "pass".to_string(),
        added_at: now,
    });
    check_state.links.push(Link {
        link_type: " consumes ".to_string(),
        target: kafka.id.clone(),
    });
    check = edit(store, &check, check_state, Action::Edit, None);
    let mut check_state = check.state.clone();
    check_state.content.aliases.push("cargo jobs".to_string());
    check = edit(store, &check, check_state, Action::Edit, None);

    let mut left = store
        .create_record(
            RecordState::new_from_client(
                content("fact", "Left side", "left claim", "global"),
                "seed",
                now,
            ),
            &add_change(),
        )
        .unwrap();
    let mut right = store
        .create_record(
            RecordState::new_from_client(
                content("fact", "Right side", "right claim", "global"),
                "seed",
                now,
            ),
            &add_change(),
        )
        .unwrap();
    let mut left_state = left.state.clone();
    left_state.status = Status::Conflict;
    left_state.links.push(Link {
        link_type: model::CONFLICTS_WITH.to_string(),
        target: right.id.clone(),
    });
    left = edit(store, &left, left_state, Action::Edit, None);
    let mut right_state = right.state.clone();
    right_state.status = Status::Conflict;
    right = edit(store, &right, right_state, Action::Edit, None);

    let old = store
        .create_record(
            RecordState::new_from_client(
                content("fact", "Old note", "zephyrine notes", "global"),
                "seed",
                now,
            ),
            &add_change(),
        )
        .unwrap();
    let mut old_state = old.state.clone();
    old_state.status = Status::Archived;
    let old = edit(store, &old, old_state, Action::Edit, None);

    let empty = store
        .create_record(
            RecordState::new_from_client(content("fact", "Empty note", "", "global"), "seed", now),
            &add_change(),
        )
        .unwrap();

    Seeded {
        deploy: deploy.id,
        kafka: kafka.id,
        check: check.id,
        left: left.id,
        right: right.id,
        old: old.id,
        empty: empty.id,
    }
}

fn relative(path: PathBuf) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, current: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(current).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() == ".git" {
                continue;
            }
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                walk(base, &path, out);
            } else if metadata.file_type().is_file() {
                let relative = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(relative, std::fs::read(&path).unwrap());
            }
        }
    }

    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);

    out
}

fn export_dir(server: &TestServer, dir: &Path) {
    let output = server.ck_db(&["export", dir.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "export failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn export_writes_one_file_per_record_and_earlier_versions() {
    let server = TestServer::start();
    let (deploy, scoped, archived) = {
        let mut store = server.store();
        let deploy = create(&mut store, "Deploy policy", "one", "global");
        let deploy = edit_body(&mut store, &deploy, "two");
        let deploy = edit_body(&mut store, &deploy, "three");
        let scoped = create(&mut store, "Scoped note", "scoped", REPO);
        let mut archived_state = RecordState::new_from_client(
            content("fact", "Old note", "old", "global"),
            "seed",
            model::now(),
        );
        archived_state.status = Status::Archived;
        let archived = store.create_record(archived_state, &add_change()).unwrap();

        (deploy, scoped, archived)
    };

    let dir = server.root().join("export");
    let output = server.ck_db(&["export", dir.to_str().unwrap()]);

    assert!(
        output.status.success(),
        "export failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim_end(),
        format!("exported 3 records (5 versions) to {}", dir.display())
    );

    let entries = tree(&dir);
    let mut expected = BTreeSet::new();
    expected.insert(format::MARKER.to_string());
    expected.insert("records/.gitattributes".to_string());
    expected.insert("history/.gitattributes".to_string());
    for record in [&deploy, &scoped, &archived] {
        expected.insert(relative(format::record_path(
            &record.state.content.scope,
            &record.state.content.title,
            &record.id,
        )));
    }
    expected.insert(relative(format::history_path(&deploy.id, 1)));
    expected.insert(relative(format::history_path(&deploy.id, 2)));
    assert_eq!(entries.keys().cloned().collect::<BTreeSet<_>>(), expected);

    assert_eq!(
        std::fs::read(dir.join(format::MARKER)).unwrap(),
        format::MARKER_TEXT.as_bytes()
    );
    let archived_path = relative(format::record_path("global", "Old note", &archived.id));
    let archived_text = String::from_utf8(entries[&archived_path].clone()).unwrap();
    assert!(archived_text.contains("status = \"archived\""));
    let deploy_path = relative(format::record_path("global", "Deploy policy", &deploy.id));
    let deploy_text = String::from_utf8(entries[&deploy_path].clone()).unwrap();
    assert!(deploy_text.contains("version = 3"));
    assert!(deploy_text.contains("created_at"));
}

#[test]
fn export_twice_is_byte_identical() {
    let server = TestServer::start();
    {
        let mut store = server.store();
        seed_rich_store(&mut store);
    }

    let first = server.root().join("first");
    let second = server.root().join("second");
    export_dir(&server, &first);
    export_dir(&server, &second);

    assert_eq!(tree(&first), tree(&second));

    let before = tree(&first);
    export_dir(&server, &first);
    assert_eq!(tree(&first), before);
}

#[test]
fn export_follows_title_and_scope_changes() {
    let server = TestServer::start();
    let id = {
        let mut store = server.store();
        create(&mut store, "Kafka", "body", REPO).id
    };
    let dir = server.root().join("export");
    export_dir(&server, &dir);
    let old_path = format::record_path(REPO, "Kafka", &id);
    assert!(dir.join(&old_path).is_file());

    let new_title = "Kafka renamed";
    let new_scope = "github.com/acme/other";
    {
        let mut store = server.store();
        let head = store.get_record(&id).unwrap().unwrap();
        let mut state = head.state.clone();
        state.content.title = new_title.to_string();
        state.content.scope = new_scope.to_string();
        store
            .write_version(&id, head.version, state, &edit_change(Action::Edit, None))
            .unwrap();
    }
    std::fs::create_dir_all(dir.join("records/global")).unwrap();
    std::fs::write(dir.join("records/global/stray.md"), b"stray").unwrap();
    std::fs::write(dir.join("notes.txt"), b"notes").unwrap();

    export_dir(&server, &dir);

    let new_path = format::record_path(new_scope, new_title, &id);
    assert!(!dir.join(&old_path).exists());
    assert!(dir.join(&new_path).is_file());
    assert!(!dir.join(old_path.parent().unwrap()).exists());
    assert!(!dir.join("records/global/stray.md").exists());
    assert_eq!(std::fs::read(dir.join("notes.txt")).unwrap(), b"notes");
}

#[test]
fn export_contains_no_device_or_owner_secrets() {
    let server = TestServer::start();
    {
        let mut store = server.store();
        seed_rich_store(&mut store);
    }
    let dir = server.root().join("export");
    export_dir(&server, &dir);

    let token_hash = ck::ids::token_hash(server.token());
    for bytes in tree(&dir).values() {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(server.token()), "device token exported");
        assert!(!text.contains(&token_hash), "device token hash exported");
        assert!(!text.contains("$argon2"), "owner password hash exported");
    }
}

#[test]
fn export_refuses_a_foreign_directory() {
    let server = TestServer::start();
    let valid_marker = server.root().join("valid-marker.toml");
    std::fs::write(&valid_marker, format::MARKER_TEXT).unwrap();

    for name in ["none", "empty", "format2", "symlink"] {
        let dir = server.root().join(name);
        std::fs::create_dir_all(dir.join("records")).unwrap();
        std::fs::write(dir.join("records/mine.txt"), b"mine").unwrap();
        let marker = dir.join(format::MARKER);
        match name {
            "none" => {}
            "empty" => std::fs::write(&marker, b"").unwrap(),
            "format2" => std::fs::write(&marker, b"format = 2\n").unwrap(),
            "symlink" => std::os::unix::fs::symlink(&valid_marker, &marker).unwrap(),
            other => panic!("unexpected case {other}"),
        }

        let output = server.ck_db(&["export", dir.to_str().unwrap()]);

        assert_eq!(output.status.code(), Some(2), "case {name}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("ck-export.toml"), "case {name}: {stderr}");
        assert!(dir.join("records/mine.txt").is_file(), "case {name}");
        match name {
            "none" => assert!(std::fs::symlink_metadata(&marker).is_err()),
            "empty" => assert_eq!(std::fs::read(&marker).unwrap(), b""),
            "format2" => {
                assert_eq!(std::fs::read(&marker).unwrap(), b"format = 2\n");
            }
            "symlink" => {
                assert!(
                    std::fs::symlink_metadata(&marker)
                        .unwrap()
                        .file_type()
                        .is_symlink()
                );
                assert_eq!(std::fs::read_link(&marker).unwrap(), valid_marker);
            }
            other => panic!("unexpected case {other}"),
        }
    }
}

#[test]
fn export_refuses_a_busy_directory() {
    let server = TestServer::start();
    {
        let mut store = server.store();
        create(&mut store, "Busy", "body", "global");
    }
    let dir = server.root().join("export");
    export_dir(&server, &dir);
    let before = tree(&dir);

    let locked = File::open(&dir).unwrap();
    locked.try_lock().unwrap();
    let output = server.ck_db(&["export", dir.to_str().unwrap()]);
    drop(locked);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("another ck export or import is using"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(tree(&dir), before);
}

#[test]
fn export_never_follows_a_symlinked_tree_root() {
    let server = TestServer::start();
    let id = {
        let mut store = server.store();
        create(&mut store, "Rooted", "body", "global").id
    };
    let dir = server.root().join("export");
    export_dir(&server, &dir);

    let outside = server.root().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("mine.txt"), b"mine").unwrap();
    std::os::unix::fs::symlink(outside.join("mine.txt"), outside.join("link.txt")).unwrap();
    std::fs::remove_dir_all(dir.join("records")).unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("records")).unwrap();

    export_dir(&server, &dir);

    let records = std::fs::symlink_metadata(dir.join("records")).unwrap();
    assert!(records.file_type().is_dir());
    assert!(
        dir.join(format::record_path("global", "Rooted", &id))
            .is_file()
    );
    assert_eq!(tree(&outside).keys().collect::<Vec<_>>(), vec!["mine.txt"]);
    assert!(
        std::fs::symlink_metadata(outside.join("link.txt"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn import_refuses_a_busy_directory() {
    let source = TestServer::start();
    {
        let mut store = source.store();
        create(&mut store, "Busy", "body", "global");
    }
    let dir = source.root().join("export");
    export_dir(&source, &dir);
    let target = TestServer::start();

    let locked = File::open(&dir).unwrap();
    locked.try_lock().unwrap();
    let output = target.ck_db(&["import", dir.to_str().unwrap()]);
    drop(locked);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("another ck export or import is using"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(target.store().counts().unwrap().total, 0);
}

#[test]
fn export_refuses_a_missing_database() {
    let server = TestServer::start();
    let dir = server.root().join("export");
    let missing = server.root().join("nope.db");

    let output = server.ck_at(
        server.root(),
        &[
            "export",
            dir.to_str().unwrap(),
            "--db",
            missing.to_str().unwrap(),
        ],
    );

    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no database at"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!missing.exists());
    assert!(!dir.exists());
}

fn views(server: &TestServer, ids: &[String]) -> BTreeMap<String, serde_json::Value> {
    let mut out = BTreeMap::new();
    for id in ids {
        let output = server.ck(server.root(), &["get", id, "--json"]);
        assert!(
            output.status.success(),
            "get {id} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let current = value["current_version"]
            .as_i64()
            .unwrap_or_else(|| panic!("no current_version for {id}"));
        out.insert(id.clone(), value);
        for version in 1..current {
            let version = version.to_string();
            let output = server.ck(server.root(), &["get", id, "--version", &version, "--json"]);
            assert!(output.status.success(), "get {id} v{version} failed");
            out.insert(
                format!("{id}@{version}"),
                serde_json::from_slice(&output.stdout).unwrap(),
            );
        }
        let output = server.ck(server.root(), &["related", id, "--json"]);
        assert!(
            matches!(output.status.code(), Some(0) | Some(1)),
            "related {id} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        out.insert(
            format!("{id}#related"),
            serde_json::from_slice(&output.stdout).unwrap(),
        );
    }

    out
}

fn no_network(root: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = base_command(root, "unshare");
    command
        .args(["--user", "--map-root-user", "--net", "--"])
        .arg(ck_bin())
        .args(args);
    for (key, value) in env {
        command.env(key, value);
    }
    let finished = run_with_timeout(&mut command, 60);
    assert!(!finished.timed_out, "ck {args:?} timed out without network");

    finished.output
}

fn seeded_ids(seeded: &Seeded) -> Vec<String> {
    vec![
        seeded.deploy.clone(),
        seeded.kafka.clone(),
        seeded.check.clone(),
        seeded.left.clone(),
        seeded.right.clone(),
        seeded.old.clone(),
        seeded.empty.clone(),
    ]
}

#[test]
fn round_trip_restores_every_record_and_version_without_network() {
    let a = TestServer::start();
    let seeded = {
        let mut store = a.store();
        seed_rich_store(&mut store)
    };
    let ids = seeded_ids(&seeded);
    let before = views(&a, &ids);
    let dir = a.root().join("export");
    export_dir(&a, &dir);

    let b = TestServer::start();
    let import = no_network(
        b.root(),
        &[
            "import",
            dir.to_str().unwrap(),
            "--db",
            b.db_path().to_str().unwrap(),
        ],
        &[],
    );
    assert!(
        import.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&import.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&import.stdout).trim_end(),
        format!("imported 7 records (16 versions) from {}", dir.display())
    );

    let status = no_network(
        b.root(),
        &["status"],
        &[("CK_SERVER", b.url()), ("CK_TOKEN", b.token())],
    );
    assert_eq!(status.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&status.stderr).contains("cannot reach"),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );

    assert_eq!(views(&b, &ids), before);

    let search = b.ck(b.root(), &["search", "zephyrine"]);
    assert_eq!(search.status.code(), Some(1));
    let history = b.ck(b.root(), &["search", "zephyrine", "--history"]);
    assert!(history.status.success());
    assert!(
        String::from_utf8_lossy(&history.stdout).contains(&seeded.old),
        "{}",
        String::from_utf8_lossy(&history.stdout)
    );

    let retention = b.ck_with(b.root(), &["search", "retention", "--all-repos"], &[], None);
    assert!(
        retention.status.success(),
        "{}",
        String::from_utf8_lossy(&retention.stderr)
    );
    let first = String::from_utf8_lossy(&retention.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string();
    assert!(first.starts_with(&seeded.kafka), "{first}");

    let quokka = b.ck(b.root(), &["search", "quokka"]);
    assert!(quokka.status.success());
    assert!(
        String::from_utf8_lossy(&quokka.stdout).contains(&seeded.check),
        "{}",
        String::from_utf8_lossy(&quokka.stdout)
    );

    let dir2 = b.root().join("export2");
    export_dir(&b, &dir2);
    assert_eq!(tree(&dir2), tree(&dir));
}

#[test]
fn corrupt_file_writes_nothing_and_names_it() {
    let a = TestServer::start();
    let seeded = {
        let mut store = a.store();
        seed_rich_store(&mut store)
    };
    let dir = a.root().join("export");
    export_dir(&a, &dir);
    let relative = relative(format::record_path(
        "global",
        "Deploy policy",
        &seeded.deploy,
    ));
    let path = dir.join(&relative);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replacen("+++", "---", 1)).unwrap();

    let b = TestServer::start();
    let output = b.ck_at(
        b.root(),
        &[
            "import",
            dir.to_str().unwrap(),
            "--db",
            b.db_path().to_str().unwrap(),
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(&relative), "{stderr}");
    assert!(
        stderr.trim_end().ends_with("nothing was written"),
        "{stderr}"
    );

    let status = b.ck(b.root(), &["status", "--json"]);
    assert!(status.status.success());
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["records"]["total"].as_i64(), Some(0));

    let new_db = b.root().join("new.db");
    let output = b.ck_at(
        b.root(),
        &[
            "import",
            dir.to_str().unwrap(),
            "--db",
            new_db.to_str().unwrap(),
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(!new_db.exists());

    let empty = b.root().join("empty.db");
    std::fs::write(&empty, b"").unwrap();
    let output = b.ck_at(
        b.root(),
        &[
            "import",
            dir.to_str().unwrap(),
            "--db",
            empty.to_str().unwrap(),
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(std::fs::metadata(&empty).unwrap().len(), 0);
    let wal = PathBuf::from(format!("{}-wal", empty.display()));
    assert!(!wal.exists());
}

#[test]
fn every_problem_is_listed_and_replace_changes_nothing() {
    let a = TestServer::start();
    let seeded = {
        let mut store = a.store();
        seed_rich_store(&mut store)
    };
    let dir = a.root().join("export");
    export_dir(&a, &dir);

    let check_relative = format::record_path("global", "Cargo build jobs", &seeded.check);
    let check_path = dir.join(&check_relative);
    let text = std::fs::read_to_string(&check_path).unwrap();
    std::fs::write(&check_path, text.replace(&seeded.kafka, "zzzzzzzzzz")).unwrap();

    let deploy_relative = format::record_path("global", "Deploy policy", &seeded.deploy);
    std::fs::copy(
        dir.join(&deploy_relative),
        dir.join(format!("records/global/copy-{}.md", seeded.deploy)),
    )
    .unwrap();
    std::fs::remove_file(dir.join(format::history_path(&seeded.deploy, 1))).unwrap();
    let empty_path = std::fs::read_dir(dir.join("records/global"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.to_string_lossy()
                .ends_with(&format!("{}.md", seeded.empty))
        })
        .unwrap();
    let text = std::fs::read_to_string(&empty_path).unwrap();
    let doubled = format!(
        "links = [{{ type = \"\\nconsumes\\n\", target = \"{0}\" }}, {{ type = \"\\nconsumes\\n\", target = \"{0}\" }}]",
        seeded.kafka
    );
    assert!(text.contains("links = []\n"));
    std::fs::write(&empty_path, text.replacen("links = []", &doubled, 1)).unwrap();

    let c = TestServer::start();
    let existing = {
        let mut store = c.store();
        create(&mut store, "Existing", "existing", "global")
    };
    let before = views(&c, std::slice::from_ref(&existing.id));

    let output = c.ck_db(&["import", dir.to_str().unwrap(), "--replace"]);

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("link target zzzzzzzzzz is not in the import")),
        "{stderr}"
    );
    assert!(
        stderr.lines().any(|line| line.contains("duplicate ID")),
        "{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("missing earlier version 1")),
        "{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("duplicate link") && line.contains(&seeded.kafka)),
        "{stderr}"
    );
    assert!(
        stderr.lines().all(|line| line.starts_with("ck: ")),
        "{stderr}"
    );
    assert_eq!(views(&c, std::slice::from_ref(&existing.id)), before);
}

#[test]
fn non_empty_server_without_replace_is_refused() {
    let a = TestServer::start();
    {
        let mut store = a.store();
        seed_rich_store(&mut store);
    }
    let dir = a.root().join("export");
    export_dir(&a, &dir);

    let c = TestServer::start();
    let existing = {
        let mut store = c.store();
        create(&mut store, "Existing", "existing", "global")
    };
    let before = views(&c, std::slice::from_ref(&existing.id));

    let output = c.ck_db(&["import", dir.to_str().unwrap()]);

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("already has 1 records"), "{stderr}");
    assert!(stderr.contains("--replace"), "{stderr}");
    assert_eq!(views(&c, std::slice::from_ref(&existing.id)), before);
}

#[test]
fn replace_imports_and_keeps_device_tokens_and_owner_password() {
    let a = TestServer::start();
    let seeded = {
        let mut store = a.store();
        seed_rich_store(&mut store)
    };
    let ids = seeded_ids(&seeded);
    let before = views(&a, &ids);
    let dir = a.root().join("export");
    export_dir(&a, &dir);

    let c = TestServer::start();
    let existing = {
        let mut store = c.store();
        create(&mut store, "Existing", "existing", "global")
    };

    let output = c.ck_db(&["import", dir.to_str().unwrap(), "--replace"]);

    assert!(
        output.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("replaced 1 records"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let gone = c.ck(c.root(), &["get", &existing.id]);
    assert_eq!(gone.status.code(), Some(1));
    assert_eq!(views(&c, &ids), before);
    assert!(
        c.store().owner_password_hash().unwrap().is_some(),
        "owner password was replaced"
    );
}

fn git(root: &Path, dir: &Path, args: &[&str]) -> Output {
    let mut command = base_command(root, "git");
    command.current_dir(dir).args(args);
    let finished = run_with_timeout(&mut command, 20);
    assert!(!finished.timed_out, "git {args:?} timed out");

    finished.output
}

fn git_ok(root: &Path, dir: &Path, args: &[&str]) -> Output {
    let output = git(root, dir, args);
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    output
}

fn clone_pair(root: &Path) -> (PathBuf, PathBuf) {
    let remote = root.join("remote.git");
    git_ok(
        root,
        root,
        &["init", "-q", "--bare", remote.to_str().unwrap()],
    );
    let export = root.join("export");
    git_ok(
        root,
        root,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            export.to_str().unwrap(),
        ],
    );

    (remote, export)
}

fn commit_count(root: &Path, dir: &Path) -> i64 {
    let output = git_ok(root, dir, &["rev-list", "--all", "--count"]);

    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap()
}

fn commit_field(root: &Path, dir: &Path, format: &str) -> String {
    let output = git_ok(root, dir, &["log", "-1", &format!("--format={format}")]);

    String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string()
}

fn ls_tree(root: &Path, dir: &Path) -> BTreeSet<String> {
    let output = git_ok(root, dir, &["ls-tree", "-r", "--name-only", "HEAD"]);

    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn test_git_has_no_identity() {
    let server = TestServer::start();
    let (_remote, export) = clone_pair(server.root());

    let output = git(server.root(), &export, &["config", "--get", "user.email"]);

    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn push_commits_once_and_skips_unchanged() {
    let server = TestServer::start();
    {
        let mut store = server.store();
        create(&mut store, "First", "one", "global");
        create(&mut store, "Second", "two", "global");
    }
    let (remote, export) = clone_pair(server.root());

    let first = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);
    assert!(
        first.status.success(),
        "push failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let stdout = String::from_utf8_lossy(&first.stdout);
    assert!(stdout.contains("committed "), "{stdout}");
    assert!(stdout.contains("pushed to origin"), "{stdout}");
    assert_eq!(commit_count(server.root(), &remote), 1);

    let second = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);
    assert!(second.status.success());
    let stdout = String::from_utf8_lossy(&second.stdout);
    assert!(stdout.contains("no change to commit"), "{stdout}");
    assert_eq!(commit_count(server.root(), &remote), 1);
    assert_eq!(commit_count(server.root(), &export), 1);
}

#[test]
fn commit_message_summarizes_the_changes() {
    let server = TestServer::start();
    let first = {
        let mut store = server.store();
        create(&mut store, "First", "one", "global")
    };
    let (remote, export) = clone_pair(server.root());
    let pushed = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);
    assert!(pushed.status.success());

    let second = {
        let mut store = server.store();
        let head = store.get_record(&first.id).unwrap().unwrap();
        let mut state = head.state.clone();
        state.content.title = "First renamed".to_string();
        store
            .write_version(
                &first.id,
                head.version,
                state,
                &edit_change(Action::Edit, None),
            )
            .unwrap();
        create(&mut store, "Second", "two", "global")
    };

    let output = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);
    assert!(
        output.status.success(),
        "push failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert_eq!(
        commit_field(server.root(), &remote, "%s"),
        "ck export: 1 added, 1 updated, 0 removed"
    );
    let body = commit_field(server.root(), &remote, "%b");
    assert!(
        body.lines()
            .any(|line| line == format!("added {} Second", second.id)),
        "{body}"
    );
    assert!(
        body.lines()
            .any(|line| line == format!("updated {} First renamed", first.id)),
        "{body}"
    );
    assert_eq!(
        commit_field(server.root(), &remote, "%an <%ae>"),
        "ck <ck@localhost>"
    );
}

#[test]
fn failed_push_keeps_the_commit_and_the_next_export_pushes_it() {
    let server = TestServer::start();
    let record = {
        let mut store = server.store();
        create(&mut store, "First", "one", "global")
    };
    let (remote, export) = clone_pair(server.root());
    let pushed = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);
    assert!(pushed.status.success());

    git_ok(
        server.root(),
        &export,
        &[
            "remote",
            "set-url",
            "origin",
            server.root().join("missing.git").to_str().unwrap(),
        ],
    );
    {
        let mut store = server.store();
        let head = store.get_record(&record.id).unwrap().unwrap();
        let mut state = head.state.clone();
        state.content.body = "changed".to_string();
        store
            .write_version(
                &record.id,
                head.version,
                state,
                &edit_change(Action::Edit, None),
            )
            .unwrap();
    }

    let failed = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);
    assert_eq!(failed.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("git push failed"), "{stderr}");
    assert!(stderr.contains("committed locally"), "{stderr}");
    assert_eq!(commit_count(server.root(), &export), 2);
    assert_eq!(commit_count(server.root(), &remote), 1);

    git_ok(
        server.root(),
        &export,
        &["remote", "set-url", "origin", remote.to_str().unwrap()],
    );
    let retried = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);
    assert!(
        retried.status.success(),
        "retry failed: {}",
        String::from_utf8_lossy(&retried.stderr)
    );
    let stdout = String::from_utf8_lossy(&retried.stdout);
    assert!(stdout.contains("no change to commit"), "{stdout}");
    assert!(stdout.contains("pushed to origin"), "{stdout}");
    assert_eq!(commit_count(server.root(), &remote), 2);
}

#[test]
fn push_needs_a_repository_root_with_origin() {
    let server = TestServer::start();
    {
        let mut store = server.store();
        create(&mut store, "First", "one", "global");
    }
    let no_origin = server.root().join("no-origin");
    std::fs::create_dir_all(&no_origin).unwrap();
    git_ok(server.root(), &no_origin, &["init", "-q"]);
    let (_remote, export) = clone_pair(server.root());
    let subdirectory = export.join("sub");
    std::fs::create_dir_all(&subdirectory).unwrap();
    let plain = server.root().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let missing = server.root().join("missing");

    let cases = [
        (no_origin, "no origin remote"),
        (subdirectory, "must be the top directory"),
        (plain, "must be the top directory"),
        (missing, "does not exist"),
    ];
    for (dir, expected) in cases {
        let output = server.ck_db(&["export", dir.to_str().unwrap(), "--push"]);

        assert_eq!(output.status.code(), Some(2), "{}", dir.display());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{}: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!dir.join(format::MARKER).exists());
        assert!(!dir.join("records").exists());
    }
}

#[test]
fn push_uses_the_repository_identity_when_set() {
    let server = TestServer::start();
    {
        let mut store = server.store();
        create(&mut store, "First", "one", "global");
    }
    let (remote, export) = clone_pair(server.root());
    git_ok(server.root(), &export, &["config", "user.name", "Owner"]);
    git_ok(
        server.root(),
        &export,
        &["config", "user.email", "owner@example.com"],
    );

    let output = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);
    assert!(
        output.status.success(),
        "push failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        commit_field(server.root(), &remote, "%an <%ae>"),
        "Owner <owner@example.com>"
    );
}

#[test]
fn push_commits_only_the_export() {
    let server = TestServer::start();
    {
        let mut store = server.store();
        seed_rich_store(&mut store);
    }
    let (_remote, export) = clone_pair(server.root());
    std::fs::write(export.join("ck.db"), b"database").unwrap();
    std::fs::write(export.join("notes.txt"), b"notes").unwrap();

    let output = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);

    assert!(
        output.status.success(),
        "push failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: BTreeSet<String> = tree(&export)
        .keys()
        .filter(|key| *key != "ck.db" && *key != "notes.txt")
        .cloned()
        .collect();
    assert_eq!(ls_tree(server.root(), &export), expected);
}

#[test]
fn push_refuses_unrelated_staged_changes() {
    let server = TestServer::start();
    {
        let mut store = server.store();
        seed_rich_store(&mut store);
    }
    let (_remote, export) = clone_pair(server.root());
    std::fs::write(export.join("notes.txt"), b"notes").unwrap();
    git_ok(server.root(), &export, &["add", "notes.txt"]);

    let output = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("staged changes outside the export"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!export.join(format::MARKER).exists());
    assert!(!export.join("records").exists());
    let staged = git_ok(server.root(), &export, &["diff", "--cached", "--name-only"]);
    assert_eq!(String::from_utf8_lossy(&staged.stdout).trim(), "notes.txt");
    let head = git(
        server.root(),
        &export,
        &["rev-parse", "--verify", "-q", "HEAD"],
    );
    assert!(!head.status.success());
}

#[test]
fn push_refuses_a_staged_rename_into_the_export() {
    let server = TestServer::start();
    {
        let mut store = server.store();
        create(&mut store, "Renamed", "body", "global");
    }
    let (remote, export) = clone_pair(server.root());
    let first = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    std::fs::write(export.join("notes.txt"), b"notes").unwrap();
    git_ok(server.root(), &export, &["add", "notes.txt"]);
    git_ok(
        server.root(),
        &export,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "-m",
            "notes",
        ],
    );
    git_ok(server.root(), &export, &["push", "-q", "origin", "HEAD"]);
    git_ok(
        server.root(),
        &export,
        &["mv", "notes.txt", "records/global/notes.txt"],
    );

    let output = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("staged changes outside the export (notes.txt)"),
        "{stderr}"
    );
    assert!(export.join("records/global/notes.txt").is_file());
    assert_eq!(commit_count(server.root(), &export), 2);
    assert_eq!(commit_count(server.root(), &remote), 2);
}

#[test]
fn fresh_clone_imports_byte_for_byte() {
    let server = TestServer::start();
    let seeded = {
        let mut store = server.store();
        seed_rich_store(&mut store)
    };
    let ids = seeded_ids(&seeded);
    let before = views(&server, &ids);
    let (remote, export) = clone_pair(server.root());
    std::fs::write(export.join(".gitattributes"), b"* text eol=crlf\n").unwrap();
    git_ok(server.root(), &export, &["config", "user.name", "Owner"]);
    git_ok(
        server.root(),
        &export,
        &["config", "user.email", "owner@example.com"],
    );
    git_ok(server.root(), &export, &["add", ".gitattributes"]);
    git_ok(
        server.root(),
        &export,
        &["commit", "-q", "-m", "root attributes"],
    );

    let pushed = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);
    assert!(
        pushed.status.success(),
        "push failed: {}",
        String::from_utf8_lossy(&pushed.stderr)
    );

    let fresh = server.root().join("fresh");
    git_ok(
        server.root(),
        server.root(),
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            fresh.to_str().unwrap(),
        ],
    );
    let b = TestServer::start();
    let imported = b.ck_at(
        b.root(),
        &[
            "import",
            fresh.to_str().unwrap(),
            "--db",
            b.db_path().to_str().unwrap(),
        ],
    );
    assert!(
        imported.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&imported.stderr)
    );

    assert_eq!(views(&b, &ids), before);
}

#[test]
fn info_attributes_that_change_bytes_are_refused() {
    let server = TestServer::start();
    {
        let mut store = server.store();
        seed_rich_store(&mut store);
    }
    let (remote, export) = clone_pair(server.root());
    std::fs::write(export.join(".git/info/attributes"), b"* text eol=lf\n").unwrap();

    let output = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("would change the bytes of records/"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(commit_count(server.root(), &export), 0);
    assert_eq!(commit_count(server.root(), &remote), 0);
}

#[test]
fn push_refuses_a_change_that_filters_would_erase() {
    let server = TestServer::start();
    let record = {
        let mut store = server.store();
        create(&mut store, "Title", "a\nb", "global")
    };
    let (remote, export) = clone_pair(server.root());
    let pushed = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);
    assert!(
        pushed.status.success(),
        "push failed: {}",
        String::from_utf8_lossy(&pushed.stderr)
    );

    let scratch = server.root().join("scratch");
    export_dir(&server, &scratch);
    let relative = format::record_path("global", "Title", &record.id);
    let path = scratch.join(&relative);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("a\nb", "a\r\nb")).unwrap();

    let b = TestServer::start();
    let imported = b.ck_at(
        b.root(),
        &[
            "import",
            scratch.to_str().unwrap(),
            "--db",
            b.db_path().to_str().unwrap(),
        ],
    );
    assert!(
        imported.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&imported.stderr)
    );

    std::fs::write(export.join(".git/info/attributes"), b"* text eol=lf\n").unwrap();
    let output = b.ck_at(
        b.root(),
        &[
            "export",
            export.to_str().unwrap(),
            "--push",
            "--db",
            b.db_path().to_str().unwrap(),
        ],
    );

    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("would change the bytes of records/"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(commit_count(server.root(), &export), 1);
    assert_eq!(commit_count(server.root(), &remote), 1);
}

#[test]
fn push_includes_ignored_export_files() {
    let server = TestServer::start();
    {
        let mut store = server.store();
        seed_rich_store(&mut store);
    }
    let (_remote, export) = clone_pair(server.root());
    std::fs::write(export.join(".gitignore"), b"*.md\n").unwrap();
    std::fs::write(export.join(".git/info/exclude"), b"records/\n").unwrap();
    let global_ignore = server.root().join("config/git/ignore");
    std::fs::create_dir_all(global_ignore.parent().unwrap()).unwrap();
    std::fs::write(&global_ignore, b"history/\n").unwrap();

    let output = server.ck_db(&["export", export.to_str().unwrap(), "--push"]);

    assert!(
        output.status.success(),
        "push failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: BTreeSet<String> = tree(&export)
        .keys()
        .filter(|key| *key != ".gitignore")
        .cloned()
        .collect();
    assert_eq!(ls_tree(server.root(), &export), expected);
}
