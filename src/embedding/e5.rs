use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use ort::ep::CPU;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{Tensor, TensorElementType, ValueType};

use crate::embedding::unigram::Unigram;
use crate::embedding::{Embedder, Embedding, Expired};

pub struct E5Spec {
    pub name: &'static str,
    pub revision: &'static str,
    pub vocab: usize,
    pub dims: usize,
    pub max_tokens: usize,
}

pub const E5_SMALL: E5Spec = E5Spec {
    name: "multilingual-e5-small",
    revision: "761b726dd34fb83930e26aab4e9ac3899aa1fa78",
    vocab: 250_002,
    dims: 384,
    max_tokens: 512,
};

pub const E5_MIN_COSINE: f32 = 0.78;
pub const MODEL_FILE: &str = "model_quantized.onnx";
pub const TOKENIZER_FILE: &str = "tokenizer.json";

pub struct E5Model {
    model_id: String,
    dims: usize,
    max_tokens: usize,
    tokenizer: Unigram,
    session: Mutex<Session>,
    waiting_queries: AtomicUsize,
}

impl std::fmt::Debug for E5Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("E5Model")
            .field("model_id", &self.model_id)
            .field("dims", &self.dims)
            .finish()
    }
}

pub fn check_cpu(has_avx2: bool) -> Result<(), String> {
    if has_avx2 {
        return Ok(());
    }

    Err("this CPU lacks AVX2, which the bundled ONNX Runtime needs".to_string())
}

