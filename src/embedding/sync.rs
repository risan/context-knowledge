use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::{EmbeddingConfig, EmbeddingModel};
use crate::embedding::e5::E5_SMALL;
use crate::embedding::install::{E5_SMALL_FILES, installed};
use crate::embedding::test_hash::TestHash;
use crate::embedding::{EngineState, Semantic};
use crate::store::{Store, StoreError};

/// Records embedded between two index updates. A new record is searchable by
/// vector only after its batch is applied, so a small batch keeps that lag to
/// seconds.
pub const EMBED_BATCH: usize = 32;

pub fn start(
    db: std::path::PathBuf,
    config: EmbeddingConfig,
    semantic: Arc<Semantic>,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("ck-embedding".to_string())
        .spawn(move || run(db, config, &semantic, &stop))
        .expect("cannot start the embedding thread")
}

fn run(db: std::path::PathBuf, config: EmbeddingConfig, semantic: &Semantic, stop: &AtomicBool) {
    let embedder: Arc<dyn crate::embedding::Embedder> = match &config.model {
        EmbeddingModel::None => {
            semantic.set_state(EngineState::Disabled);

            return;
        }
        EmbeddingModel::TestHash { concepts } => Arc::new(TestHash::new(concepts)),
        EmbeddingModel::E5Small => {
            if !installed(&config.dir, &E5_SMALL_FILES) {
                eprintln!(
                    "ck serve: embedding model {} is not installed in {}; run ck model install",
                    E5_SMALL.name,
                    config.dir.display()
                );
                semantic.set_state(EngineState::Missing);

                return;
            }
            semantic.set_state(EngineState::Loading);
            match crate::embedding::e5::load(&config.dir, &E5_SMALL) {
                Ok(model) => Arc::new(model),
                Err(error) => {
                    eprintln!("ck serve: embedding model failed: {error}");
                    semantic.set_state(EngineState::Failed(error));

                    return;
                }
            }
        }
    };

    let mut store = match Store::open(&db) {
        Ok(store) => store,
        Err(error) => {
            semantic.set_state(EngineState::Failed(format!(
                "cannot open the store for embedding: {error}"
            )));

            return;
        }
    };
    let index = store
        .queue_missing_vectors(embedder.model_id())
        .and_then(|_| store.load_vectors(embedder.model_id(), embedder.dims()));
    let index = match index {
        Ok(index) => index,
        Err(error) => {
            semantic.set_state(EngineState::Failed(format!(
                "cannot open the store for embedding: {error}"
            )));

            return;
        }
    };
    semantic.install(embedder, index);
    semantic.set_state(EngineState::Indexing);
    drain(&mut store, semantic, stop);
}

pub fn drain(store: &mut Store, semantic: &Semantic, stop: &AtomicBool) {
    let _draining = semantic.draining();
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        match store.embed_pending(semantic, EMBED_BATCH) {
            Ok(crate::store::vectors::EmbedRun::Panicked(error)) => {
                eprintln!("ck serve: embedding: {error}");

                return;
            }
            Ok(crate::store::vectors::EmbedRun::Applied { read, kept }) => {
                if semantic.state() == EngineState::Indexing
                    && indexing_done(read, kept, EMBED_BATCH)
                {
                    semantic.set_state(EngineState::Ready);
                }
                if read == 0 && !sleep_slices(stop, 500) {
                    return;
                }
            }
            Ok(crate::store::vectors::EmbedRun::NoEmbedder) => return,
            Err(StoreError::Busy(_)) => {
                if !sleep_slices(stop, 1000) {
                    return;
                }
            }
            Err(error) => {
                eprintln!("ck serve: embedding: {error}");
                if !sleep_slices(stop, 5000) {
                    return;
                }
            }
        }
    }
}

/// A short batch alone does not prove the backlog is in the index: a record whose
/// text changed during embedding stays queued and is embedded again first.
pub fn indexing_done(read: usize, kept: usize, batch: usize) -> bool {
    read < batch && kept == 0
}

