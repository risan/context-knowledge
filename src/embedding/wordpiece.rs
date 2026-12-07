use std::collections::HashMap;

use unicode_categories::UnicodeCategories;
use unicode_normalization::UnicodeNormalization;

/// The BERT text normalization of the model's `tokenizer.json`: clean text,
/// pad CJK ideographs, strip accents and lowercase.
pub fn normalize(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    for character in text.chars() {
        if character == '\0' || character == '\u{FFFD}' {
            continue;
        }
        if character.is_other() && !matches!(character, '\t' | '\n' | '\r') {
            continue;
        }
        if matches!(character, '\t' | '\n' | '\r') || character.is_whitespace() {
            cleaned.push(' ');
        } else {
            cleaned.push(character);
        }
    }

    let mut padded = String::with_capacity(cleaned.len() + 8);
    for character in cleaned.chars() {
        if is_cjk(character) {
            padded.push(' ');
            padded.push(character);
            padded.push(' ');
        } else {
            padded.push(character);
        }
    }

    let mut lowered = String::with_capacity(padded.len());
    for character in padded.nfd() {
        if character.is_mark_nonspacing() {
            continue;
        }
        // Lowercase per character: `str::to_lowercase` applies the final-sigma
        // rule, which the reference tokenizer does not.
        for lower in character.to_lowercase() {
            lowered.push(lower);
        }
    }

    lowered
}

fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B920..=0x2CEAF
            | 0xF900..=0xFAFF
            | 0x2F800..=0x2FA1F
    )
}

/// Split on whitespace, and isolate every punctuation character as its own word.
pub fn pre_tokenize(normalized: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for character in normalized.chars() {
        if character.is_whitespace() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
        } else if character.is_ascii_punctuation() || character.is_punctuation() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            words.push(character.to_string());
        } else {
            current.push(character);
        }
    }
    if !current.is_empty() {
        words.push(current);
    }

    words
}

#[derive(Debug)]
pub struct WordPiece {
    vocab: HashMap<String, u32>,
    unk_id: u32,
    prefix: String,
    max_chars: usize,
}

impl WordPiece {
    pub fn new(
        vocab: HashMap<String, u32>,
        unk_token: &str,
        prefix: &str,
        max_chars: usize,
    ) -> Result<WordPiece, String> {
        let unk_id = *vocab.get(unk_token).ok_or_else(|| {
            format!("unsupported tokenizer.json: {unk_token} is not in the vocab")
        })?;

        Ok(WordPiece {
            vocab,
            unk_id,
            prefix: prefix.to_string(),
            max_chars,
        })
    }

    pub fn from_tokenizer_json(text: &str, expected_vocab: usize) -> Result<WordPiece, String> {
        let value: serde_json::Value = serde_json::from_str(text)
            .map_err(|error| format!("tokenizer.json is not JSON: {error}"))?;

        check_field(
            &value,
            &["normalizer", "type"],
            "BertNormalizer",
            "normalizer.type",
        )?;
        check_field(
            &value,
            &["normalizer", "clean_text"],
            true,
            "normalizer.clean_text",
        )?;
        check_field(
            &value,
            &["normalizer", "handle_chinese_chars"],
            true,
            "normalizer.handle_chinese_chars",
        )?;
        let strip_accents = value.pointer("/normalizer/strip_accents");
        let strip_accents_ok = matches!(
            strip_accents,
            None | Some(serde_json::Value::Null) | Some(serde_json::Value::Bool(true))
        );
        if !strip_accents_ok {
            return Err(unsupported(
                "normalizer.strip_accents",
                strip_accents,
                "null or true",
            ));
        }
        check_field(
            &value,
            &["normalizer", "lowercase"],
            true,
            "normalizer.lowercase",
        )?;
        check_field(
            &value,
            &["pre_tokenizer", "type"],
            "BertPreTokenizer",
            "pre_tokenizer.type",
        )?;
        check_field(&value, &["model", "type"], "WordPiece", "model.type")?;

        let unk_token = value
            .pointer("/model/unk_token")
            .and_then(|token| token.as_str())
            .ok_or_else(|| "unsupported tokenizer.json: model.unk_token is missing".to_string())?
            .to_string();
        check_field(
            &value,
            &["model", "continuing_subword_prefix"],
            "##",
            "model.continuing_subword_prefix",
        )?;
        let max_chars = value
            .pointer("/model/max_input_chars_per_word")
            .and_then(|chars| chars.as_u64())
            .ok_or_else(|| {
                "unsupported tokenizer.json: model.max_input_chars_per_word is missing".to_string()
            })? as usize;

        let entries = value
            .pointer("/model/vocab")
            .and_then(|vocab| vocab.as_object())
            .ok_or_else(|| "unsupported tokenizer.json: model.vocab is missing".to_string())?;
        if entries.len() != expected_vocab {
            return Err(format!(
                "unsupported tokenizer.json: model.vocab has {} entries, expected {expected_vocab}",
                entries.len()
            ));
        }
        let mut vocab = HashMap::with_capacity(entries.len());
        for (token, id) in entries {
            let id = id.as_u64().ok_or_else(|| {
                format!("unsupported tokenizer.json: the id of {token:?} is not a number")
            })?;
            vocab.insert(token.clone(), id as u32);
        }

        WordPiece::new(vocab, &unk_token, "##", max_chars)
    }

