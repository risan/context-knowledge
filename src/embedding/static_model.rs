use crate::embedding::wordpiece::WordPiece;
use crate::embedding::{Embedder, Embedding};

pub struct StaticSpec {
    pub name: &'static str,
    pub revision: &'static str,
    pub rows: usize,
    pub full_dims: usize,
    pub dims: usize,
}

pub const STATIC_MULTILINGUAL: StaticSpec = StaticSpec {
    name: "static-similarity-mrl-multilingual-v1",
    revision: "b68f4122911bcffcd6e1f695f2d99cd6788972d8",
    rows: 105_879,
    full_dims: 1024,
    dims: 512,
};

const MAX_HEADER: u64 = 1024 * 1024;

#[derive(Debug)]
pub struct StaticModel {
    model_id: String,
    tokenizer: WordPiece,
    dims: usize,
    row_scales: Vec<f32>,
    rows: Vec<i8>,
}

impl StaticModel {
    pub fn load(dir: &std::path::Path, spec: &StaticSpec) -> Result<StaticModel, String> {
        let tokenizer_path = dir.join("tokenizer.json");
        let tokenizer_text = std::fs::read_to_string(&tokenizer_path)
            .map_err(|error| format!("cannot read {}: {error}", tokenizer_path.display()))?;
        let tokenizer = WordPiece::from_tokenizer_json(&tokenizer_text, spec.rows)?;

        let weights_path = dir.join("model.safetensors");
        let (row_scales, rows) = read_rows(&weights_path, spec)?;
        let model_id = format!(
            "{}@{}/{}",
            spec.name,
            &spec.revision[..7.min(spec.revision.len())],
            spec.dims
        );

        Ok(StaticModel {
            model_id,
            tokenizer,
            dims: spec.dims,
            row_scales,
            rows,
        })
    }
}

impl Embedder for StaticModel {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn dims(&self) -> usize {
        self.dims
    }

    fn embed(&self, text: &str) -> Option<Embedding> {
        let ids = self.tokenizer.ids(text);
        if ids.is_empty() {
            return None;
        }
        let mut sum = vec![0.0_f32; self.dims];
        for id in &ids {
            let id = *id as usize;
            if id >= self.row_scales.len() {
                continue;
            }
            let scale = self.row_scales[id];
            let start = id * self.dims;
            for (dim, value) in sum.iter_mut().enumerate() {
                *value += f32::from(self.rows[start + dim]) * scale;
            }
        }
        let count = ids.len() as f32;
        for value in &mut sum {
            *value /= count;
        }

        Embedding::from_f32(&sum)
    }
}

