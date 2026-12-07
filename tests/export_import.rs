mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};

use ck::model::{
    self, Action, Author, Change, Link, Quote, RecordContent, RecordState, Source, Status,
};
use ck::portable::format;
use ck::store::{Store, StoredRecord};
use common::TestServer;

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

#[allow(dead_code)]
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
