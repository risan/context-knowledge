pub mod e5;
pub mod index;
pub mod install;
pub mod sync;
pub mod test_hash;
pub mod unigram;

pub use index::VectorIndex;

use std::sync::Arc;

pub const MAX_EMBED_CHARS: usize = 20_000;
pub const VECTOR_MIN_COSINE: f32 = 0.10;

/// An L2-normalized vector, quantized per value to `i8` with one shared scale.
#[derive(Clone, Debug, PartialEq)]
pub struct Embedding {
    pub values: Vec<i8>,
    pub scale: f32,
}

impl Embedding {
    pub fn from_f32(values: &[f32]) -> Option<Embedding> {
        let norm = values.iter().map(|value| value * value).sum::<f32>().sqrt();
        if norm == 0.0 || !norm.is_finite() {
            return None;
        }
        let normalized: Vec<f32> = values.iter().map(|value| value / norm).collect();
        let largest = normalized
            .iter()
            .fold(0.0_f32, |largest, value| largest.max(value.abs()));
        if largest == 0.0 {
            return None;
        }
        let scale = largest / 127.0;
        let values = normalized
            .iter()
            .map(|value| (value / scale).round().clamp(-127.0, 127.0) as i8)
            .collect();

        Some(Embedding { values, scale })
    }

    pub fn cosine(&self, other: &Embedding) -> f32 {
        if self.values.len() != other.values.len() {
            return 0.0;
        }
        let dot: i32 = self
            .values
            .iter()
            .zip(&other.values)
            .map(|(left, right)| i32::from(*left) * i32::from(*right))
            .sum();

        dot as f32 * self.scale * other.scale
    }

    pub fn to_blob(&self) -> Vec<u8> {
        self.values.iter().map(|value| *value as u8).collect()
    }

    pub fn from_blob(blob: &[u8], scale: f32, dims: usize) -> Option<Embedding> {
        if blob.len() != dims {
            return None;
        }
        let values = blob.iter().map(|value| *value as i8).collect();

        Some(Embedding { values, scale })
    }
}

#[derive(Debug)]
pub struct Expired;

pub trait Embedder: Send + Sync {
    fn model_id(&self) -> &str;
    fn dims(&self) -> usize;
    /// `None` means the text has no token the model knows.
    fn embed(&self, text: &str) -> Option<Embedding>;
    fn embed_query(&self, text: &str) -> Option<Embedding> {
        self.embed(text)
    }
    fn embed_until(
        &self,
        text: &str,
        _deadline: std::time::Instant,
    ) -> Result<Option<Embedding>, Expired> {
        Ok(self.embed(text))
    }
    fn min_cosine(&self) -> f32 {
        VECTOR_MIN_COSINE
    }
}

pub const PREPARED_JOBS: usize = 64;

#[derive(Debug)]
pub struct NotPrepared {
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preparation {
    Done,
    OutOfTime { done: usize, total: usize },
    NotReady,
}

/// The text of a record that is embedded: the fields and joins of `records_fts`,
/// cut to `MAX_EMBED_CHARS` on a char boundary.
pub fn record_text(title: &str, aliases: &str, body: &str) -> String {
    format!("{title}\n{aliases}\n{body}")
        .chars()
        .take(MAX_EMBED_CHARS)
        .collect()
}

#[cfg(test)]
pub(crate) struct GatedEmbedder {
    inner: crate::embedding::test_hash::TestHash,
    sender: std::sync::mpsc::Sender<String>,
    permits: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

#[cfg(test)]
impl GatedEmbedder {
    pub(crate) fn new() -> (
        Self,
        std::sync::mpsc::Receiver<String>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (sender, texts) = std::sync::mpsc::channel();
        let (permits, receiver) = std::sync::mpsc::channel();

        (
            GatedEmbedder {
                inner: crate::embedding::test_hash::TestHash::new(&[]),
                sender,
                permits: std::sync::Mutex::new(receiver),
            },
            texts,
            permits,
        )
    }
}

#[cfg(test)]
impl Embedder for GatedEmbedder {
    fn model_id(&self) -> &str {
        self.inner.model_id()
    }

    fn dims(&self) -> usize {
        self.inner.dims()
    }