fn read_rows(path: &std::path::Path, spec: &StaticSpec) -> Result<(Vec<f32>, Vec<i8>), String> {
    let file = std::fs::File::open(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let length = file
        .metadata()
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?
        .len();
    let mut reader = std::io::BufReader::with_capacity(1024 * 1024, file);

    let header_length = read_u64(&mut reader, path)?;
    if header_length > MAX_HEADER {
        return Err(header_error(path, "the header length is over 1 MiB"));
    }
    let mut header_bytes = vec![0_u8; header_length as usize];
    read_exact(&mut reader, &mut header_bytes, path)?;
    let header: serde_json::Value = serde_json::from_slice(&header_bytes)
        .map_err(|error| header_error(path, &format!("the header is not JSON: {error}")))?;

    let Some(object) = header.as_object() else {
        return Err(header_error(path, "the header is not a JSON object"));
    };
    let tensors: Vec<(&String, &serde_json::Value)> = object
        .iter()
        .filter(|(name, _)| name.as_str() != "__metadata__")
        .collect();
    if tensors.len() != 1 {
        return Err(header_error(
            path,
            &format!("it holds {} tensors, expected one", tensors.len()),
        ));
    }
    let (name, tensor) = tensors[0];
    if name != "embedding.weight" {
        return Err(header_error(
            path,
            &format!("the tensor is {name:?}, expected \"embedding.weight\""),
        ));
    }
    if tensor.get("dtype").and_then(|value| value.as_str()) != Some("F32") {
        return Err(header_error(path, "dtype is not F32"));
    }
    let shape_ok = tensor
        .get("shape")
        .and_then(|value| value.as_array())
        .is_some_and(|shape| {
            shape.len() == 2
                && shape[0].as_u64() == Some(spec.rows as u64)
                && shape[1].as_u64() == Some(spec.full_dims as u64)
        });
    if !shape_ok {
        return Err(header_error(
            path,
            &format!("shape is not [{}, {}]", spec.rows, spec.full_dims),
        ));
    }
    let data_length = (spec.rows * spec.full_dims * 4) as u64;
    let offsets_ok = tensor
        .get("data_offsets")
        .and_then(|value| value.as_array())
        .is_some_and(|offsets| {
            offsets.len() == 2
                && offsets[0].as_u64() == Some(0)
                && offsets[1].as_u64() == Some(data_length)
        });
    if !offsets_ok {
        return Err(header_error(
            path,
            &format!("data_offsets is not [0, {data_length}]"),
        ));
    }
    let expected = 8 + header_length + data_length;
    if length != expected {
        return Err(header_error(
            path,
            &format!("the file is {length} bytes, expected {expected}"),
        ));
    }

    let mut row_scales = Vec::with_capacity(spec.rows);
    let mut rows = Vec::with_capacity(spec.rows * spec.dims);
    let mut buffer = vec![0_u8; spec.full_dims * 4];
    for _ in 0..spec.rows {
        read_exact(&mut reader, &mut buffer, path)?;
        let values: Vec<f32> = buffer
            .as_chunks::<4>()
            .0
            .iter()
            .take(spec.dims)
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect();
        let largest = values
            .iter()
            .fold(0.0_f32, |largest, value| largest.max(value.abs()));
        if largest == 0.0 {
            row_scales.push(0.0);
            rows.extend(std::iter::repeat_n(0_i8, spec.dims));
            continue;
        }
        let scale = largest / 127.0;
        row_scales.push(scale);
        rows.extend(
            values
                .iter()
                .map(|value| (value / scale).round().clamp(-127.0, 127.0) as i8),
        );
    }

    Ok((row_scales, rows))
}

fn read_u64(reader: &mut impl std::io::Read, path: &std::path::Path) -> Result<u64, String> {
    let mut bytes = [0_u8; 8];
    read_exact(reader, &mut bytes, path)?;

    Ok(u64::from_le_bytes(bytes))
}

fn read_exact(
    reader: &mut impl std::io::Read,
    buffer: &mut [u8],
    path: &std::path::Path,
) -> Result<(), String> {
    reader
        .read_exact(buffer)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))
}

fn header_error(path: &std::path::Path, what: &str) -> String {
    format!("{}: unexpected safetensors header: {what}", path.display())
}