/// Sleeps in 100 ms slices. Returns false when `stop` became set.
fn sleep_slices(stop: &AtomicBool, millis: u64) -> bool {
    let slices = millis.div_ceil(100);
    for _ in 0..slices {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    !stop.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EmbeddingConfig;
    use crate::embedding::test_hash::TestHash;
    use crate::embedding::{Embedder, GatedEmbedder, PanickingEmbedder};
    use crate::model::{Action, Change, RecordContent, RecordState};

    fn embedding_config(model: EmbeddingModel) -> EmbeddingConfig {
        EmbeddingConfig {
            model,
            dir: std::path::PathBuf::from("/nonexistent"),
        }
    }

    fn seed(store: &mut Store, title: &str, body: &str) {
        let content = RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        };
        let state = RecordState::new_from_client(content, "dev", crate::model::now());
        let change = Change {
            action: Action::Add,
            device: Some("dev".to_string()),
            restored_from: None,
        };
        store.create_record(state, &change).unwrap();
    }

    fn wait_for(predicate: impl Fn() -> bool, secs: u64) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while !predicate() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for the embedding thread"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    #[test]
    fn thread_embeds_the_backlog_then_is_ready() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        {
            let mut store = Store::open(&path).unwrap();
            for index in 0..5 {
                seed(&mut store, &format!("Note {index}"), "deploy on monday");
            }
        }
        let semantic = Semantic::new("test-hash", EngineState::Loading);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = start(
            path.clone(),
            embedding_config(EmbeddingModel::TestHash {
                concepts: Vec::new(),
            }),
            Arc::clone(&semantic),
            Arc::clone(&stop),
        );

        wait_for(|| semantic.state() == EngineState::Ready, 10);
        assert_eq!(semantic.indexed(), 5);
        assert_eq!(Store::open(&path).unwrap().embedding_pending().unwrap(), 0);

        stop.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !thread.is_finished() {
            assert!(
                std::time::Instant::now() < deadline,
                "the thread did not stop"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        thread.join().unwrap();
    }

    #[test]
    fn ready_waits_for_a_record_changed_during_the_startup_batch() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        {
            let mut store = Store::open(&path).unwrap();
            for index in 0..5 {
                seed(&mut store, &format!("Note {index}"), "deploy on monday");
            }
        }
        let (gated, texts, permits) = GatedEmbedder::new();
        let semantic = Semantic::with_embedder(Arc::new(gated));
        semantic.set_state(EngineState::Indexing);
        let stop = Arc::new(AtomicBool::new(false));
        let drain_semantic = Arc::clone(&semantic);
        let drain_stop = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let mut store = Store::open(&path).unwrap();
            drain(&mut store, &drain_semantic, &drain_stop);
        });

        let first = texts
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let record_id: String = {
            let conn = crate::store::open_file(&temp.path().join("ck.db")).unwrap();
            conn.query_row(
                "SELECT record_id FROM embed_queue ORDER BY record_id LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap()
        };
        {
            let mut other = Store::open(&temp.path().join("ck.db")).unwrap();
            let head = other.get_record(&record_id).unwrap().unwrap();
            let mut state = head.state.clone();
            state.content.body = "deploy on friday".to_string();
            other
                .write_version(
                    &record_id,
                    head.version,
                    state,
                    &Change {
                        action: Action::Edit,
                        device: Some("dev".to_string()),
                        restored_from: None,
                    },
                )
                .unwrap();
        }

        let mut old_texts = vec![first];
        for _ in 0..4 {
            permits.send(()).unwrap();
            old_texts.push(
                texts
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap(),
            );
        }
        permits.send(()).unwrap();
        let changed_text = texts
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(changed_text.contains("deploy on friday"), "{changed_text}");
        assert_eq!(semantic.state(), EngineState::Indexing);

        permits.send(()).unwrap();
        wait_for(|| semantic.state() == EngineState::Ready, 5);
        stop.store(true, Ordering::SeqCst);
        thread.join().unwrap();

        let embedder = TestHash::new(&[]);
        let query = embedder.embed(&changed_text).unwrap();
        let found = semantic.nearest(&query, 5, &|_, _, _| true);
        assert!(found.iter().any(|(id, _)| *id == record_id), "{found:?}");
    }

    #[test]
    fn indexing_done_needs_a_short_batch_with_nothing_kept() {
        assert!(indexing_done(5, 0, 256));
        assert!(!indexing_done(5, 1, 256));
        assert!(!indexing_done(256, 0, 256));
        assert!(indexing_done(0, 0, 256));
    }

    #[test]
    fn background_panic_ends_the_thread_as_failed() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        {
            let mut store = Store::open(&path).unwrap();
            seed(&mut store, "Note", "boom text");
        }
        let semantic = Semantic::with_embedder(Arc::new(PanickingEmbedder));
        semantic.set_state(EngineState::Indexing);
        let stop = Arc::new(AtomicBool::new(false));
        let mut store = Store::open(&path).unwrap();

        drain(&mut store, &semantic, &stop);

        assert!(matches!(semantic.state(), EngineState::Failed(_)));
        assert_eq!(store.embedding_pending().unwrap(), 1);
    }

    #[test]
    fn missing_files_set_missing() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let semantic = Semantic::new("multilingual-e5-small", EngineState::Loading);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = start(
            path,
            embedding_config(EmbeddingModel::E5Small),
            Arc::clone(&semantic),
            stop,
        );
        thread.join().unwrap();

        assert_eq!(semantic.state(), EngineState::Missing);
    }

    #[test]
    fn corrupt_files_set_failed() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("model");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, size) in [
            ("tokenizer.json", 17_082_730_u64),
            ("model_quantized.onnx", 118_308_185_u64),
        ] {
            let file = std::fs::File::create(dir.join(name)).unwrap();
            file.set_len(size).unwrap();
        }
        let path = temp.path().join("ck.db");
        let semantic = Semantic::new("multilingual-e5-small", EngineState::Loading);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = start(
            path,
            EmbeddingConfig {
                model: EmbeddingModel::E5Small,
                dir,
            },
            Arc::clone(&semantic),
            stop,
        );
        thread.join().unwrap();

        assert!(matches!(semantic.state(), EngineState::Failed(_)));
    }
}
