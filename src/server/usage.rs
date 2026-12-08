use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use jiff::Timestamp;
use tokio::sync::watch;

use crate::server::{ApiError, AppState, run_store};
use crate::store::usage::{UsageDelta, ZeroResult};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UseKind {
    Search,
    Get,
    Related,
}

#[derive(Default)]
pub struct PendingUsage {
    pub records: BTreeMap<String, UsageDelta>,
    pub zero: Vec<ZeroResult>,
}

const PENDING_ZERO_RESULTS: usize = 1_000;

pub struct UsageBuffer {
    pending: Mutex<PendingUsage>,
    flushing: tokio::sync::Mutex<()>,
}

impl Default for UsageBuffer {
    fn default() -> Self {
        UsageBuffer::new()
    }
}

impl UsageBuffer {
    pub fn new() -> UsageBuffer {
        UsageBuffer {
            pending: Mutex::new(PendingUsage::default()),
            flushing: tokio::sync::Mutex::new(()),
        }
    }

    pub fn count<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a str>,
        kind: UseKind,
        at: Timestamp,
        generation: i64,
    ) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for id in ids {
            if pending
                .records
                .get(id)
                .is_some_and(|delta| delta.generation > generation)
            {
                continue;
            }
            let delta = pending
                .records
                .entry(id.to_string())
                .or_insert_with(|| UsageDelta {
                    generation,
                    search_hits: 0,
                    gets: 0,
                    related_hits: 0,
                    last_used_at: at,
                });
            if delta.generation < generation {
                *delta = UsageDelta {
                    generation,
                    search_hits: 0,
                    gets: 0,
                    related_hits: 0,
                    last_used_at: at,
                };
            }
            match kind {
                UseKind::Search => delta.search_hits += 1,
                UseKind::Get => delta.gets += 1,
                UseKind::Related => delta.related_hits += 1,
            }
            delta.last_used_at = delta.last_used_at.max(at);
        }
    }

    pub fn zero_result(&self, entry: ZeroResult) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending.zero.push(entry);
        if pending.zero.len() > PENDING_ZERO_RESULTS {
            let excess = pending.zero.len() - PENDING_ZERO_RESULTS;
            pending.zero.drain(..excess);
        }
    }

    pub fn take(&self) -> PendingUsage {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        std::mem::take(&mut *pending)
    }

    pub fn restore(&self, restored: PendingUsage) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (id, delta) in restored.records {
            let slot = pending.records.entry(id).or_insert_with(|| UsageDelta {
                generation: delta.generation,
                search_hits: 0,
                gets: 0,
                related_hits: 0,
                last_used_at: delta.last_used_at,
            });
            if slot.generation > delta.generation {
                continue;
            }
            if slot.generation < delta.generation {
                *slot = UsageDelta {
                    generation: delta.generation,
                    search_hits: 0,
                    gets: 0,
                    related_hits: 0,
                    last_used_at: delta.last_used_at,
                };
            }
            slot.search_hits += delta.search_hits;
            slot.gets += delta.gets;
            slot.related_hits += delta.related_hits;
            slot.last_used_at = slot.last_used_at.max(delta.last_used_at);
        }
        let mut zeros = restored.zero;
        zeros.append(&mut pending.zero);
        if zeros.len() > PENDING_ZERO_RESULTS {
            let excess = zeros.len() - PENDING_ZERO_RESULTS;
            zeros.drain(..excess);
        }
        pending.zero = zeros;
    }

    pub fn pending_counts(&self) -> (usize, usize) {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        (pending.records.len(), pending.zero.len())
    }
}

pub const FLUSH_EVERY: Duration = Duration::from_secs(5);

pub async fn flush(state: &AppState) -> Result<(), ApiError> {
    let _guard = state.usage.flushing.lock().await;
    let pending = state.usage.take();
    if pending.records.is_empty() && pending.zero.is_empty() {
        return Ok(());
    }
    let records = pending.records.clone();
    let zero = pending.zero.clone();
    let result = run_store(state, move |store| store.record_usage(&records, &zero)).await;
    if result.is_err() {
        state.usage.restore(pending);
    }

    result
}