#[cfg(test)]
pub(crate) fn write_tiny_model(
    dir: &std::path::Path,
    words: &[&str],
    rows: &[[f32; 8]],
) -> StaticSpec {
    let mut vocab = serde_json::Map::new();
    vocab.insert("[UNK]".to_string(), serde_json::json!(0));
    for (index, word) in words.iter().enumerate() {
        vocab.insert(word.to_string(), serde_json::json!(index + 1));
    }
    let tokenizer = serde_json::json!({
        "normalizer": {
            "type": "BertNormalizer",
            "clean_text": true,
            "handle_chinese_chars": true,
            "strip_accents": null,
            "lowercase": true
        },
        "pre_tokenizer": {"type": "BertPreTokenizer"},
        "model": {
            "type": "WordPiece",
            "unk_token": "[UNK]",
            "continuing_subword_prefix": "##",
            "max_input_chars_per_word": 100,
            "vocab": vocab
        }
    });
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("tokenizer.json"), tokenizer.to_string()).unwrap();

    let data_length = rows.len() * 8 * 4;
    let header = serde_json::json!({
        "embedding.weight": {
            "dtype": "F32",
            "shape": [rows.len(), 8],
            "data_offsets": [0, data_length]
        }
    })
    .to_string();
    let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
    bytes.extend(header.as_bytes());
    for row in rows {
        for value in row {
            bytes.extend(value.to_le_bytes());
        }
    }
    std::fs::write(dir.join("model.safetensors"), bytes).unwrap();

    StaticSpec {
        name: "tiny",
        revision: "1234567890",
        rows: rows.len(),
        full_dims: 8,
        dims: 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> (tempfile::TempDir, StaticModel) {
        let temp = tempfile::tempdir().unwrap();
        let spec = write_tiny_model(
            temp.path(),
            &["alpha", "beta"],
            &[
                [1.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0],
                [0.9, 1.0, 0.0, 0.0, 5.0, 5.0, 5.0, 5.0],
                [0.0, 0.0, 1.0, 1.0, 9.0, 9.0, 9.0, 9.0],
            ],
        );
        let model = StaticModel::load(temp.path(), &spec).unwrap();

        (temp, model)
    }

    #[test]
    fn embeds_the_mean_of_truncated_rows() {
        let (_temp, model) = model();
        let embedding = model.embed("alpha beta").unwrap();

        let expected = Embedding::from_f32(&[0.45, 0.5, 0.5, 0.5]).unwrap();

        assert!(embedding.cosine(&expected) > 0.99);
        assert_eq!(embedding.values.len(), 4);
    }

    #[test]
    fn unknown_words_use_the_unk_row() {
        let (_temp, model) = model();

        let unknown = model.embed("quasar").unwrap();
        let unk_only = model.embed("[UNK]").unwrap();

        assert_eq!(unknown, unk_only);
    }

    #[test]
    fn text_without_tokens_has_no_embedding() {
        let (_temp, model) = model();

        assert!(model.embed("").is_none());
        assert!(model.embed("   ").is_none());
    }

    #[test]
    fn rejects_bad_files() {
        let temp = tempfile::tempdir().unwrap();
        let spec = write_tiny_model(temp.path(), &["alpha"], &[[0.0; 8], [1.0; 8]]);
        let weights = temp.path().join("model.safetensors");
        let bytes = std::fs::read(&weights).unwrap();

        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("dtype", replace_header(&bytes, "F32", "F16")),
            ("shape", replace_header(&bytes, "[2,8]", "[3,8]")),
            ("offsets", replace_header(&bytes, "[0,64]", "[0,60]")),
            ("expected", bytes[..bytes.len() - 1].to_vec()),
            ("header length", {
                let mut over = 2_000_000_u64.to_le_bytes().to_vec();
                over.extend([b'{'; 16]);
                over
            }),
            ("expected one", {
                let header = serde_json::json!({
                    "embedding.weight": {"dtype": "F32", "shape": [2, 8], "data_offsets": [0, 64]},
                    "other": {"dtype": "F32", "shape": [2, 8], "data_offsets": [0, 64]}
                })
                .to_string();
                let mut over = (header.len() as u64).to_le_bytes().to_vec();
                over.extend(header.as_bytes());
                over.extend(std::iter::repeat_n(0_u8, 64));
                over
            }),
        ];
        for (expected, content) in cases {
            std::fs::write(&weights, content).unwrap();
            let error = StaticModel::load(temp.path(), &spec).unwrap_err();

            assert!(error.contains(expected), "{expected}: {error}");
        }

        std::fs::write(&weights, &bytes).unwrap();
        std::fs::write(temp.path().join("tokenizer.json"), "{\"normalizer\": {}}").unwrap();
        let error = StaticModel::load(temp.path(), &spec).unwrap_err();
        assert!(error.contains("unsupported tokenizer.json"), "{error}");
    }

    fn replace_header(bytes: &[u8], from: &str, to: &str) -> Vec<u8> {
        let header_length = u64::from_le_bytes(bytes[..8].try_into().unwrap()) as usize;
        let header = std::str::from_utf8(&bytes[8..8 + header_length])
            .unwrap()
            .replace(from, to);
        let mut replaced = (header.len() as u64).to_le_bytes().to_vec();
        replaced.extend(header.as_bytes());
        replaced.extend(&bytes[8 + header_length..]);

        replaced
    }

    #[test]
    fn model_id_names_model_revision_and_dims() {
        let (_temp, model) = model();

        assert_eq!(model.model_id(), "tiny@1234567/4");
    }
}