fn environment() -> Result<&'static ort::environment::Environment, String> {
    static ENVIRONMENT: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();

    ENVIRONMENT
        .get_or_init(|| {
            ort::init()
                .with_name("ck")
                .with_telemetry(false)
                .build()
                .map_err(|error| format!("cannot start ONNX Runtime: {error}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub fn load(dir: &Path, spec: &E5Spec) -> Result<E5Model, String> {
    #[cfg(target_arch = "x86_64")]
    check_cpu(std::arch::is_x86_feature_detected!("avx2"))?;

    let environment = environment()?;
    let model_path = dir.join(MODEL_FILE);
    let threads = std::thread::available_parallelism()
        .map(|count| count.get().min(2))
        .unwrap_or(1);
    let builder = Session::builder(environment)
        .map_err(|error| format!("cannot start an ONNX Runtime session: {error}"))?;
    let builder = builder
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(|error| format!("cannot configure ONNX Runtime: {error}"))?;
    let builder = builder
        .with_intra_threads(threads)
        .map_err(|error| format!("cannot configure ONNX Runtime: {error}"))?;
    let builder = builder
        .with_inter_threads(1)
        .map_err(|error| format!("cannot configure ONNX Runtime: {error}"))?;
    let builder = builder
        .with_intra_op_spinning(false)
        .map_err(|error| format!("cannot configure ONNX Runtime: {error}"))?;
    let builder = builder
        .with_prepacking(true)
        .map_err(|error| format!("cannot configure ONNX Runtime: {error}"))?;
    let mut builder = builder
        .with_execution_providers([CPU::default().with_arena_allocator(false).build()])
        .map_err(|error| format!("cannot configure ONNX Runtime: {error}"))?;
    let session = builder
        .commit_from_file(&model_path)
        .map_err(|error| format!("cannot load {}: {error}", model_path.display()))?;
    check_io(&session, &model_path, spec)?;

    let tokenizer_path = dir.join(TOKENIZER_FILE);
    let tokenizer_text = std::fs::read_to_string(&tokenizer_path)
        .map_err(|error| format!("cannot read {}: {error}", tokenizer_path.display()))?;
    let tokenizer = Unigram::from_tokenizer_json(&tokenizer_text, spec.vocab)?;

    Ok(E5Model {
        model_id: format!(
            "{}@{}/{}",
            spec.name,
            &spec.revision[..7.min(spec.revision.len())],
            spec.dims
        ),
        dims: spec.dims,
        max_tokens: spec.max_tokens,
        tokenizer,
        session: Mutex::new(session),
        waiting_queries: AtomicUsize::new(0),
    })
}

fn check_io(session: &Session, path: &Path, spec: &E5Spec) -> Result<(), String> {
    let inputs: Vec<(&str, bool)> = session
        .inputs()
        .iter()
        .map(|input| {
            (
                input.name(),
                matches!(
                    input.dtype(),
                    ValueType::Tensor {
                        ty: TensorElementType::Int64,
                        ..
                    }
                ),
            )
        })
        .collect();
    let expected_inputs = ["input_ids", "attention_mask", "token_type_ids"];
    let inputs_ok = expected_inputs.iter().all(|name| {
        inputs
            .iter()
            .any(|(candidate, is_int64)| candidate == name && *is_int64)
    });
    let output = session.outputs().iter().find(|output| {
        output.name() == "last_hidden_state"
            && matches!(
                output.dtype(),
                ValueType::Tensor {
                    ty: TensorElementType::Float32,
                    ..
                }
            )
    });
    let dims_ok = output.is_some_and(|output| {
        if let ValueType::Tensor { shape, .. } = output.dtype() {
            shape.last().copied() == Some(spec.dims as i64)
        } else {
            false
        }
    });
    if !inputs_ok || output.is_none() || !dims_ok {
        return Err(format!(
            "{}: unexpected model inputs or outputs: inputs {inputs:?}, output {:?}, expected last_hidden_state with {} dims",
            path.display(),
            output.map(|output| output.dtype()),
            spec.dims
        ));
    }

    Ok(())
}

#[derive(Clone, Copy)]
enum Admission {
    Query,
    Background,
    Until(std::time::Instant),
}

impl E5Model {
    /// The session when it is free; a session poisoned by an earlier panic is
    /// recovered, as every other lock is.
    fn try_session(&self) -> Option<std::sync::MutexGuard<'_, Session>> {
        match self.session.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    fn vector(&self, prefixed: &str, admission: Admission) -> Result<Option<Embedding>, Expired> {
        let ids = self.tokenizer.encode(prefixed, self.max_tokens);
        let length = ids.len();
        let input_ids: Vec<i64> = ids.into_iter().map(i64::from).collect();
        let attention: Vec<i64> = vec![1; length];
        let token_types: Vec<i64> = vec![0; length];
        let input_ids = Tensor::from_array(([1_usize, length], input_ids))
            .map_err(|error| panic!("onnx runtime: {error}"))?;
        let attention = Tensor::from_array(([1_usize, length], attention))
            .map_err(|error| panic!("onnx runtime: {error}"))?;
        let token_types = Tensor::from_array(([1_usize, length], token_types))
            .map_err(|error| panic!("onnx runtime: {error}"))?;
        let mut session = match admission {
            Admission::Query => {
                self.waiting_queries.fetch_add(1, Ordering::SeqCst);
                let guard = self
                    .session
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                self.waiting_queries.fetch_sub(1, Ordering::SeqCst);

                guard
            }
            Admission::Background => loop {
                if self.waiting_queries.load(Ordering::SeqCst) == 0
                    && let Some(guard) = self.try_session()
                {
                    break guard;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            },
            Admission::Until(deadline) => loop {
                if std::time::Instant::now() >= deadline {
                    return Err(Expired);
                }
                if self.waiting_queries.load(Ordering::SeqCst) == 0
                    && let Some(guard) = self.try_session()
                {
                    break guard;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            },
        };
        let outputs = session
            .run(ort::inputs![
                "input_ids" => input_ids,
                "attention_mask" => attention,
                "token_type_ids" => token_types,
            ])
            .map_err(|error| panic!("onnx runtime: {error}"))?;
        let (shape, data) = outputs["last_hidden_state"]
            .try_extract_tensor::<f32>()
            .map_err(|error| panic!("onnx runtime: {error}"))?;
        let dims = self.dims;
        if shape.len() != 3 || shape[2] as usize != dims || shape[1] as usize != length {
            panic!("onnx runtime: unexpected output shape {shape:?}");
        }
        let mut mean = vec![0.0_f32; dims];
        for row in 0..length {
            for (dim, value) in mean.iter_mut().enumerate() {
                *value += data[row * dims + dim];
            }
        }
        for value in &mut mean {
            *value /= length as f32;
        }

        Ok(Embedding::from_f32(&mean))
    }
}

impl Embedder for E5Model {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn dims(&self) -> usize {
        self.dims
    }

    fn embed(&self, text: &str) -> Option<Embedding> {
        self.vector(&format!("passage: {text}"), Admission::Background)
            .expect("a background inference has no deadline")
    }

    fn embed_until(
        &self,
        text: &str,
        deadline: std::time::Instant,
    ) -> Result<Option<Embedding>, Expired> {
        self.vector(&format!("passage: {text}"), Admission::Until(deadline))
    }

    fn embed_query(&self, text: &str) -> Option<Embedding> {
        self.vector(&format!("query: {text}"), Admission::Query)
            .expect("a query inference has no deadline")
    }

    fn min_cosine(&self) -> f32 {
        E5_MIN_COSINE
    }
}

#[cfg(test)]
pub(crate) fn write_tiny_onnx(path: &Path, rows: &[Vec<f32>], output: &str) {
    fn varint(value: u64, out: &mut Vec<u8>) {
        let mut value = value;
        while value >= 0x80 {
            out.push((value as u8) | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }

    fn tag(field: u32, wire: u32, out: &mut Vec<u8>) {
        varint(u64::from(field << 3 | wire), out);
    }

    fn bytes(field: u32, value: &[u8], out: &mut Vec<u8>) {
        tag(field, 2, out);
        varint(value.len() as u64, out);
        out.extend_from_slice(value);
    }

    fn string(field: u32, value: &str, out: &mut Vec<u8>) {
        bytes(field, value.as_bytes(), out);
    }

    fn uint(field: u32, value: u64, out: &mut Vec<u8>) {
        tag(field, 0, out);
        varint(value, out);
    }

    fn tensor(name: &str, data_type: u64, dims: &[u64], raw: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for dim in dims {
            uint(1, *dim, &mut out);
        }
        uint(2, data_type, &mut out);
        string(8, name, &mut out);
        bytes(9, raw, &mut out);

        out
    }

    fn value_info(name: &str, dims: &[Option<u64>], elem_type: u64) -> Vec<u8> {
        let mut shape = Vec::new();
        for dim in dims {
            let mut one = Vec::new();
            match dim {
                Some(value) => uint(1, *value, &mut one),
                None => string(2, "dynamic", &mut one),
            }
            bytes(1, &one, &mut shape);
        }
        let mut tensor_type = Vec::new();
        uint(1, elem_type, &mut tensor_type);
        bytes(2, &shape, &mut tensor_type);
        let mut kind = Vec::new();
        bytes(1, &tensor_type, &mut kind);
        let mut info = Vec::new();
        string(1, name, &mut info);
        bytes(2, &kind, &mut info);

        info
    }

    let dims = rows.first().map(Vec::len).unwrap_or(0);
    let mut table = Vec::with_capacity(rows.len() * dims * 4);
    for row in rows {
        for value in row {
            table.extend_from_slice(&value.to_le_bytes());
        }
    }
    let initializer = tensor("table", 1, &[rows.len() as u64, dims as u64], &table);
    let mut node = Vec::new();
    string(1, "table", &mut node);
    string(1, "input_ids", &mut node);
    string(2, output, &mut node);
    string(4, "Gather", &mut node);
    let mut graph = Vec::new();
    bytes(1, &node, &mut graph);
    bytes(5, &initializer, &mut graph);
    for name in ["input_ids", "attention_mask", "token_type_ids"] {
        bytes(11, &value_info(name, &[None, None], 7), &mut graph);
    }
    bytes(
        12,
        &value_info(output, &[None, None, Some(dims as u64)], 1),
        &mut graph,
    );
    let mut opset = Vec::new();
    string(1, "", &mut opset);
    uint(2, 13, &mut opset);
    let mut model = Vec::new();
    uint(1, 8, &mut model);
    bytes(7, &graph, &mut model);
    bytes(8, &opset, &mut model);
    std::fs::write(path, model).unwrap();
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::embedding::{QueryVector, Semantic};

    fn pieces() -> Vec<(&'static str, f64)> {
        vec![
            ("\u{2581}passage", -1.0),
            ("\u{2581}query", -1.0),
            (":", -1.0),
            ("\u{2581}x", -1.0),
        ]
    }

    fn rows() -> Vec<Vec<f32>> {
        (0..9)
            .map(|index| vec![(index + 1) as f32, ((index * 2) % 5) as f32, 1.0, 0.5])
            .collect()
    }

    fn tiny(dir: &std::path::Path, rows: &[Vec<f32>], pieces: &[(&str, f64)]) -> E5Spec {
        let tokenizer = crate::embedding::unigram::tiny_tokenizer_json(pieces, &[]);
        std::fs::write(dir.join(TOKENIZER_FILE), tokenizer).unwrap();
        write_tiny_onnx(&dir.join(MODEL_FILE), rows, "last_hidden_state");

        E5Spec {
            name: "tiny",
            revision: "1234567890",
            vocab: pieces.len() + 5,
            dims: rows.first().map(Vec::len).unwrap_or(0),
            max_tokens: 8,
        }
    }

    fn model() -> (tempfile::TempDir, E5Model) {
        let temp = tempfile::tempdir().unwrap();
        let spec = tiny(temp.path(), &rows(), &pieces());
        let model = load(temp.path(), &spec).unwrap();

        (temp, model)
    }

    fn mean_of(model: &E5Model, ids: &[u32], rows: &[Vec<f32>]) -> Embedding {
        let mut mean = vec![0.0_f32; model.dims];
        for id in ids {
            for (dim, value) in mean.iter_mut().enumerate() {
                *value += rows[*id as usize][dim];
            }
        }
        for value in &mut mean {
            *value /= ids.len() as f32;
        }

        Embedding::from_f32(&mean).unwrap()
    }

    #[test]
    fn embeds_the_mean_of_all_token_rows() {
        let (_temp, model) = model();
        let ids = model.tokenizer.encode("passage: x", 8);
        let expected = mean_of(&model, &ids, &rows());
        let embedding = model.embed("x").unwrap();

        assert!(embedding.cosine(&expected) > 0.99);
        assert_eq!(ids[0], 0);
        assert_eq!(*ids.last().unwrap(), 2);
    }

    #[test]
    fn embed_until_gives_up_while_the_session_is_held() {
        let (_temp, model) = model();
        let session = model.session.lock().unwrap();
        let started = std::time::Instant::now();
        let deadline = started + std::time::Duration::from_millis(50);

        assert!(matches!(model.embed_until("x", deadline), Err(Expired)));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        drop(session);
        assert!(
            model
                .embed_until("x", started + std::time::Duration::from_secs(5))
                .is_ok()
        );
    }

    #[test]
    fn expired_deadline_starts_no_inference_on_a_free_session() {
        let (_temp, model) = model();
        let deadline = std::time::Instant::now();

        assert!(matches!(model.embed_until("x", deadline), Err(Expired)));
    }

    #[test]
    fn background_admission_recovers_a_poisoned_session() {
        let (_temp, model) = model();
        let model = Arc::new(model);
        let poisoner = Arc::clone(&model);
        let _ = std::thread::spawn(move || {
            let _session = poisoner.session.lock().unwrap();
            panic!("an inference panicked while it held the session");
        })
        .join();
        assert!(model.session.is_poisoned());

        let (sender, receiver) = std::sync::mpsc::channel();
        let background = Arc::clone(&model);
        std::thread::spawn(move || {
            let embedded = background.embed("x").is_some();
            let _ = sender.send(embedded);
        });
        assert_eq!(
            receiver.recv_timeout(std::time::Duration::from_secs(10)),
            Ok(true)
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        assert!(matches!(model.embed_until("x", deadline), Ok(Some(_))));
    }

    #[test]
    fn waiting_query_goes_before_passages() {
        let (_temp, model) = model();
        let model = Arc::new(model);
        let session = model.session.lock().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let background = {
            let model = Arc::clone(&model);
            let sender = sender.clone();
            std::thread::spawn(move || {
                let _ = model.embed("p");
                sender.send("background").unwrap();
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(50));
        let query = {
            let model = Arc::clone(&model);
            std::thread::spawn(move || {
                let _ = model.embed_query("q");
                sender.send("query").unwrap();
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(session);

        assert_eq!(
            receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            "query"
        );
        assert_eq!(
            receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            "background"
        );
        query.join().unwrap();
        background.join().unwrap();
    }

    #[test]
    fn query_and_passage_use_their_prefixes() {
        let (_temp, model) = model();
        let query = model.embed_query("x").unwrap();
        let passage = model.embed("x").unwrap();
        let query_ids = model.tokenizer.encode("query: x", 8);
        let passage_ids = model.tokenizer.encode("passage: x", 8);

        assert!(query.cosine(&mean_of(&model, &query_ids, &rows())) > 0.99);
        assert!(passage.cosine(&mean_of(&model, &passage_ids, &rows())) > 0.99);
        assert!(query.cosine(&passage) < 0.999);
    }

    #[test]
    fn long_text_is_cut_to_max_tokens() {
        let (_temp, model) = model();
        let text = "x ".repeat(20);
        let ids = model.tokenizer.encode(&format!("passage: {text}"), 8);
        let expected = mean_of(&model, &ids, &rows());

        assert_eq!(ids.len(), 8);
        assert!(model.embed(&text).unwrap().cosine(&expected) > 0.99);
    }

    #[test]
    fn model_id_and_floor() {
        let (_temp, model) = model();

        assert_eq!(model.model_id(), "tiny@1234567/4");
        assert_eq!(model.min_cosine(), E5_MIN_COSINE);
        assert_eq!(
            format!(
                "{}@{}/{}",
                E5_SMALL.name,
                &E5_SMALL.revision[..7],
                E5_SMALL.dims
            ),
            "multilingual-e5-small@761b726/384"
        );
    }

    #[test]
    fn not_onnx_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(MODEL_FILE), "not an onnx model").unwrap();
        std::fs::write(
            temp.path().join(TOKENIZER_FILE),
            crate::embedding::unigram::tiny_tokenizer_json(&pieces(), &[]),
        )
        .unwrap();
        let spec = E5Spec {
            name: "tiny",
            revision: "1234567890",
            vocab: pieces().len() + 5,
            dims: 4,
            max_tokens: 8,
        };

        let error = load(temp.path(), &spec).unwrap_err();

        assert!(error.contains("Protobuf parsing failed"), "{error}");
    }

    #[test]
    fn wrong_io_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let mut spec = tiny(temp.path(), &rows(), &pieces());
        write_tiny_onnx(&temp.path().join(MODEL_FILE), &rows(), "hidden");
        let error = load(temp.path(), &spec).unwrap_err();
        assert!(error.contains("last_hidden_state"), "{error}");
        write_tiny_onnx(&temp.path().join(MODEL_FILE), &rows(), "last_hidden_state");
        spec.dims = 5;
        let error = load(temp.path(), &spec).unwrap_err();
        assert!(error.contains("5"), "{error}");
    }

    #[test]
    fn unsupported_tokenizer_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let spec = tiny(temp.path(), &rows(), &pieces());
        std::fs::write(
            temp.path().join(TOKENIZER_FILE),
            r#"{"added_tokens":[],"normalizer":{},"pre_tokenizer":{},"post_processor":{},"model":{"type":"WordPiece","vocab":[]}}"#,
        )
        .unwrap();

        let error = load(temp.path(), &spec).unwrap_err();

        assert!(error.contains("model.type"), "{error}");
    }

    #[test]
    fn runtime_error_fails_the_engine() {
        let temp = tempfile::tempdir().unwrap();
        let short_rows = vec![vec![1.0_f32, 0.0, 0.0, 0.0]; 4];
        let spec = tiny(temp.path(), &short_rows, &pieces());
        let model = load(temp.path(), &spec).unwrap();
        let semantic = Semantic::with_embedder(Arc::new(model));

        match semantic.query("x") {
            QueryVector::NotReady(reason) => {
                assert!(reason.contains("onnx runtime:"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            semantic.state(),
            crate::embedding::EngineState::Failed(_)
        ));
    }

    #[test]
    fn two_models_share_one_environment() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let spec = tiny(first.path(), &rows(), &pieces());
        tiny(second.path(), &rows(), &pieces());
        let a = load(first.path(), &spec).unwrap();
        let b = load(second.path(), &spec).unwrap();

        assert!(a.embed("x").is_some());
        assert!(b.embed("x").is_some());
    }

    #[test]
    fn cpu_without_avx2_is_refused() {
        let error = check_cpu(false).unwrap_err();

        assert!(error.contains("AVX2"), "{error}");
        assert!(check_cpu(true).is_ok());
    }

    #[test]
    #[ignore = "needs CK_TEST_MODEL_DIR with the real model"]
    fn matches_reference_cosines_on_the_real_model() {
        let Ok(dir) = std::env::var("CK_TEST_MODEL_DIR") else {
            println!("CK_TEST_MODEL_DIR is not set; skipping the reference cosine test");

            return;
        };
        let model = load(std::path::Path::new(&dir), &E5_SMALL).unwrap();
        let q1 = model
            .embed_query("which weekday do we ship the gadget app to prod")
            .unwrap();
        let q2 = model
            .embed_query("pada hari apa rilis ke produksi")
            .unwrap();
        let p1 = model
            .embed("Widgets deploys run on Mondays\n\nProduction deploys of the widgets service run on Mondays, not Fridays.")
            .unwrap();
        let p2 = model
            .embed("Kafka retention is 7 days\n\nTopics on the event bus keep messages for seven days.")
            .unwrap();
        let pairs = [
            (q1.cosine(&p1), 0.8330),
            (q1.cosine(&p2), 0.7776),
            (q2.cosine(&p1), 0.8128),
            (q2.cosine(&p2), 0.7532),
        ];
        for (actual, expected) in pairs {
            assert!((actual - expected).abs() < 0.005, "{actual} vs {expected}");
        }
    }

    #[allow(dead_code)]
    fn unused(_: PathBuf) {}
}
