mod common;

use std::path::Path;

use ck::api::ProviderOffer;
use ck::config::JobSettings;
use ck::correct::{MarkRequest, Origin, state_fingerprint};
use ck::model::{
    self, Action, Author, CONFLICTS_WITH, Change, Link, Quote, RecordContent, RecordState, Source,
    Status,
};
use ck::store::Store;
use ck::store::consolidation::Trigger;
use ck::store::corrections::CorrectionRequest;
use common::web::Web;
use common::{OWNER_PASSWORD, TestServer};
use jiff::SignedDuration;
use serde_json::json;

const EMBEDDING_OFF: &str = "[embedding]\nmodel = \"none\"\n";

const TOPICS: [&str; 10] = [
    "Deploy policy for the billing service",
    "Release checklist for the mobile app",
    "On-call rotation and escalation rules",
    "Database migration conventions",
    "Feature flag naming scheme",
    "Incident review template and owners",
    "Cache invalidation for product pages",
    "API versioning and deprecation policy",
    "Local development setup on WSL",
    "Logging levels and retention",
];

const TAIL: &str = "including the exceptions agreed with the platform team, the rollback steps that apply after a partial deploy, and the people to ask when the usual owner is away";

const SCOPES: [&str; 3] = [
    "global",
    "github.com/acme/api",
    "github.com/acme/web-frontend-monorepo",
];

const KINDS: [&str; 4] = ["fact", "decision", "convention", "howto"];

const SNIPPET_LINE: &str = "the deploy pipeline waits for every health check to pass before it moves traffic, so a slow check delays the whole release train by up to twenty minutes";

const RICH_V1: &str = "Deploy checklist for the payments API:
    1. Freeze the branch
    2. Run the checks  twice

    3. Watch the error rate
Deploy during the change window only.";

const SERVE_SH: &str = r#"#!/bin/sh
# Serves this demo copy on 127.0.0.1:<port> with nothing from the caller's home.
[ "$#" -eq 2 ] || { echo "usage: serve.sh <ck binary> <port>" >&2; exit 2; }
[ "$2" != 7878 ] || { echo "7878 is the owner's server" >&2; exit 2; }
cd "$(dirname "$0")" || exit 2
exec env -i PATH="$PATH" HOME="$PWD" XDG_CONFIG_HOME="$PWD/config" XDG_DATA_HOME="$PWD/data" "$1" serve --config "$PWD/config/ck/server.toml" --db "$PWD/ck.db" --listen "127.0.0.1:$2"
"#;

