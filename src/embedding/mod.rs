pub mod index;
pub mod install;
pub mod static_model;
pub mod test_hash;
pub mod wordpiece;

pub use index::VectorIndex;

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
