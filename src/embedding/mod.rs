pub mod index;
pub mod install;
pub mod static_model;
pub mod sync;
pub mod test_hash;
pub mod unigram;
pub mod wordpiece;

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

pub trait Embedder: Send + Sync {
    fn model_id(&self) -> &str;
    fn dims(&self) -> usize;
    /// `None` means the text has no token the model knows.
    fn embed(&self, text: &str) -> Option<Embedding>;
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
        let model = "static-similarity-mrl-multilingual-v1";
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
}

struct Engine {
    embedder: Arc<dyn Embedder>,
    index: VectorIndex,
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
        };

        Arc::new(semantic)
    }

    pub fn install(&self, embedder: Arc<dyn Embedder>, index: VectorIndex) {
        let mut engine = self
            .engine
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *engine = Some(Engine { embedder, index });
    }

    pub fn set_state(&self, state: EngineState) {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = state;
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
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| embedder.embed(text)));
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
        match engine.as_ref() {
            Some(engine) => engine.index.nearest(query, k, VECTOR_MIN_COSINE, accept),
            None => Vec::new(),
        }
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

pub(crate) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        return text.to_string();
    }
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }

    "unknown panic".to_string()
}