    pub fn ids(&self, text: &str) -> Vec<u32> {
        let normalized = normalize(text);
        let mut ids = Vec::new();
        for word in pre_tokenize(&normalized) {
            self.word_ids(&word, &mut ids);
        }

        ids
    }

    fn word_ids(&self, word: &str, ids: &mut Vec<u32>) {
        let characters: Vec<char> = word.chars().collect();
        if characters.len() > self.max_chars {
            ids.push(self.unk_id);
            return;
        }

        let mut start = 0;
        while start < characters.len() {
            let mut end = characters.len();
            let mut found = None;
            while start < end {
                let piece: String = characters[start..end].iter().collect();
                let key = if start == 0 {
                    piece
                } else {
                    format!("{}{}", self.prefix, piece)
                };
                if let Some(id) = self.vocab.get(&key) {
                    found = Some((*id, end));
                    break;
                }
                end -= 1;
            }

            match found {
                Some((id, end)) => {
                    ids.push(id);
                    start = end;
                }
                None => {
                    ids.push(self.unk_id);
                    return;
                }
            }
        }
    }
}

fn check_field(
    value: &serde_json::Value,
    path: &[&str],
    expected: impl Into<serde_json::Value>,
    name: &str,
) -> Result<(), String> {
    let expected = expected.into();
    let mut current = value;
    for key in path {
        match current.get(*key) {
            Some(next) => current = next,
            None => return Err(unsupported(name, None, &format!("{expected}"))),
        }
    }
    if *current != expected {
        return Err(unsupported(name, Some(current), &format!("{expected}")));
    }

    Ok(())
}