    fn embed(&self, text: &str) -> Option<Embedding> {
        let _ = self.sender.send(text.to_string());
        let permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = permits.recv();

        self.inner.embed(text)
    }
}

#[cfg(test)]
pub(crate) struct HeldEmbedder {
    inner: crate::embedding::test_hash::TestHash,
    pub(crate) session: std::sync::Mutex<()>,
}

#[cfg(test)]
impl HeldEmbedder {
    pub(crate) fn new() -> HeldEmbedder {
        HeldEmbedder {
            inner: crate::embedding::test_hash::TestHash::new(&[]),
            session: std::sync::Mutex::new(()),
        }
    }
}

#[cfg(test)]
impl Embedder for HeldEmbedder {
    fn model_id(&self) -> &str {
        self.inner.model_id()
    }

    fn dims(&self) -> usize {
        self.inner.dims()
    }

    fn embed(&self, text: &str) -> Option<Embedding> {
        let _session = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        self.inner.embed(text)
    }

    fn embed_until(
        &self,
        text: &str,
        deadline: std::time::Instant,
    ) -> Result<Option<Embedding>, Expired> {
        loop {
            if let Ok(_session) = self.session.try_lock() {
                return Ok(self.inner.embed(text));
            }
            if std::time::Instant::now() >= deadline {
                return Err(Expired);
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
pub(crate) struct PanickingEmbedder;

#[cfg(test)]
impl Embedder for PanickingEmbedder {
    fn model_id(&self) -> &str {
        "panicking"
    }

    fn dims(&self) -> usize {
        8
    }

    fn embed(&self, text: &str) -> Option<Embedding> {
        if text.contains("boom") {
            panic!("boom text");
        }

        Embedding::from_f32(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedding_is_normalized_and_quantized() {
        let embedding = Embedding::from_f32(&[3.0, 4.0]).unwrap();

        assert!(embedding.cosine(&embedding) > 0.99);
        assert!(embedding.values.iter().any(|value| value.abs() == 127));
    }

    #[test]
    fn zero_or_nan_vector_has_no_embedding() {
        assert!(Embedding::from_f32(&[0.0, 0.0]).is_none());
        assert!(Embedding::from_f32(&[f32::NAN, 1.0]).is_none());
    }

    #[test]
    fn cosine_matches_f32() {
        let mut vectors = Vec::new();
        for seed in 0..20_u64 {
            let values: Vec<f32> = (0..512)
                .map(|index| {
                    let state = seed.wrapping_mul(6364136223846793005) ^ (index as u64);
                    ((state >> 33) as f32 / u32::MAX as f32) * 2.0 - 1.0
                })
                .collect();
            vectors.push(values);
        }
        for (left_index, left) in vectors.iter().enumerate() {
            for right in vectors.iter().skip(left_index + 1) {
                let f32_dot: f32 = left
                    .iter()
                    .zip(right)
                    .map(|(left, right)| left * right)
                    .sum();
                let f32_left = left.iter().map(|value| value * value).sum::<f32>().sqrt();
                let f32_right = right.iter().map(|value| value * value).sum::<f32>().sqrt();
                let expected = f32_dot / (f32_left * f32_right);
                let actual = Embedding::from_f32(left)
                    .unwrap()
                    .cosine(&Embedding::from_f32(right).unwrap());

                assert!((actual - expected).abs() < 0.02, "{actual} vs {expected}");
            }
        }
    }

    #[test]
    fn blob_round_trip() {
        let embedding = Embedding::from_f32(&[1.0, -2.0, 3.5]).unwrap();
        let blob = embedding.to_blob();
        let restored = Embedding::from_blob(&blob, embedding.scale, blob.len()).unwrap();

        assert_eq!(restored, embedding);
        assert!(Embedding::from_blob(&blob, embedding.scale, blob.len() + 1).is_none());
    }

    #[test]
    fn query_reasons_per_state() {
        let model = "multilingual-e5-small";
        let cases = [
            (
                EngineState::Disabled,
                "embeddings are turned off (embedding model \"none\")".to_string(),
            ),
            (
                EngineState::Missing,
                format!(
                    "embedding model {model} is not installed; run ck model install on the server host"
                ),
            ),
            (
                EngineState::Loading,
                format!("embedding model {model} is loading"),
            ),
            (
                EngineState::Indexing,
                "the embedding index is being built".to_string(),
            ),
            (
                EngineState::Failed("bad file".to_string()),
                "embedding model failed: bad file".to_string(),
            ),
            (EngineState::Ready, String::new()),
        ];
        for (state, expected) in cases {
            let semantic = Semantic::new(model, state);

            assert_eq!(semantic.reason(), expected);
        }
    }

    #[test]
    fn query_without_tokens_is_no_tokens() {
        let semantic =
            Semantic::with_embedder(Arc::new(crate::embedding::test_hash::TestHash::new(&[])));

        assert_eq!(semantic.query("!!!"), QueryVector::NoTokens);
    }

    #[test]
    fn panicking_embedder_fails_the_engine() {
        let semantic = Semantic::with_embedder(Arc::new(PanickingEmbedder));

        match semantic.query("boom text") {
            QueryVector::NotReady(reason) => {
                assert_eq!(
                    reason,
                    "embedding model failed: embedding panicked: boom text"
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(semantic.state(), EngineState::Failed(_)));
    }

    struct SplitEmbedder;

    impl Embedder for SplitEmbedder {
        fn model_id(&self) -> &str {
            "split"
        }

        fn dims(&self) -> usize {
            2
        }

        fn embed(&self, _text: &str) -> Option<Embedding> {
            Embedding::from_f32(&[0.0, 1.0])
        }

        fn embed_query(&self, _text: &str) -> Option<Embedding> {
            Embedding::from_f32(&[1.0, 0.0])
        }
    }

    #[test]
    fn query_uses_embed_query_and_passage_uses_embed() {
        let semantic = Semantic::with_embedder(Arc::new(SplitEmbedder));
        let a = Embedding::from_f32(&[1.0, 0.0]).unwrap();
        let b = Embedding::from_f32(&[0.0, 1.0]).unwrap();

        assert_eq!(semantic.query("x"), QueryVector::Vector(a));
        assert_eq!(semantic.passage("x").unwrap(), QueryVector::Vector(b));
    }

    struct CountingEmbedder {
        inner: crate::embedding::test_hash::TestHash,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl CountingEmbedder {
        fn new() -> (CountingEmbedder, Arc<std::sync::atomic::AtomicUsize>) {
            let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

            (
                CountingEmbedder {
                    inner: crate::embedding::test_hash::TestHash::new(&[]),
                    calls: Arc::clone(&calls),
                },
                calls,
            )
        }
    }

    impl Embedder for CountingEmbedder {
        fn model_id(&self) -> &str {
            self.inner.model_id()
        }

        fn dims(&self) -> usize {
            self.inner.dims()
        }

        fn embed(&self, text: &str) -> Option<Embedding> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

            self.inner.embed(text)
        }
    }

    #[test]
    fn strict_passage_only_looks_up() {
        let (embedder, calls) = CountingEmbedder::new();
        let semantic = Semantic::with_embedder(Arc::new(embedder));
        {
            let guard = semantic.strict(&[]);
            let NotPrepared { text } = semantic.passage("x").unwrap_err();
            assert_eq!(text, "x");
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
            assert_eq!(
                semantic.prepare(7, &["x".to_string()], None),
                Preparation::Done
            );
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert!(semantic.passage("x").is_ok());
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
            semantic.set_state(EngineState::Indexing);
            assert!(matches!(
                semantic.passage("x").unwrap(),
                QueryVector::NotReady(_)
            ));
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
            semantic.set_state(EngineState::Ready);
            drop(guard);
        }
        let _ = semantic.passage("y").unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn prepare_embeds_a_text_once() {
        let (embedder, calls) = CountingEmbedder::new();
        let semantic = Semantic::with_embedder(Arc::new(embedder));
        let a = "a".to_string();
        let b = "b".to_string();

        assert_eq!(
            semantic.prepare(1, &[a.clone(), b.clone()], None),
            Preparation::Done
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(
            semantic.prepare(1, &[a.clone(), b.clone()], None),
            Preparation::Done
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(semantic.prepare(2, &[a], None), Preparation::Done);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        semantic.set_state(EngineState::Indexing);
        assert_eq!(
            semantic.prepare(3, &["c".to_string()], None),
            Preparation::NotReady
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn prepare_stops_at_its_deadline_and_keeps_its_work() {
        let (gated, texts, permits) = GatedEmbedder::new();
        let semantic = Semantic::with_embedder(Arc::new(gated));
        let texts_to_prepare: Vec<String> = ["a", "b", "c"]
            .iter()
            .map(|text| text.to_string())
            .collect();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
        let thread = {
            let semantic = Arc::clone(&semantic);
            std::thread::spawn(move || semantic.prepare(1, &texts_to_prepare, Some(deadline)))
        };
        assert_eq!(
            texts
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            "a"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
        permits.send(()).unwrap();
        assert_eq!(
            thread.join().unwrap(),
            Preparation::OutOfTime { done: 1, total: 3 }
        );
        assert!(
            texts
                .recv_timeout(std::time::Duration::from_millis(100))
                .is_err()
        );

        let thread = {
            let semantic = Arc::clone(&semantic);
            std::thread::spawn(move || {
                semantic.prepare(
                    1,
                    &["a".to_string(), "b".to_string(), "c".to_string()],
                    None,
                )
            })
        };
        assert_eq!(
            texts
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            "b"
        );
        permits.send(()).unwrap();
        assert_eq!(
            texts
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            "c"
        );
        permits.send(()).unwrap();
        assert_eq!(thread.join().unwrap(), Preparation::Done);
    }

    #[test]
    fn strict_keeps_the_request_jobs_and_the_most_recent() {
        let (embedder, _calls) = CountingEmbedder::new();
        let semantic = Semantic::with_embedder(Arc::new(embedder));
        for job in 1..=70 {
            semantic.prepare(job, &[format!("text {job}")], None);
        }
        {
            let _guard = semantic.strict(&[1]);

            assert!(semantic.passage("text 1").is_ok());
            assert!(semantic.passage("text 70").is_ok());
            assert!(semantic.passage("text 8").is_ok());
            assert!(matches!(
                semantic.passage("text 2"),
                Err(NotPrepared { .. })
            ));
        }
    }

    #[test]
    fn preparing_never_removes_a_guarded_steps_passages() {
        let semantic =
            Semantic::with_embedder(Arc::new(crate::embedding::test_hash::TestHash::new(&[])));
        semantic.prepare(1, &["text 1".to_string()], None);
        let guard = semantic.strict(&[1]);
        for job in 2..=200 {
            semantic.prepare(job, &[format!("text {job}")], None);
        }

        assert!(semantic.passage("text 1").is_ok());
        drop(guard);
    }

    struct Renamed(Arc<crate::embedding::test_hash::TestHash>);

    impl Embedder for Renamed {
        fn model_id(&self) -> &str {
            "renamed"
        }

        fn dims(&self) -> usize {
            self.0.dims()
        }

        fn embed(&self, text: &str) -> Option<Embedding> {
            self.0.embed(text)
        }
    }

    fn upsert_change(id: &str, values: &[f32]) -> crate::embedding::index::IndexChange {
        crate::embedding::index::IndexChange::Upsert {
            id: id.to_string(),
            scope: "global".to_string(),
            status: crate::model::Status::Unverified,
            valid_until: None,
            embedding: Embedding::from_f32(values).unwrap(),
        }
    }

    #[test]
    fn vectors_for_reads_the_installed_index() {
        let (embedder, _calls) = CountingEmbedder::new();
        let semantic = Semantic::with_embedder(Arc::new(embedder));
        let dims = semantic.embedder().unwrap().dims();
        let mut values = vec![0.0_f32; dims];
        values[0] = 1.0;
        semantic.apply(&[upsert_change("known", &values)]);
        let ids = ["known".to_string(), "unknown".to_string()];

        for state in [EngineState::Ready, EngineState::Indexing] {
            semantic.set_state(state);
            let found = semantic.vectors_for(&ids);

            assert_eq!(found.len(), 1);
            assert!((found["known"][0] - 1.0).abs() <= 1.0 / 127.0);
        }

        let disabled = Semantic::new("none", EngineState::Disabled);

        assert!(disabled.vectors_for(&ids).is_empty());
    }

    #[test]
    fn another_model_misses() {
        let (embedder, calls) = CountingEmbedder::new();
        let semantic = Semantic::with_embedder(Arc::new(embedder));
        semantic.prepare(1, &["x".to_string()], None);
        let renamed = Renamed(Arc::new(crate::embedding::test_hash::TestHash::new(&[])));
        semantic.install(Arc::new(renamed), crate::embedding::VectorIndex::new(1024));
        {
            let _guard = semantic.strict(&[]);
            assert!(matches!(semantic.passage("x"), Err(NotPrepared { .. })));
        }
        assert_eq!(
            semantic.prepare(1, &["x".to_string()], None),
            Preparation::Done
        );
        assert!(calls.load(std::sync::atomic::Ordering::SeqCst) >= 1);
    }

    #[test]
    fn large_jobs_have_no_capacity_limit() {
        let semantic =
            Semantic::with_embedder(Arc::new(crate::embedding::test_hash::TestHash::new(&[])));
        let texts: Vec<String> = (0..5_000).map(|index| format!("text {index}")).collect();

        assert_eq!(semantic.prepare(1, &texts, None), Preparation::Done);
        {
            let _guard = semantic.strict(&[1]);
            for text in &texts {
                assert!(semantic.passage(text).is_ok());
            }
        }
    }

    #[test]
    fn passage_panic_fails_the_engine() {
        let semantic = Semantic::with_embedder(Arc::new(PanickingEmbedder));

        assert!(matches!(
            semantic.passage("boom").unwrap(),
            QueryVector::NotReady(_)
        ));
        assert!(matches!(semantic.state(), EngineState::Failed(_)));

        // `prepare` on a ready engine catches the panic itself.
        let fresh = Semantic::with_embedder(Arc::new(PanickingEmbedder));
        assert_eq!(fresh.state(), EngineState::Ready);
        assert_eq!(
            fresh.prepare(1, &["boom".to_string()], None),
            Preparation::NotReady
        );
        assert!(matches!(
            fresh.state(),
            EngineState::Failed(message) if message.contains("embedding panicked")
        ));
    }

    struct FloorEmbedder;

    impl Embedder for FloorEmbedder {
        fn model_id(&self) -> &str {
            "floor"
        }

        fn dims(&self) -> usize {
            2
        }

        fn embed(&self, _text: &str) -> Option<Embedding> {
            Embedding::from_f32(&[1.0, 0.0])
        }

        fn min_cosine(&self) -> f32 {
            0.9
        }
    }

    #[test]
    fn floor_comes_from_the_embedder() {
        let semantic = Semantic::with_embedder(Arc::new(FloorEmbedder));
        let query = Embedding::from_f32(&[1.0, 0.0]).unwrap();
        let neighbor = Embedding::from_f32(&[0.85, 0.526_782_9]).unwrap();
        semantic.apply(&[crate::embedding::index::IndexChange::Upsert {
            id: "n".to_string(),
            scope: "global".to_string(),
            status: crate::model::Status::Confirmed,
            valid_until: None,
            embedding: neighbor,
        }]);

        assert!(semantic.nearest(&query, 5, &|_, _, _| true).is_empty());
        assert!(semantic.min_cosine() > 0.85);
    }

    #[test]
    fn record_text_joins_and_cuts() {
        assert_eq!(
            record_text("Title", "one\ntwo", "Body"),
            "Title\none\ntwo\nBody"
        );

        let long = "é".repeat(25_000);
        let cut = record_text(&long, "", "");

        assert_eq!(cut.chars().count(), MAX_EMBED_CHARS);
        assert!(cut.starts_with('é'));
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum EngineState {
    Disabled,
    Missing,
    Loading,
    Indexing,
    Ready,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum QueryVector {
    Vector(Embedding),
    NoTokens,
    NotReady(String),
}

pub struct Semantic {
    model: String,
    state: std::sync::Mutex<EngineState>,
    engine: std::sync::RwLock<Option<Engine>>,
    prepared: std::sync::Mutex<Prepared>,
    strict: std::sync::atomic::AtomicBool,
    draining: std::sync::atomic::AtomicBool,
    applying: std::sync::atomic::AtomicBool,
    /// When the state last changed, so a build that never ends is visible.
    state_since: std::sync::Mutex<std::time::Instant>,
}

struct Engine {
    embedder: Arc<dyn Embedder>,
    index: VectorIndex,
}

struct Prepared {
    model: String,
    clock: u64,
    jobs: std::collections::HashMap<i64, JobPassages>,
}

struct JobPassages {
    touched: u64,
    map: std::collections::HashMap<[u8; 32], Option<Embedding>>,
}

impl Prepared {
    fn empty() -> Prepared {
        Prepared {
            model: String::new(),
            clock: 0,
            jobs: std::collections::HashMap::new(),
        }
    }
}

pub struct StrictGuard<'a> {
    semantic: &'a Semantic,
}

impl Drop for StrictGuard<'_> {
    fn drop(&mut self) {
        self.semantic
            .strict
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Held by the thread that embeds the queue; see `Semantic::draining`.
pub struct DrainGuard<'a> {
    semantic: &'a Semantic,
}

/// Held while an embedded batch is written to the database and to the index.
/// A batch clears the queue before its vectors reach the index, so a reader
/// that only checks the queue can miss them; see `Semantic::applying`.
pub struct ApplyGuard<'a> {
    semantic: &'a Semantic,
}

impl Drop for ApplyGuard<'_> {
    fn drop(&mut self) {
        self.semantic
            .applying
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Drop for DrainGuard<'_> {
    fn drop(&mut self) {
        self.semantic
            .draining
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl std::fmt::Debug for Semantic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Semantic")
            .field("model", &self.model)
            .field("state", &self.state())
            .finish()
    }
}

impl Semantic {
    pub fn new(model: &str, state: EngineState) -> Arc<Semantic> {
        Arc::new(Semantic {
            model: model.to_string(),
            state: std::sync::Mutex::new(state),
            engine: std::sync::RwLock::new(None),
            prepared: std::sync::Mutex::new(Prepared::empty()),
            strict: std::sync::atomic::AtomicBool::new(false),
            draining: std::sync::atomic::AtomicBool::new(false),
            applying: std::sync::atomic::AtomicBool::new(false),
            state_since: std::sync::Mutex::new(std::time::Instant::now()),
        })
    }

    pub fn with_embedder(embedder: Arc<dyn Embedder>) -> Arc<Semantic> {
        let dims = embedder.dims();
        let semantic = Semantic {
            model: embedder.model_id().to_string(),
            state: std::sync::Mutex::new(EngineState::Ready),
            engine: std::sync::RwLock::new(Some(Engine {
                embedder,
                index: VectorIndex::new(dims),
            })),
            prepared: std::sync::Mutex::new(Prepared::empty()),
            strict: std::sync::atomic::AtomicBool::new(false),
            draining: std::sync::atomic::AtomicBool::new(false),
            applying: std::sync::atomic::AtomicBool::new(false),
            state_since: std::sync::Mutex::new(std::time::Instant::now()),
        };

        Arc::new(semantic)
    }

    pub fn install(&self, embedder: Arc<dyn Embedder>, index: VectorIndex) {
        let mut engine = self
            .engine
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *engine = Some(Engine { embedder, index });
        drop(engine);
        *self
            .prepared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Prepared::empty();
    }

    pub fn set_state(&self, state: EngineState) {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = state;
        *self
            .state_since
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = std::time::Instant::now();
    }

    /// How long the engine has been loading or building, while it is.
    pub fn building_for(&self) -> Option<std::time::Duration> {
        if !self.is_building() {
            return None;
        }

        Some(
            self.state_since
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .elapsed(),
        )
    }

    /// Ages the current state, so a test can reach the build grace without
    /// waiting for it.
    #[cfg(test)]
    pub(crate) fn age_state(&self, age: std::time::Duration) {
        let mut since = self
            .state_since
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(past) = std::time::Instant::now().checked_sub(age) {
            *since = past;
        }
    }

    pub fn state(&self) -> EngineState {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn embedder(&self) -> Option<Arc<dyn Embedder>> {
        self.engine
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|engine| Arc::clone(&engine.embedder))
    }

    /// Marks the calling thread as the one embedding the queue until the guard
    /// drops. Without it nothing will ever empty the queue, so no one should
    /// wait for it.
    pub fn draining(&self) -> DrainGuard<'_> {
        self.draining
            .store(true, std::sync::atomic::Ordering::SeqCst);

        DrainGuard { semantic: self }
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Held while a batch is written to the database and the index; see
    /// `ApplyGuard`.
    pub fn applying(&self) -> ApplyGuard<'_> {
        self.applying
            .store(true, std::sync::atomic::Ordering::SeqCst);

        ApplyGuard { semantic: self }
    }

    pub fn is_applying(&self) -> bool {
        self.applying.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether the model is absent or broken, so search answers from keywords
    /// and nothing ever becomes ready.
    pub fn is_missing_or_failed(&self) -> bool {
        matches!(
            self.state(),
            EngineState::Disabled | EngineState::Missing | EngineState::Failed(_)
        )
    }

    /// Whether the index is still being loaded or built.
    pub fn is_building(&self) -> bool {
        matches!(self.state(), EngineState::Loading | EngineState::Indexing)
    }

    pub fn dims(&self) -> Option<usize> {
        self.embedder().map(|embedder| embedder.dims())
    }

    pub fn indexed(&self) -> i64 {
        self.engine
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|engine| engine.index.len() as i64)
            .unwrap_or(0)
    }

    pub fn query(&self, text: &str) -> QueryVector {
        let state = self.state();
        if state != EngineState::Ready {
            return QueryVector::NotReady(self.reason());
        }
        let Some(embedder) = self.embedder() else {
            return QueryVector::NotReady(self.reason());
        };
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| embedder.embed_query(text)));
        match result {
            Ok(Some(embedding)) => QueryVector::Vector(embedding),
            Ok(None) => QueryVector::NoTokens,
            Err(payload) => {
                let message = panic_message(payload.as_ref());
                self.set_state(EngineState::Failed(format!(
                    "embedding panicked: {message}"
                )));

                QueryVector::NotReady(self.reason())
            }
        }
    }

    pub fn nearest(
        &self,
        query: &Embedding,
        k: usize,
        accept: &dyn Fn(&str, crate::model::Status, Option<jiff::Timestamp>) -> bool,
    ) -> Vec<(String, f32)> {
        let engine = self
            .engine
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The floor comes from the engine already borrowed: a second read of
        // `self.engine` would queue behind a waiting writer and deadlock.
        match engine.as_ref() {
            Some(engine) => engine
                .index
                .nearest(query, k, engine.embedder.min_cosine(), accept),
            None => Vec::new(),
        }
    }

    pub fn min_cosine(&self) -> f32 {
        self.embedder()
            .map(|embedder| embedder.min_cosine())
            .unwrap_or(VECTOR_MIN_COSINE)
    }

    /// A stored text: on the server it is a lookup of a prepared passage only.
    pub fn passage(&self, text: &str) -> Result<QueryVector, NotPrepared> {
        if self.state() != EngineState::Ready {
            return Ok(QueryVector::NotReady(self.reason()));
        }
        let Some(embedder) = self.embedder() else {
            return Ok(QueryVector::NotReady(self.reason()));
        };
        let key = passage_key(text);
        if self.strict.load(std::sync::atomic::Ordering::SeqCst) {
            let prepared = self
                .prepared
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if prepared.model == embedder.model_id() {
                for job in prepared.jobs.values() {
                    if let Some(entry) = job.map.get(&key) {
                        return Ok(match entry {
                            Some(embedding) => QueryVector::Vector(embedding.clone()),
                            None => QueryVector::NoTokens,
                        });
                    }
                }
            }

            return Err(NotPrepared {
                text: text.to_string(),
            });
        }
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| embedder.embed(text)));
        match result {
            Ok(Some(embedding)) => Ok(QueryVector::Vector(embedding)),
            Ok(None) => Ok(QueryVector::NoTokens),
            Err(payload) => {
                let message = panic_message(payload.as_ref());
                self.set_state(EngineState::Failed(format!(
                    "embedding panicked: {message}"
                )));

                Ok(QueryVector::NotReady(self.reason()))
            }
        }
    }

    /// Embeds missing passages outside any caller's lock. Additions never remove
    /// an entry; only `strict` drops whole jobs.
    pub fn prepare(
        &self,
        job: i64,
        texts: &[String],
        deadline: Option<std::time::Instant>,
    ) -> Preparation {
        if self.state() != EngineState::Ready {
            return Preparation::NotReady;
        }
        let Some(embedder) = self.embedder() else {
            return Preparation::NotReady;
        };
        let model = embedder.model_id().to_string();
        {
            let mut prepared = self
                .prepared
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if prepared.model != model {
                *prepared = Prepared::empty();
                prepared.model = model.clone();
            }
        }
        let total = texts.len();
        let mut done = 0;
        for text in texts {
            let key = passage_key(text);
            let existing = {
                let prepared = self
                    .prepared
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                prepared
                    .jobs
                    .values()
                    .find_map(|job| job.map.get(&key).cloned())
            };
            if let Some(entry) = existing {
                self.insert_prepared(job, key, entry);
                done += 1;
                continue;
            }
            if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                return Preparation::OutOfTime { done, total };
            }
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match deadline {
                    Some(deadline) => embedder.embed_until(text, deadline),
                    None => Ok(embedder.embed(text)),
                }));
            let entry = match result {
                Ok(Ok(entry)) => entry,
                Ok(Err(Expired)) => return Preparation::OutOfTime { done, total },
                Err(payload) => {
                    let message = panic_message(payload.as_ref());
                    self.set_state(EngineState::Failed(format!(
                        "embedding panicked: {message}"
                    )));

                    return Preparation::NotReady;
                }
            };
            self.insert_prepared(job, key, entry);
            done += 1;
        }

        Preparation::Done
    }

    fn insert_prepared(&self, job: i64, key: [u8; 32], entry: Option<Embedding>) {
        let mut prepared = self
            .prepared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prepared.clock += 1;
        let clock = prepared.clock;
        let passages = prepared.jobs.entry(job).or_insert_with(|| JobPassages {
            touched: clock,
            map: std::collections::HashMap::new(),
        });
        passages.touched = clock;
        passages.map.insert(key, entry);
    }

    /// Runs a step with passage lookups only, after keeping the request's jobs and
    /// the most recently prepared others.
    pub fn strict(&self, keep: &[i64]) -> StrictGuard<'_> {
        debug_assert!(
            !self.strict.load(std::sync::atomic::Ordering::SeqCst),
            "a strict guard is already live"
        );
        let mut prepared = self
            .prepared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(embedder) = self.embedder()
            && prepared.model != embedder.model_id()
        {
            *prepared = Prepared::empty();
            prepared.model = embedder.model_id().to_string();
        }
        if prepared.jobs.len() > PREPARED_JOBS {
            let mut order: Vec<(i64, u64, bool)> = prepared
                .jobs
                .iter()
                .map(|(job, passages)| (*job, passages.touched, keep.contains(job)))
                .collect();
            order.sort_by_key(|(_, touched, kept)| (std::cmp::Reverse(*kept), *touched));
            let keep_count = order.iter().filter(|(_, _, kept)| *kept).count();
            let drop_count = order.len() - PREPARED_JOBS.max(keep_count);
            let doomed: Vec<i64> = order
                .iter()
                .filter(|(_, _, kept)| !*kept)
                .take(drop_count)
                .map(|(job, _, _)| *job)
                .collect();
            for job in doomed {
                prepared.jobs.remove(&job);
            }
        }
        drop(prepared);
        self.strict.store(true, std::sync::atomic::Ordering::SeqCst);

        StrictGuard { semantic: self }
    }

    /// The vectors the installed index holds for `ids`, in any engine state.
    /// The read lock is released on return. Unknown ids are left out, and no
    /// installed engine gives an empty map.
    pub fn vectors_for(&self, ids: &[String]) -> std::collections::HashMap<String, Vec<f32>> {
        let engine = self
            .engine
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(engine) = engine.as_ref() else {
            return std::collections::HashMap::new();
        };

        ids.iter()
            .filter_map(|id| Some((id.clone(), engine.index.vector(id)?)))
            .collect()
    }

    pub fn apply(&self, changes: &[index::IndexChange]) {
        if let Some(engine) = self
            .engine
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
        {
            engine.index.apply(changes);
        }
    }

    pub fn status(&self, pending: i64) -> crate::api::EmbeddingStatus {
        let state = self.state();
        let embedder = self.embedder();
        let model = match &embedder {
            Some(embedder) => embedder.model_id().to_string(),
            None => self.model.clone(),
        };

        crate::api::EmbeddingStatus {
            model,
            state: match &state {
                EngineState::Disabled => crate::api::EmbeddingState::Disabled,
                EngineState::Missing => crate::api::EmbeddingState::Missing,
                EngineState::Loading => crate::api::EmbeddingState::Loading,
                EngineState::Indexing => crate::api::EmbeddingState::Indexing,
                EngineState::Ready => crate::api::EmbeddingState::Ready,
                EngineState::Failed(_) => crate::api::EmbeddingState::Failed,
            },
            error: match state {
                EngineState::Failed(error) => Some(error),
                _ => None,
            },
            dims: embedder.as_ref().map(|embedder| embedder.dims()),
            indexed: self.indexed(),
            pending,
        }
    }

    pub fn reason(&self) -> String {
        match self.state() {
            EngineState::Disabled => {
                "embeddings are turned off (embedding model \"none\")".to_string()
            }
            EngineState::Missing => format!(
                "embedding model {} is not installed; run ck model install on the server host",
                self.model
            ),
            EngineState::Loading => format!("embedding model {} is loading", self.model),
            EngineState::Indexing => "the embedding index is being built".to_string(),
            EngineState::Failed(error) => format!("embedding model failed: {error}"),
            EngineState::Ready => String::new(),
        }
    }
}

fn passage_key(text: &str) -> [u8; 32] {
    use sha2::Digest;

    let digest = sha2::Sha256::digest(text.as_bytes());
    let mut key = [0_u8; 32];
    key.copy_from_slice(&digest);

    key
}

pub(crate) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        return text.to_string();
    }
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }

    "unknown panic".to_string()
}
