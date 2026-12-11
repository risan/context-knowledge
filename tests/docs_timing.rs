//! Times the docs page of the `global` scope and of the largest repository on
//! a copy of a real database. Run by hand:
//!
//!   sqlite3 <live db> ".backup <copy>"
//!   CK_DOCS_DB=<copy> cargo test --release --test docs_timing -- --ignored --nocapture
//!
//! It only ever opens the copy it is given. Docs reads go through `DocsReader`,
//! the read-only connection the server's docs pages use; the `Store` only
//! loads the vectors and makes the edit.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use ck::embedding::index::IndexChange;
use ck::embedding::{Embedder, Embedding, Semantic, VectorIndex};
use ck::model::{Action, Change};
use ck::store::Store;
use ck::store::reader::DocsReader;
use ck::store::web::{DocRecord, DocsStatuses, docs_records, docs_scopes};
use ck::web::auth::WebSession;
use ck::web::docs::{Grouping, scope_html};
use ck::web::topics::TopicCache;
use regex::Regex;

/// Holds the copy's index. `vectors_for` never calls it.
struct StandIn {
    model: String,
    dims: usize,
}

impl Embedder for StandIn {
    fn model_id(&self) -> &str {
        &self.model
    }

    fn dims(&self) -> usize {
        self.dims
    }

    fn embed(&self, _text: &str) -> Option<Embedding> {
        None
    }
}

struct Load {
    step: &'static str,
    records_ms: f64,
    vectors_ms: f64,
    page_ms: f64,
    bytes: usize,
    shown: usize,
    with_vector: usize,
    html: String,
}

impl Load {
    fn total_ms(&self) -> f64 {
        self.records_ms + self.vectors_ms + self.page_ms
    }
}

fn load(
    reader: &DocsReader,
    semantic: &Semantic,
    cache: &TopicCache,
    scope: &str,
    model: &str,
    step: &'static str,
) -> Load {
    let session = WebSession {
        token_hash: String::new(),
        csrf: "timing".to_string(),
    };
    let started = Instant::now();
    let records: Vec<DocRecord> = reader
        .read(|conn| docs_records(conn, scope, DocsStatuses::Default))
        .unwrap();
    let records_ms = started.elapsed().as_secs_f64() * 1000.0;

    let started = Instant::now();
    let ids: Vec<String> = records.iter().map(|record| record.id.clone()).collect();
    let vectors: HashMap<String, Vec<f32>> = semantic.vectors_for(&ids);
    let vectors_ms = started.elapsed().as_secs_f64() * 1000.0;
    let shown = records.len();
    let with_vector = vectors.len();

    let started = Instant::now();
    let html = scope_html(
        &session,
        scope,
        DocsStatuses::Default,
        records,
        vectors,
        Grouping::Topics,
        model,
        cache,
    )
    .into_string();
    let page_ms = started.elapsed().as_secs_f64() * 1000.0;

    Load {
        step,
        records_ms,
        vectors_ms,
        page_ms,
        bytes: html.len(),
        shown,
        with_vector,
        html,
    }
}

fn report(scope: &str, load: &Load) {
    println!(
        "{scope} | {:<28} | shown {:>5} | vectors {:>5} | records {:>7.1} ms | vectors_for {:>7.1} ms | page {:>8.1} ms | total {:>8.1} ms | html {} bytes",
        load.step,
        load.shown,
        load.with_vector,
        load.records_ms,
        load.vectors_ms,
        load.page_ms,
        load.total_ms(),
        load.bytes
    );
}

fn labels(html: &str) -> Vec<String> {
    let headings =
        Regex::new(r#"<h2 id="topic-\d+">(.*?) <span class="count">(\d+)</span>"#).unwrap();

    headings
        .captures_iter(html)
        .map(|captures| format!("{} ({})", &captures[1], &captures[2]))
        .collect()
}

#[test]
#[ignore]
fn docs_pages_load_fast_on_a_copy() {
    let path = std::env::var("CK_DOCS_DB").expect("CK_DOCS_DB must name a copy of a database");
    let (model, dims): (String, usize) = {
        let probe = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("cannot open the copy");

        probe
            .query_row(
                "SELECT model, dims FROM record_vectors GROUP BY model, dims ORDER BY COUNT(*) DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as usize)),
            )
            .expect("the copy has no vectors")
    };
    let mut store = Store::open(std::path::Path::new(&path)).expect("cannot open the copy");
    let index: VectorIndex = store.load_vectors(&model, dims).unwrap();
    let semantic = Semantic::new(&model, ck::embedding::EngineState::Ready);
    semantic.install(
        Arc::new(StandIn {
            model: model.clone(),
            dims,
        }),
        index,
    );

    let reader = DocsReader::open(std::path::Path::new(&path)).expect("cannot open the reader");
    let scopes = reader
        .read(|conn| docs_scopes(conn, DocsStatuses::Default))
        .unwrap();
    let largest = scopes
        .iter()
        .filter(|(scope, _)| scope != "global")
        .max_by_key(|(_, count)| *count)
        .map(|(scope, _)| scope.clone())
        .expect("the copy has no repository scope");
    println!("model {model}, dims {dims}, scopes {}", scopes.len());

    let mut failures = Vec::new();
    for scope in ["global", largest.as_str()] {
        let cache = TopicCache::default();
        let mut loads = Vec::new();
        loads.push(load(&reader, &semantic, &cache, scope, &model, "cold"));
        loads.push(load(
            &reader,
            &semantic,
            &cache,
            scope,
            &model,
            "warm (repeat)",
        ));

        let records = reader
            .read(|conn| docs_records(conn, scope, DocsStatuses::Default))
            .unwrap();
        let target = records.first().expect("the scope has no records");
        let head = store.get_record(&target.id).unwrap().unwrap();
        let mut state = head.state.clone();
        state.content.body.push_str("\nedited by the timing test");
        store
            .write_version(
                &head.id,
                head.version,
                state,
                &Change {
                    action: Action::Edit,
                    device: Some("timing".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
        loads.push(load(
            &reader,
            &semantic,
            &cache,
            scope,
            &model,
            "first after edit",
        ));

        let mut vector = semantic
            .vectors_for(std::slice::from_ref(&target.id))
            .remove(&target.id)
            .expect("the edited record has no vector");
        vector[0] += 0.5;
        semantic.apply(&[IndexChange::Upsert {
            id: target.id.clone(),
            scope: scope.to_string(),
            status: target.status,
            valid_until: None,
            embedding: Embedding::from_f32(&vector).unwrap(),
        }]);
        loads.push(load(
            &reader,
            &semantic,
            &cache,
            scope,
            &model,
            "first after new vector",
        ));
        loads.push(load(
            &reader,
            &semantic,
            &cache,
            scope,
            &model,
            "warm after new vector",
        ));

        for load in &loads {
            report(scope, load);
            if load.total_ms() >= 1000.0 {
                failures.push(format!("{scope} {}: {:.1} ms", load.step, load.total_ms()));
            }
        }
        let topics = labels(&loads[0].html);
        println!("topics of {scope}: {}", topics.len());
        for label in topics {
            println!("  {label}");
        }
    }

    assert!(failures.is_empty(), "over one second: {failures:?}");
}