fn unsupported(name: &str, actual: Option<&serde_json::Value>, expected: &str) -> String {
    let actual = match actual {
        Some(value) => value.to_string(),
        None => "missing".to_string(),
    };

    format!("unsupported tokenizer.json: {name} is {actual}, expected {expected}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokenizer(json: &str) -> Result<WordPiece, String> {
        WordPiece::from_tokenizer_json(json, 5)
    }

    fn valid_json() -> String {
        serde_json::json!({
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
                "vocab": {"[UNK]": 0, "un": 1, "##aff": 2, "##able": 3, "aff": 4}
            }
        })
        .to_string()
    }

    #[test]
    fn normalizes_like_bert() {
        assert_eq!(normalize("a\u{7}b\u{200b}c"), "abc");
        assert_eq!(normalize("a\tb\nc\u{A0}d"), "a b c d");
        assert_eq!(normalize("東京"), " 東  京 ");
        for text in ["café", "CAFÉ"] {
            assert_eq!(normalize(text), "cafe", "{text:?}");
        }
        assert_eq!(normalize("e\u{301}"), "e");
        assert_eq!(normalize("İ"), "i");
        assert_eq!(normalize("ΟΔΟΣ"), "οδοσ");
    }

    #[test]
    fn isolates_punctuation() {
        let words = |text: &str| pre_tokenize(&normalize(text));

        assert_eq!(
            words("ck_test-v2.0!"),
            vec!["ck", "_", "test", "-", "v2", ".", "0", "!"]
        );
        assert_eq!(words("stop—now…"), vec!["stop", "—", "now", "…"]);
        assert_eq!(words("$+"), vec!["$", "+"]);
    }

    #[test]
    fn greedy_longest_match() {
        let tokenizer = tokenizer(&valid_json()).unwrap();
        let ids = tokenizer.ids("unaffable");

        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn unmatchable_word_is_one_unk() {
        let tokenizer = tokenizer(&valid_json()).unwrap();

        assert_eq!(tokenizer.ids("zzz"), vec![0]);
    }

    #[test]
    fn word_over_max_chars_is_unk() {
        let tokenizer = tokenizer(&valid_json()).unwrap();
        let word = "a".repeat(101);

        assert_eq!(tokenizer.ids(&word), vec![0]);
    }

    #[test]
    fn word_of_max_chars_is_split() {
        let json = serde_json::json!({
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
                "vocab": {"[UNK]": 0, "a": 1, "##a": 2}
            }
        })
        .to_string();
        let tokenizer = WordPiece::from_tokenizer_json(&json, 3).unwrap();
        let word = "a".repeat(100);
        let ids = tokenizer.ids(&word);

        assert_eq!(ids.len(), 100);
        assert_eq!(ids[0], 1);
        assert!(ids[1..].iter().all(|id| *id == 2));
    }

    #[test]
    fn blank_text_has_no_ids() {
        let tokenizer = tokenizer(&valid_json()).unwrap();

        assert!(tokenizer.ids("").is_empty());
        assert!(tokenizer.ids("   ").is_empty());
    }

    #[test]
    fn rejects_unsupported_tokenizer_json() {
        let valid = valid_json();

        let without_model = valid.replace("\"type\":\"WordPiece\",", "");
        assert!(
            tokenizer(&without_model)
                .unwrap_err()
                .contains("model.type")
        );

        let lowercase_off = valid.replace("\"lowercase\":true", "\"lowercase\":false");
        assert!(
            tokenizer(&lowercase_off)
                .unwrap_err()
                .contains("normalizer.lowercase")
        );

        let wrong_prefix = valid.replace(
            "\"continuing_subword_prefix\":\"##\"",
            "\"continuing_subword_prefix\":\"@@\"",
        );
        assert!(
            tokenizer(&wrong_prefix)
                .unwrap_err()
                .contains("continuing_subword_prefix")
        );

        let unknown_unk = valid.replace("\"unk_token\":\"[UNK]\"", "\"unk_token\":\"[MISS]\"");
        assert!(tokenizer(&unknown_unk).unwrap_err().contains("[MISS]"));

        let wrong_size = WordPiece::from_tokenizer_json(&valid, 99).unwrap_err();
        assert!(wrong_size.contains("expected 99"), "{wrong_size}");

        let not_json = WordPiece::from_tokenizer_json("{", 5).unwrap_err();
        assert!(not_json.contains("not JSON"), "{not_json}");
    }

    #[test]
    #[ignore = "needs CK_TEST_MODEL_DIR with the real tokenizer.json"]
    fn matches_reference_ids_on_the_real_vocab() {
        let Ok(dir) = std::env::var("CK_TEST_MODEL_DIR") else {
            println!("CK_TEST_MODEL_DIR is not set; skipping the reference tokenizer test");
            return;
        };
        let text = std::fs::read_to_string(std::path::Path::new(&dir).join("tokenizer.json"))
            .expect("CK_TEST_MODEL_DIR/tokenizer.json");
        let tokenizer = WordPiece::from_tokenizer_json(&text, 105_879).expect("real vocab");

        let golden: Vec<(String, Vec<u32>)> = vec![
            (
                "Widgets deploys run on Mondays, not Fridays.".to_string(),
                vec![
                    19078, 27690, 10870, 10102, 86115, 10107, 12793, 10125, 39618, 10107, 117,
                    10497, 30318, 10107, 119,
                ],
            ),
            (
                "Server staging dimatikan setiap akhir pekan".to_string(),
                vec![19362, 15173, 14094, 26248, 92932, 22334, 25489, 70504],
            ),
            (
                "café déjà-vu naïve 東京 ck_test-v2.0!".to_string(),
                vec![
                    18427, 17644, 118, 12310, 43786, 10598, 4501, 1755, 81895, 142, 14084, 118,
                    71788, 119, 121, 106,
                ],
            ),
            (
                "¿Con qué frecuencia se hacen las copias de seguridad?".to_string(),
                vec![
                    200, 10173, 10126, 40234, 10128, 47137, 10265, 36659, 10102, 31105, 136,
                ],
            ),
            (
                "Wie lange bleiben Nachrichten im Kafka-Thema?".to_string(),
                vec![11005, 13405, 51391, 60583, 10205, 65650, 118, 25279, 136],
            ),
            (
                "orders-ro.internal port 7878 \t\n tabs".to_string(),
                vec![
                    25401, 118, 17675, 119, 24408, 12730, 49959, 11544, 56107, 10107,
                ],
            ),
            ("x".repeat(101), vec![100]),
            (
                "Привет мир, 日本語のテキスト".to_string(),
                vec![
                    10842, 42573, 22740, 117, 4316, 4465, 7852, 1537, 43323, 26468, 20894,
                ],
            ),
            (
                "emoji 🚀 and control\u{7}char".to_string(),
                vec![10252, 29654, 100, 10110, 12212, 44342],
            ),
            ("İstanbul ǅ ß ﬁ".to_string(), vec![15814, 100, 202, 100]),
            (
                "ΟΔΥΣΣΕΥΣ ΣΟΦΟΣ".to_string(),
                vec![
                    295, 52620, 12036, 62591, 13975, 12036, 62591, 299, 13367, 40445, 62591,
                ],
            ),
            ("été CAFÉ".to_string(), vec![10951, 18427]),
            ("y".repeat(100), {
                let mut ids = vec![167];
                ids.extend(std::iter::repeat_n(32919, 49));
                ids.push(10158);
                ids
            }),
            (
                "don't stop—now…".to_string(),
                vec![11530, 112, 162, 16292, 100, 11628, 100],
            ),
            ("ﾃｽﾄ ＡＢＣ".to_string(), vec![100, 10057, 105835, 105836]),
            (
                "مرحبا بالعالم".to_string(),
                vec![476, 46624, 29628, 11045, 10975, 38657, 22757],
            ),
            (
                "สวัสดีครับ".to_string(),
                vec![1041, 97001, 97002, 96990, 96987, 96999, 96994],
            ),
            ("\u{200B}zero width".to_string(), vec![17209, 58918]),
        ];

        for (text, expected) in golden {
            assert_eq!(tokenizer.ids(&text), expected, "{text:?}");
        }
        assert!(tokenizer.ids("").is_empty());
        assert!(tokenizer.ids("   ").is_empty());
    }
}