pub fn spawn_flusher(
    state: AppState,
    every: Duration,
    mut shutdown: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut failing = false;
        loop {
            tokio::select! {
                _ = shutdown.changed() => break,
                _ = tokio::time::sleep(every) => {}
            }
            match flush(&state).await {
                Ok(()) => failing = false,
                Err(error) => {
                    if !failing {
                        eprintln!(
                            "ck serve: usage counts not saved yet: {}",
                            error.body.message
                        );
                    }
                    failing = true;
                }
            }
        }
    })
}

pub async fn final_flush(state: &AppState) {
    let mut last_error = None;
    for attempt in 0..3 {
        match flush(state).await {
            Ok(()) => return,
            Err(error) => {
                last_error = Some(error.body.message);
                if attempt < 2 {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }
    let (counts, zeros) = state.usage.pending_counts();
    eprintln!(
        "ck serve: {counts} usage counts and {zeros} zero-result searches were not saved: {}",
        last_error.unwrap_or_default()
    );
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use jiff::Timestamp;

    use super::*;
    use crate::model::{Action, Change, RecordContent, RecordState};
    use crate::server::{run_store, test_state};
    use crate::store::Store;
    use crate::store::usage::UsageDelta;

    fn at(second: i64) -> Timestamp {
        ("2026-12-01T10:00:".to_string() + &format!("{second:02}") + "Z")
            .parse()
            .unwrap()
    }

    fn seed(store: &mut Store, title: &str) -> String {
        let content = RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: "body".to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        };
        store
            .create_record(
                RecordState::new_from_client(content, "dev", crate::model::now()),
                &Change {
                    action: Action::Add,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
            .unwrap()
            .id
    }

    fn zero(query: &str) -> ZeroResult {
        ZeroResult {
            query: query.to_string(),
            repo: None,
            all_repos: false,
            history: false,
            device: "dev".to_string(),
            at: at(0),
        }
    }

    #[test]
    fn buffer_merges_counts() {
        let buffer = UsageBuffer::new();

        buffer.count(["a"], UseKind::Search, at(0), 1);
        buffer.count(["a"], UseKind::Search, at(1), 1);
        buffer.count(["a"], UseKind::Get, at(2), 1);
        buffer.count(["b"], UseKind::Related, at(3), 1);

        let pending = buffer.take();
        assert_eq!(pending.records["a"].search_hits, 2);
        assert_eq!(pending.records["a"].gets, 1);
        assert_eq!(pending.records["a"].related_hits, 0);
        assert_eq!(pending.records["a"].last_used_at, at(2));
        assert_eq!(pending.records["b"].related_hits, 1);
        assert_eq!(buffer.pending_counts(), (0, 0));
    }

    #[test]
    fn restore_keeps_counts_after_a_failed_flush() {
        let buffer = UsageBuffer::new();
        buffer.count(["a"], UseKind::Search, at(0), 1);
        let taken = buffer.take();

        buffer.count(["a"], UseKind::Get, at(1), 1);
        buffer.restore(taken);

        let pending = buffer.take();
        assert_eq!(pending.records["a"].search_hits, 1);
        assert_eq!(pending.records["a"].gets, 1);
    }

    #[test]
    fn pending_zero_results_are_bounded() {
        let buffer = UsageBuffer::new();
        for index in 0..1_050 {
            buffer.zero_result(zero(&format!("q{index}")));
        }

        let pending = buffer.take();

        assert_eq!(pending.zero.len(), 1_000);
        assert_eq!(pending.zero[0].query, "q50");
        assert_eq!(pending.zero[999].query, "q1049");

        // A failed flush puts its entries back in front of the newer ones; the
        // bound still holds and the newest entries stay.
        let taken = pending;
        for index in 0..10 {
            buffer.zero_result(zero(&format!("new{index}")));
        }
        buffer.restore(taken);
        let pending = buffer.take();

        assert_eq!(pending.zero.len(), 1_000);
        assert_eq!(pending.zero[0].query, "q60");
        assert_eq!(pending.zero[989].query, "q1049");
        assert_eq!(pending.zero[999].query, "new9");
    }

    #[test]
    fn newer_generation_replaces_pending_counts() {
        let buffer = UsageBuffer::new();
        buffer.count(["a"], UseKind::Search, at(0), 1);
        buffer.count(["a"], UseKind::Get, at(1), 2);

        let pending = buffer.take();
        assert_eq!(pending.records["a"].generation, 2);
        assert_eq!(pending.records["a"].search_hits, 0);
        assert_eq!(pending.records["a"].gets, 1);

        buffer.count(["a"], UseKind::Search, at(2), 2);
        buffer.count(["a"], UseKind::Search, at(3), 1);
        let pending = buffer.take();
        assert_eq!(pending.records["a"].generation, 2);
        assert_eq!(pending.records["a"].search_hits, 1);

        buffer.count(["a"], UseKind::Search, at(4), 2);
        let mut restored = PendingUsage::default();
        restored.records.insert(
            "a".to_string(),
            UsageDelta {
                generation: 1,
                search_hits: 5,
                gets: 0,
                related_hits: 0,
                last_used_at: at(5),
            },
        );
        buffer.restore(restored);
        let pending = buffer.take();
        assert_eq!(pending.records["a"].generation, 2);
        assert_eq!(pending.records["a"].search_hits, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn flushes_run_one_at_a_time() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::open(&temp.path().join("ck.db")).unwrap();
        let id = seed(&mut store, "Deploy notes");
        let state = test_state(store);
        let generation = run_store(&state, |store| store.usage_generation())
            .await
            .unwrap();
        state
            .usage
            .count([id.as_str()], UseKind::Search, at(0), generation);

        let store_handle = Arc::clone(&state.store);
        let holder = std::thread::spawn(move || {
            let _guard = store_handle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::thread::sleep(Duration::from_millis(600));
        });
        // Let the holder acquire the store lock before the first flush runs.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let first_state = state.clone();
        let first = tokio::spawn(async move { flush(&first_state).await });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while state.usage.pending_counts() != (0, 0) {
            assert!(
                std::time::Instant::now() < deadline,
                "the first flush did not take the counts"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let second_state = state.clone();
        let second = tokio::spawn(async move { flush(&second_state).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!second.is_finished(), "the second flush returned early");

        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
        holder.join().unwrap();

        let stored = run_store(&state, |store| store.usage_status(5))
            .await
            .unwrap();
        assert_eq!(stored.most_used[0].id, id);
        assert_eq!(stored.most_used[0].search_hits, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_waits_for_a_running_flush_and_retries_after_busy() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ck.db");
        let mut store = Store::open(&path).unwrap();
        let id = seed(&mut store, "Deploy notes");
        let state = test_state(store);
        let generation = run_store(&state, |store| store.usage_generation())
            .await
            .unwrap();
        state
            .usage
            .count([id.as_str()], UseKind::Search, at(0), generation);

        let hold = crate::store::open_file(&path).unwrap();
        hold.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let flusher = spawn_flusher(state.clone(), Duration::from_millis(10), shutdown_rx);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while state.usage.pending_counts() != (0, 0) {
            assert!(
                std::time::Instant::now() < deadline,
                "the flush did not take the counts"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = shutdown_tx.send(true);
        let final_state = state.clone();
        let finish = tokio::spawn(async move {
            let _ = flusher.await;
            final_flush(&final_state).await;
        });

        tokio::time::sleep(Duration::from_secs(3)).await;
        hold.execute_batch("ROLLBACK").unwrap();
        tokio::time::timeout(Duration::from_secs(10), finish)
            .await
            .expect("the shutdown flush did not finish")
            .unwrap();

        let stored = run_store(&state, |store| store.usage_status(5))
            .await
            .unwrap();
        assert_eq!(stored.most_used[0].id, id);
        assert_eq!(stored.most_used[0].search_hits, 1);
    }
}