pub struct Demo {
    pub rich: String,
    pub job: i64,
    pub conflict: String,
    pub counterpart: String,
    pub target: String,
    pub back_link: String,
    pub run: i64,
    pub change: String,
    pub urls: Vec<(&'static str, String)>,
}

fn seed_content(kind: &str, title: &str, body: &str, scope: &str) -> RecordContent {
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

fn add_change(action: Action, device: Option<&str>) -> Change {
    Change {
        action,
        device: device.map(str::to_string),
        restored_from: None,
    }
}

fn add(store: &mut Store, state: RecordState) -> String {
    store
        .create_record(state, &add_change(Action::Add, Some("seed")))
        .expect("cannot seed a demo record")
        .id
}

fn add_named(store: &mut Store, kind: &str, title: &str, body: &str, scope: &str) -> String {
    add(
        store,
        RecordState::new_from_client(seed_content(kind, title, body, scope), "seed", model::now()),
    )
}

fn seed_list_rows(store: &mut Store) -> Vec<String> {
    let mut ids = Vec::new();
    for i in 0..50 {
        let topic = TOPICS[i % 10];
        let title = if i % 5 == 4 {
            format!("{topic} {i:02} — {TAIL}")
        } else {
            format!("{topic} {i:02}")
        };
        let body = if i % 3 == 0 {
            format!("{SNIPPET_LINE} ({i:02})\nsecond line")
        } else {
            format!("notes for {topic} {i:02}\nsecond line")
        };
        let scope = SCOPES[i % 3];
        let kind = KINDS[i % 4];
        let id = add(
            store,
            RecordState::new_from_client(
                seed_content(kind, &title, &body, scope),
                "seed",
                model::now(),
            ),
        );
        let head = store.get_record(&id).unwrap().unwrap();
        let mut state = head.state.clone();
        if i % 4 == 1 {
            state.status = Status::Confirmed;
        } else if i % 4 == 3 {
            state.status = Status::Outdated;
        }
        store
            .write_version(
                &id,
                head.version,
                state,
                &add_change(Action::Edit, Some("seed")),
            )
            .unwrap();
        ids.push(id);
    }

    ids
}

fn long_sentence() -> String {
    let mut line = String::from(
        "If the deploy fails, roll back within five minutes and tell the on-call engineer what changed",
    );
    while line.len() < 400 {
        line.push_str(" and keep the dashboards open");
    }
    line.truncate(400);

    line
}

fn checksum_line() -> String {
    format!("checksum:{}", "a".repeat(183))
}

/// Seeds the demo records. Run it only while no `ck serve` uses the same database:
/// the failed correction is claimed at past times, so its leases are already
/// expired and a running server's ticker would release them before `fail_step`.
fn seed_demo(store: &mut Store, db: &Path) -> Demo {
    seed_list_rows(store);

    let target = add_named(
        store,
        "fact",
        "Payments API rate limits",
        "The payments API allows 100 requests per second per client.",
        "github.com/acme/api",
    );

    let now = model::now();
    let mut rich_state = RecordState::new_from_client(
        seed_content(
            "howto",
            "Release checklist for the payments API",
            RICH_V1,
            "github.com/acme/api",
        ),
        "seed",
        now,
    );
    rich_state.sources.push(Source::Session {
        harness: "claude".to_string(),
        session: "demo-session".to_string(),
        quotes: vec![
            Quote {
                author: Author::User,
                at: None,
                text: "make the release checklist cover the payments API".to_string(),
            },
            Quote {
                author: Author::Assistant,
                at: None,
                text: "the checklist now freezes the branch and watches the error rate".to_string(),
            },
        ],
        added_at: now,
    });
    let rich = add(store, rich_state);

    let rich_v2 = format!(
        "{}\n\nRollback:\n\tRun the rollback task from the release console\n{}\n{}",
        RICH_V1.replace(
            "2. Run the checks  twice",
            "2. Run the checks twice and wait for the deploy gate"
        ),
        long_sentence(),
        checksum_line(),
    );
    let head = store.get_record(&rich).unwrap().unwrap();
    let mut state = head.state.clone();
    state.content.body = rich_v2;
    state.content.aliases.push("release steps".to_string());
    store
        .write_version(
            &rich,
            head.version,
            state,
            &add_change(Action::Edit, Some("seed")),
        )
        .unwrap();

    let head = store.get_record(&rich).unwrap().unwrap();
    let confirmed = head.state.owner_confirm(
        Some("checked against the runbook".to_string()),
        model::now(),
    );
    store
        .write_version(
            &rich,
            head.version,
            confirmed,
            &add_change(Action::Confirm, Some("seed")),
        )
        .unwrap();

    let head = store.get_record(&rich).unwrap().unwrap();
    let mut state = head.state.clone();
    state.links.push(Link {
        link_type: "consumes".to_string(),
        target: target.clone(),
    });
    store
        .write_version(
            &rich,
            head.version,
            state,
            &add_change(Action::Edit, Some("seed")),
        )
        .unwrap();

    let back_link = add_named(
        store,
        "fact",
        "Payments deploy freeze",
        "The deploy freeze covers every payments service until the next release.",
        "github.com/acme/api",
    );
    let head = store.get_record(&back_link).unwrap().unwrap();
    let mut state = head.state.clone();
    state.links.push(Link {
        link_type: "depends_on".to_string(),
        target: rich.clone(),
    });
    store
        .write_version(
            &back_link,
            head.version,
            state,
            &add_change(Action::Edit, Some("seed")),
        )
        .unwrap();

    let base = model::now() - SignedDuration::from_hours(24 * 7);
    let head = store.get_record(&rich).unwrap().unwrap();
    let job = store
        .enqueue_correction(
            &CorrectionRequest {
                record: rich.clone(),
                base_version: head.version,
                base_fingerprint: None,
                marks: MarkRequest::Lines {
                    title: false,
                    lines: vec![2],
                },
                note: "step 2 is out of date".to_string(),
                origin: Origin::Owner,
            },
            base,
        )
        .unwrap();
    let offers = [ProviderOffer {
        name: "demo".to_string(),
        max_input_chars: 150_000,
    }];
    for round in 0..=ck::store::jobs::AUTO_RETRY_LIMIT {
        let at = base + SignedDuration::from_hours(24 * round);
        if round > 0 {
            store
                .job_tick(&JobSettings::default(), at)
                .expect("cannot requeue the demo correction");
        }
        let step = store
            .claim_step("seed-worker", &offers, &JobSettings::default(), at)
            .expect("cannot claim the demo correction")
            .expect("no demo correction to claim");
        store
            .fail_step(
                job.id,
                &step.lease,
                "provider timed out after 900 s",
                &JobSettings::default(),
                at,
            )
            .expect("cannot fail the demo correction");
    }

    let conflict = add_named(
        store,
        "fact",
        "Deploy window is Tuesday 10:00",
        "The deploy window opens Tuesday at 10:00 and closes at noon.",
        "global",
    );
    let counterpart_body = "The deploy window opens Thursday at 14:00.\n    Every team  confirms\n\nbefore the release.";
    let counterpart = add_named(
        store,
        "fact",
        "Deploy window is Thursday 14:00",
        counterpart_body,
        "global",
    );
    let head = store.get_record(&counterpart).unwrap().unwrap();
    let mut state = head.state.clone();
    state.status = Status::Conflict;
    store
        .write_version(
            &counterpart,
            head.version,
            state,
            &add_change(Action::Edit, Some("seed")),
        )
        .unwrap();
    let head = store.get_record(&conflict).unwrap().unwrap();
    let mut state = head.state.clone();
    state.status = Status::Conflict;
    state.links.push(Link {
        link_type: CONFLICTS_WITH.to_string(),
        target: counterpart.clone(),
    });
    store
        .write_version(
            &conflict,
            head.version,
            state,
            &add_change(Action::Edit, Some("seed")),
        )
        .unwrap();

    let (run, _) = store
        .start_consolidation(Trigger::Manual, 90, model::now())
        .expect("cannot start the demo run");
    let change = seed_change_row(store, db, run, 1, "Staging database host", "staging db");
    let later = seed_change_row(
        store,
        db,
        run,
        2,
        "Cache TTL for product pages",
        "cache ttl",
    );
    let head = store.get_record(&later).unwrap().unwrap();
    let mut state = head.state.clone();
    state.content.body = "edited after the run".to_string();
    store
        .write_version(
            &later,
            head.version,
            state,
            &add_change(Action::Edit, Some("laptop")),
        )
        .unwrap();

    let report = json!({
        "inputs": {
            "jobs": 6, "sessions": 3, "records": 55, "jobs_left": 0,
            "queries": 4, "queries_left": 0
        },
        "sweeps_unfinished": ["expire"],
        "gaps": [{
            "query": "how to rotate the signing key",
            "repo": "github.com/acme/api",
            "all_repos": false,
            "count": 2,
            "last_at": "2026-12-01T00:00:00Z"
        }],
        "conflicts": ["Deploy window is Tuesday 10:00 conflicts with Deploy window is Thursday 14:00"],
        "notes": ["the runbook owner confirmed the rollback steps"],
        "invalid": 0
    });
    rusqlite::Connection::open(db)
        .expect("cannot open the demo database")
        .execute(
            "UPDATE consolidation_runs SET report = ?2 WHERE job_id = ?1",
            rusqlite::params![run, report.to_string()],
        )
        .expect("cannot store the demo report");

    let urls = vec![
        ("login", "/login".to_string()),
        ("records", "/records".to_string()),
        ("search", "/records?q=deploy&all_repos=true".to_string()),
        ("record", format!("/records/{rich}")),
        ("old version", format!("/records/{rich}?version=1")),
        ("conflict", format!("/records/{conflict}")),
        ("diff", format!("/records/{rich}/diff?from=1&to=2")),
        ("edit", format!("/records/{rich}/edit")),
        ("consolidation", "/consolidation".to_string()),
        ("run", format!("/consolidation/{run}")),
        ("error", "/records?status=bogus".to_string()),
    ];

    Demo {
        rich,
        job: job.id,
        conflict,
        counterpart,
        target,
        back_link,
        run,
        change,
        urls,
    }
}

fn seed_change_row(
    store: &mut Store,
    db: &Path,
    run: i64,
    seq: i64,
    title: &str,
    alias: &str,
) -> String {
    let id = add_named(store, "fact", title, "current guidance", "global");
    let head = store.get_record(&id).unwrap().unwrap();
    let mut state = head.state.clone();
    state.content.aliases.push(alias.to_string());
    let from_fingerprint = state_fingerprint(&head.state);
    let to_fingerprint = state_fingerprint(&state);
    store
        .write_version(
            &id,
            head.version,
            state,
            &Change {
                action: Action::Consolidate,
                device: None,
                restored_from: None,
            },
        )
        .unwrap();
    let operations = json!([{
        "op": "alias",
        "reason": "the query matched the record",
        "evidence": [format!("query \"{alias}\""), "session demo-session line 12"]
    }]);
    rusqlite::Connection::open(db)
        .expect("cannot open the demo database")
        .execute(
            "INSERT INTO consolidation_changes
             (run_job, seq, record_id, from_version, from_fingerprint, to_version, to_fingerprint,
              operations, created_at)
             VALUES (?1, ?2, ?3, 1, ?4, 2, ?5, ?6, '2026-12-01T00:00:00Z')",
            rusqlite::params![
                run,
                seq,
                id,
                from_fingerprint,
                to_fingerprint,
                operations.to_string()
            ],
        )
        .expect("cannot seed the demo change");

    id
}

#[test]
fn demo_fixture_reaches_every_page_state() {
    let mut server = TestServer::start_with_config(EMBEDDING_OFF);
    // The failed correction's past claims carry already-expired leases; a live
    // ticker could release them between claim and fail.
    server.stop();
    let demo = {
        let mut store = server.store();
        seed_demo(&mut store, server.db_path())
    };
    server.restart();
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let records = web.get("/records");
    assert_eq!(records.status, 200, "{}", records.body);
    assert!(records.body.contains(">Next</a>"), "{}", records.body);

    let search = web.get("/records?q=deploy&all_repos=true");
    assert_eq!(search.status, 200, "{}", search.body);
    assert!(search.body.contains(&demo.rich), "{}", search.body);

    server
        .store()
        .job_tick(
            &JobSettings::default(),
            model::now() + SignedDuration::from_hours(24 * 30),
        )
        .expect("cannot tick the demo jobs");
    let record = web.get(&format!("/records/{}", demo.rich));
    assert_eq!(record.status, 200, "{}", record.body);
    assert!(
        record
            .body
            .contains(&format!("/records/{}/jobs/{}/retry", demo.rich, demo.job)),
        "{}",
        record.body
    );
    assert_eq!(
        record.body.matches("?version=").count(),
        4,
        "{}",
        record.body
    );
    assert!(
        record.body.contains("    1. Freeze the branch"),
        "{}",
        record.body
    );
    let links_out = record.body.find("links-out").expect("a links-out section");
    let links_in = record.body.find("links-in").expect("a links-in section");
    let target_at = record
        .body
        .find(&demo.target)
        .expect("the link target in the record page");
    let back_at = record
        .body
        .find(&demo.back_link)
        .expect("the back-linking record in the record page");
    assert!(links_out < target_at, "the link target is not in links-out");
    assert!(
        target_at < links_in,
        "the link target appears after links-out had ended"
    );
    assert!(
        links_in < back_at,
        "the back-linking record is not after links-in"
    );

    let conflict = web.get(&format!("/records/{}", demo.conflict));
    assert_eq!(conflict.status, 200, "{}", conflict.body);
    assert!(
        conflict.body.contains("id=\"conflict\""),
        "{}",
        conflict.body
    );
    assert!(
        conflict.body.contains(&demo.counterpart),
        "{}",
        conflict.body
    );

    let diff = web.get(&format!("/records/{}/diff?from=1&to=2", demo.rich));
    assert_eq!(diff.status, 200, "{}", diff.body);
    assert!(diff.body.contains("<del>"), "{}", diff.body);
    assert!(diff.body.contains("<ins>"), "{}", diff.body);

    assert_eq!(web.get(&format!("/records/{}/edit", demo.rich)).status, 200);

    let index = web.get("/consolidation");
    assert_eq!(index.status, 200, "{}", index.body);
    assert!(
        index.body.contains(&format!("/consolidation/{}", demo.run)),
        "{}",
        index.body
    );

    let run = web.get(&format!("/consolidation/{}", demo.run));
    assert_eq!(run.status, 200, "{}", run.body);
    assert!(
        run.body
            .contains(&format!("/consolidation/{}/changes/1/revert", demo.run)),
        "{}",
        run.body
    );
    assert!(run.body.contains("changed since the run"), "{}", run.body);
    assert!(
        run.body.contains(&format!(
            "href=\"/records/{}/diff?from=1&amp;to=2\"",
            demo.change
        )),
        "{}",
        run.body
    );

    assert_eq!(web.get("/records?status=bogus").status, 400);
}

fn fresh_demo_dir() -> std::path::PathBuf {
    let dir = std::env::var("CK_WEB_DEMO_DIR").expect("CK_WEB_DEMO_DIR must be set");
    let dir = std::path::PathBuf::from(dir);
    assert!(
        dir.is_absolute(),
        "CK_WEB_DEMO_DIR must be an absolute path"
    );
    let empty = !dir.exists()
        || std::fs::read_dir(&dir)
            .expect("cannot read CK_WEB_DEMO_DIR")
            .next()
            .is_none();
    assert!(empty, "CK_WEB_DEMO_DIR must be missing or empty");

    dir
}

fn open_demo_store(dir: &Path, server_toml: &str) -> (Store, std::path::PathBuf) {
    let config = dir.join("config").join("ck");
    std::fs::create_dir_all(&config).expect("cannot create the demo config dir");
    std::fs::write(config.join("server.toml"), server_toml).expect("cannot write the demo config");
    let db = dir.join("ck.db");
    let mut store = Store::open(&db).expect("cannot open the demo database");
    let hash = ck::owner::hash_password(OWNER_PASSWORD).expect("cannot hash the password");
    store
        .set_owner_password_hash(&hash)
        .expect("cannot set the demo password");

    (store, db)
}

fn finish_demo(dir: &Path, urls: &[(&'static str, String)]) {
    let serve = dir.join("serve.sh");
    std::fs::write(&serve, SERVE_SH).expect("cannot write serve.sh");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&serve, std::fs::Permissions::from_mode(0o755))
        .expect("cannot make serve.sh executable");

    let mut readme = String::new();
    readme.push_str(&format!("password: {OWNER_PASSWORD}\n"));
    readme.push_str("usage: serve.sh <ck binary> <port>\n");
    for (label, path) in urls {
        readme.push_str(&format!("{label} {path}\n"));
    }
    std::fs::write(dir.join("README.txt"), &readme).expect("cannot write README.txt");
    println!("{readme}");
}

#[test]
#[ignore]
fn seed_web_demo() {
    let dir = fresh_demo_dir();
    let (mut store, db) = open_demo_store(&dir, EMBEDDING_OFF);
    let demo = seed_demo(&mut store, &db);
    drop(store);

    finish_demo(&dir, &demo.urls);
}

const DOCS_GROUPS: [(&str, [&str; 4], [&str; 15]); 3] = [
    (
        "billing",
        ["billing", "invoice", "payment", "refund"],
        [
            "Invoice numbering restarts every fiscal year",
            "Refunds above the limit need a second approver",
            "Payment retries stop after three failures",
            "Billing runs close on the last business day",
            "Credit notes keep the original invoice number",
            "Partial refunds are issued per line item",
            "Payment webhooks arrive out of order",
            "Invoice PDFs are generated once and stored",
            "Tax rounding happens per invoice, not per line",
            "Billing contacts receive the invoice by email",
            "Chargebacks freeze the customer's refund path",
            "Payment methods are tokenised before storage",
            "Overdue invoices trigger a reminder after 14 days",
            "Refund reasons are a fixed list",
            "Billing exports use the accounting calendar",
        ],
    ),
    (
        "deploy",
        ["deploy", "release", "rollout", "pipeline"],
        [
            "Deploys wait for every health check",
            "Release branches are cut on Tuesday",
            "Rollouts go to one region first",
            "The pipeline caches build artifacts for a day",
            "Rollback is a redeploy of the previous release",
            "Database migrations run before the rollout",
            "Release notes are generated from merged pull requests",
            "Pipeline secrets come from the vault, not the repo",
            "Canary deploys receive five percent of traffic",
            "Freeze the release during the change window",
            "Deploy tokens expire after one hour",
            "The pipeline fails on any new lint warning",
            "Rollout status is posted to the release channel",
            "Hotfix releases skip the staging soak",
            "Deploy previews are removed after seven days",
        ],
    ),
    (
        "cache",
        ["cache", "redis", "ttl", "invalidation"],
        [
            "Product pages are cached for ten minutes",
            "Redis keys carry the schema version",
            "Cache invalidation is event driven",
            "A short TTL protects against stale prices",
            "Never cache responses that carry a session",
            "Redis memory is capped with an eviction policy",
            "Cache stampedes are avoided with a lock",
            "Invalidation of a category clears its children",
            "The TTL of search results is one minute",
            "Redis failover can drop recent writes",
            "Warm the cache after every deploy",
            "Cache keys never contain user input verbatim",
            "Invalidation messages are idempotent",
            "Redis is not the source of truth",
            "Cache hit rate is reviewed weekly",
        ],
    ),
];

const DOCS_KINDS: [&str; 5] = ["decision", "gotcha", "procedure", "fact", "preference"];

fn docs_body(subject: &str, number: usize) -> String {
    match number % 3 {
        0 => format!(
            "Run `ck check {subject}` before changing anything here.\n\nThe check fails when the **{subject}** state is stale."
        ),
        1 => format!(
            "Steps:\n\n1. Pause the {subject} job\n2. Run `ck check {subject}`\n3. Resume and watch the dashboard\n\n- keep the old settings for a day\n- tell the on-call owner"
        ),
        _ => format!(
            "Use this snippet:\n\n```\nck check {subject} --dry-run\n```\n\nSee the *{subject}* runbook for the exceptions."
        ),
    }
}

#[test]
#[ignore]
fn seed_docs_demo() {
    let dir = fresh_demo_dir();
    let (mut store, _db) = open_demo_store(
        &dir,
        &common::embedding::test_hash_config(&[
            &DOCS_GROUPS[0].1,
            &DOCS_GROUPS[1].1,
            &DOCS_GROUPS[2].1,
        ]),
    );
    for (group, (subject, _, titles)) in DOCS_GROUPS.iter().enumerate() {
        for (number, title) in titles.iter().enumerate() {
            let kind = DOCS_KINDS[(group + number) % DOCS_KINDS.len()];
            let mut state = RecordState::new_from_client(
                seed_content(
                    kind,
                    title,
                    &docs_body(subject, number),
                    "github.com/acme/api",
                ),
                "seed",
                model::now(),
            );
            if number % 4 == 0 {
                state.status = Status::Confirmed;
            }
            add(&mut store, state);
        }
    }
    for (scope, kind, title, body) in [
        (
            "global",
            "preference",
            "Commit messages are short imperative sentences",
            "Write `Fix the retry loop`, not a paragraph.",
        ),
        (
            "global",
            "fact",
            "The owner reads the web view on a laptop",
            "Pages stay readable at **1440 px** and below.",
        ),
        (
            "github.com/acme/web-frontend-monorepo",
            "procedure",
            "Build the storefront bundle",
            "1. Run `npm ci`\n2. Run `npm run build`\n3. Check the bundle size",
        ),
        (
            "github.com/acme/web-frontend-monorepo",
            "gotcha",
            "Image URLs are signed for one hour",
            "Do not cache a signed URL longer than its lifetime.",
        ),
        (
            "github.com/zed/tool",
            "decision",
            "The tool writes JSON, not YAML",
            "YAML anchors confused two consumers, so output is plain JSON.",
        ),
    ] {
        add_named(&mut store, kind, title, body, scope);
    }
    drop(store);

    finish_demo(
        &dir,
        &[
            ("docs index", "/docs".to_string()),
            (
                "docs index with outdated",
                "/docs?with=outdated".to_string(),
            ),
            ("docs global", "/docs/global".to_string()),
            ("docs repository", "/docs/github.com/acme/api".to_string()),
            (
                "docs repository with archived",
                "/docs/github.com/acme/api?with=archived".to_string(),
            ),
            (
                "docs second repository",
                "/docs/github.com/acme/web-frontend-monorepo".to_string(),
            ),
            (
                "docs third repository",
                "/docs/github.com/zed/tool".to_string(),
            ),
        ],
    );
}

#[test]
#[ignore]
fn records_page_weight() {
    let server = TestServer::start_with_config(EMBEDDING_OFF);
    let ids = {
        let mut store = server.store();
        seed_list_rows(&mut store)
    };
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    let page = web.get("/records");
    assert_eq!(page.status, 200, "{}", page.body);
    for id in &ids {
        assert!(page.body.contains(id), "missing {id} in {}", page.body);
    }
    println!("records page bytes: {}", page.body.len());
}
