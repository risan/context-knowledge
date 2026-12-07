use std::collections::HashMap;

use crate::embedding::{Embedder, Embedding};

pub const TEST_HASH_DIMS: usize = 1024;

pub struct TestHash {
    model_id: String,
    concept_of: HashMap<String, String>,
}

impl TestHash {
    pub fn new(concepts: &[Vec<String>]) -> TestHash {
        let mut concept_of = HashMap::new();
        let mut groups = Vec::new();
        for group in concepts {
            let mut words = Vec::new();
            for word in group {
                let word = word.to_lowercase();
                if let Some(first) = group.first() {
                    concept_of.insert(word.clone(), first.to_lowercase());
                }
                words.push(word);
            }
            groups.push(words.join(" "));
        }
        let joined = groups.join("\u{1e}");
        let model_id = format!("test-hash/{:016x}", fnv1a64(&joined));

        TestHash {
            model_id,
            concept_of,
        }
    }
}

impl Embedder for TestHash {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn dims(&self) -> usize {
        TEST_HASH_DIMS
    }

    fn embed(&self, text: &str) -> Option<Embedding> {
        let mut slots = vec![0.0_f32; TEST_HASH_DIMS];
        let mut any = false;
        for word in text.split(|character: char| !character.is_alphanumeric()) {
            if word.is_empty() {
                continue;
            }
            let lower = word.to_lowercase();
            let key = self.concept_of.get(&lower).unwrap_or(&lower);
            let hash = fnv1a64(key);
            let slot = (hash % TEST_HASH_DIMS as u64) as usize;
            if hash >> 63 == 1 {
                slots[slot] -= 1.0;
            } else {
                slots[slot] += 1.0;
            }
            any = true;
        }
        if !any {
            return None;
        }

        Embedding::from_f32(&slots)
    }
}

fn fnv1a64(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }

    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn concepts(groups: &[&[&str]]) -> Vec<Vec<String>> {
        groups
            .iter()
            .map(|group| group.iter().map(|word| word.to_string()).collect())
            .collect()
    }

    #[test]
    fn same_text_same_vector() {
        let embedder = TestHash::new(&[]);

        assert_eq!(
            embedder.embed("deploy Monday"),
            embedder.embed("deploy Monday")
        );
        assert!(embedder.dims() == TEST_HASH_DIMS);
    }

    #[test]
    fn concept_words_share_a_key() {
        let embedder = TestHash::new(&concepts(&[&["ship", "deploy"], &["gadget", "widgets"]]));

        let left = embedder.embed("ship gadget").unwrap();
        let right = embedder.embed("deploy widgets").unwrap();

        assert!(left.cosine(&right) > 0.99);
    }

    #[test]
    fn fixed_unrelated_pair_is_below_the_floor() {
        let embedder = TestHash::new(&[]);

        let left = embedder.embed("alpha beta gamma").unwrap();
        let right = embedder.embed("delta epsilon zeta").unwrap();

        assert!(left.cosine(&right) < 0.10);
    }

    #[test]
    fn model_id_depends_on_concepts() {
        let plain = TestHash::new(&[]);
        let with_concepts = TestHash::new(&concepts(&[&["ship", "deploy"]]));

        assert!(plain.model_id().starts_with("test-hash/"));
        assert_ne!(plain.model_id(), with_concepts.model_id());
    }

    #[test]
    fn words_that_cancel_have_no_embedding() {
        let embedder = TestHash::new(&[]);

        assert!(embedder.embed("").is_none());
        assert!(embedder.embed("!!").is_none());
    }
}
