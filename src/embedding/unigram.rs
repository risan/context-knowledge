use std::collections::HashMap;

use serde::Deserialize;
use serde::de::{Deserializer, SeqAccess, Visitor};
use unicode_segmentation::UnicodeSegmentation;

const UNK_PENALTY: f64 = 10.0;
const METASPACE: char = '\u{2581}';

#[derive(Debug)]
pub struct Unigram {
    ids: HashMap<Box<str>, u32>,
    scores: Vec<f64>,
    max_piece_bytes: usize,
    unk_id: u32,
    unk_score: f64,
    charsmap: Charsmap,
    specials: Vec<(String, u32)>,
    bos_id: u32,
    eos_id: u32,
}

#[derive(Deserialize)]
struct TokenizerFile {
    added_tokens: Vec<AddedToken>,
    normalizer: serde_json::Value,
    pre_tokenizer: serde_json::Value,
    #[allow(dead_code)]
    post_processor: serde_json::Value,
    model: ModelFile,
}

#[derive(Deserialize)]
struct AddedToken {
    id: u32,
    content: String,
    special: bool,
    normalized: bool,
    #[serde(default)]
    lstrip: bool,
    #[serde(default)]
    rstrip: bool,
    #[serde(default)]
    single_word: bool,
}

#[derive(Deserialize)]
struct ModelFile {
    #[serde(rename = "type")]
    kind: String,
    unk_id: Option<u32>,
    #[serde(default)]
    byte_fallback: bool,
    vocab: Vocab,
}

struct Vocab {
    text: String,
    ends: Vec<u32>,
    scores: Vec<f64>,
}

impl<'de> Deserialize<'de> for Vocab {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Vocab, D::Error> {
        struct VocabVisitor;

        impl<'de> Visitor<'de> for VocabVisitor {
            type Value = Vocab;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a list of [piece, score] pairs")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vocab, A::Error> {
                let mut vocab = Vocab {
                    text: String::new(),
                    ends: Vec::new(),
                    scores: Vec::new(),
                };
                while let Some((piece, score)) =
                    seq.next_element::<(std::borrow::Cow<'de, str>, f64)>()?
                {
                    vocab.text.push_str(&piece);
                    vocab.ends.push(vocab.text.len() as u32);
                    vocab.scores.push(score);
                }

                Ok(vocab)
            }
        }

        deserializer.deserialize_seq(VocabVisitor)
    }
}

impl Unigram {
    pub fn from_tokenizer_json(text: &str, expected_vocab: usize) -> Result<Unigram, String> {
        let file: TokenizerFile = serde_json::from_str(text)
            .map_err(|error| format!("tokenizer.json is not JSON: {error}"))?;
        if file.model.kind != "Unigram" {
            return Err(unsupported(
                "model.type",
                &serde_json::Value::String(file.model.kind),
                "Unigram",
            ));
        }
        if file.model.byte_fallback {
            return Err(unsupported(
                "model.byte_fallback",
                &serde_json::Value::Bool(true),
                "false or absent",
            ));
        }
        let unk_id = file
            .model
            .unk_id
            .ok_or_else(|| "unsupported tokenizer.json: model.unk_id is missing".to_string())?;
        let charsmap = parse_normalizer(&file.normalizer)?;
        check_pre_tokenizer(&file.pre_tokenizer)?;

        let vocab = file.model.vocab;
        if vocab.ends.len() != expected_vocab {
            return Err(format!(
                "unsupported tokenizer.json: model.vocab has {} entries, expected {expected_vocab}",
                vocab.ends.len()
            ));
        }
        let mut ids = HashMap::with_capacity(vocab.ends.len());
        let mut start = 0_usize;
        let mut max_piece_bytes = 0;
        let mut min_score = f64::INFINITY;
        for (id, end) in vocab.ends.iter().enumerate() {
            let end = *end as usize;
            let piece = &vocab.text[start..end];
            ids.insert(Box::from(piece), id as u32);
            max_piece_bytes = max_piece_bytes.max(piece.len());
            min_score = min_score.min(vocab.scores[id]);
            start = end;
        }
        let mut specials = Vec::new();
        for token in &file.added_tokens {
            if !token.special
                || token.normalized
                || token.lstrip
                || token.rstrip
                || token.single_word
            {
                return Err(unsupported(
                    "added_tokens",
                    &serde_json::Value::String(token.content.clone()),
                    "special, normalized=false, no lstrip/rstrip/single_word",
                ));
            }
            specials.push((token.content.clone(), token.id));
        }
        specials.sort_by_key(|special| std::cmp::Reverse(special.0.len()));
        let bos_id = *ids
            .get("<s>")
            .ok_or_else(|| "unsupported tokenizer.json: <s> is not in the vocab".to_string())?;
        let eos_id = *ids
            .get("</s>")
            .ok_or_else(|| "unsupported tokenizer.json: </s> is not in the vocab".to_string())?;

        Ok(Unigram {
            ids,
            scores: vocab.scores,
            max_piece_bytes,
            unk_id,
            unk_score: min_score - UNK_PENALTY,
            charsmap,
            specials,
            bos_id,
            eos_id,
        })
    }

    /// `<s>` + the first `max_tokens - 2` tokens + `</s>`.
    pub fn encode(&self, text: &str, max_tokens: usize) -> Vec<u32> {
        let mut tokens = Vec::new();
        let mut segment_start = 0;
        let mut position = 0;
        while position < text.len() {
            let rest = &text[position..];
            let special = self
                .specials
                .iter()
                .find(|(content, _)| rest.starts_with(content.as_str()));
            match special {
                Some((content, id)) => {
                    self.encode_segment(&text[segment_start..position], &mut tokens);
                    tokens.push(*id);
                    position += content.len();
                    segment_start = position;
                }
                None => {
                    position += rest.chars().next().map(char::len_utf8).unwrap_or(1);
                }
            }
        }
        self.encode_segment(&text[segment_start..], &mut tokens);
        tokens.truncate(max_tokens.saturating_sub(2));
        let mut ids = Vec::with_capacity(tokens.len() + 2);
        ids.push(self.bos_id);
        ids.extend(tokens);
        ids.push(self.eos_id);

        ids
    }

    fn encode_segment(&self, segment: &str, tokens: &mut Vec<u32>) {
        if segment.is_empty() {
            return;
        }
        let normalized = collapse_spaces(&self.charsmap.normalize(segment));
        if normalized.is_empty() {
            return;
        }
        let mut metaspaced: String = normalized
            .chars()
            .map(|character| {
                if character == ' ' {
                    METASPACE
                } else {
                    character
                }
            })
            .collect();
        if !metaspaced.starts_with(METASPACE) {
            metaspaced.insert(0, METASPACE);
        }
        let mut word_start = 0;
        for (index, character) in metaspaced.char_indices() {
            if character == METASPACE && index > word_start {
                self.viterbi(&metaspaced[word_start..index], tokens);
                word_start = index;
            }
        }
        if word_start < metaspaced.len() {
            self.viterbi(&metaspaced[word_start..], tokens);
        }
    }

    fn viterbi(&self, word: &str, tokens: &mut Vec<u32>) {
        #[derive(Clone)]
        struct Node {
            score: f64,
            start: Option<usize>,
            id: u32,
        }
        let size = word.len();
        let mut best = vec![
            Node {
                score: 0.0,
                start: None,
                id: 0,
            };
            size + 1
        ];
        let mut start = 0;
        while start < size {
            let base = best[start].score;
            let first_len = word[start..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(1);
            let mut has_single = false;
            let mut end = start;
            for character in word[start..].chars() {
                end += character.len_utf8();
                if end - start > self.max_piece_bytes {
                    break;
                }
                if let Some(id) = self.ids.get(&word[start..end]) {
                    let candidate = base + self.scores[*id as usize];
                    let node = &mut best[end];
                    // A later path must be strictly better; ties keep the first.
                    if node.start.is_none() || candidate > node.score {
                        *node = Node {
                            score: candidate,
                            start: Some(start),
                            id: *id,
                        };
                    }
                    if end - start == first_len {
                        has_single = true;
                    }
                }
            }
            if !has_single {
                let candidate = base + self.unk_score;
                let node = &mut best[start + first_len];
                if node.start.is_none() || candidate > node.score {
                    *node = Node {
                        score: candidate,
                        start: Some(start),
                        id: self.unk_id,
                    };
                }
            }
            start += first_len;
        }

        let mut pieces: Vec<(usize, usize, u32)> = Vec::new();
        let mut end = size;
        while end > 0 {
            let node = &best[end];
            let node_start = node.start.expect("every char end has a path");
            pieces.push((node_start, end, node.id));
            end = node_start;
        }
        pieces.reverse();
        // Consecutive unknown pieces are fused into one token, as `fuse_unk` does.
        let mut index = 0;
        while index < pieces.len() {
            let (piece_start, mut piece_end, id) = pieces[index];
            if id == self.unk_id {
                while index + 1 < pieces.len() && pieces[index + 1].2 == self.unk_id {
                    index += 1;
                    piece_end = pieces[index].1;
                }
                let fused = &word[piece_start..piece_end];
                tokens.push(self.ids.get(fused).copied().unwrap_or(self.unk_id));
            } else {
                tokens.push(id);
            }
            index += 1;
        }
    }
}

fn unsupported(field: &str, value: &serde_json::Value, expected: &str) -> String {
    format!("unsupported tokenizer.json: {field} is {value}, expected {expected}")
}

fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous_space = false;
    for character in text.chars() {
        if character == ' ' && previous_space {
            continue;
        }
        previous_space = character == ' ';
        out.push(character);
    }

    out
}

fn parse_normalizer(normalizer: &serde_json::Value) -> Result<Charsmap, String> {
    if normalizer["type"] != "Sequence" {
        return Err(unsupported(
            "normalizer.type",
            &normalizer["type"],
            "Sequence",
        ));
    }
    let steps = normalizer["normalizers"].as_array().ok_or_else(|| {
        "unsupported tokenizer.json: normalizer.normalizers is missing".to_string()
    })?;
    if steps.len() != 2 {
        return Err(unsupported(
            "normalizer.normalizers",
            &serde_json::Value::from(steps.len()),
            "Precompiled and Replace",
        ));
    }
    if steps[0]["type"] != "Precompiled" {
        return Err(unsupported(
            "normalizer.normalizers[0].type",
            &steps[0]["type"],
            "Precompiled",
        ));
    }
    if steps[1]["type"] != "Replace" {
        return Err(unsupported(
            "normalizer.normalizers[1].type",
            &steps[1]["type"],
            "Replace",
        ));
    }
    if steps[1]["pattern"]["Regex"] != " {2,}" || steps[1]["content"] != " " {
        return Err(unsupported(
            "normalizer.normalizers[1]",
            &steps[1],
            "Replace(\" {2,}\", \" \")",
        ));
    }
    let encoded = steps[0]["precompiled_charsmap"]
        .as_str()
        .ok_or_else(|| "unsupported tokenizer.json: precompiled_charsmap is missing".to_string())?;
    let bytes = base64_decode(encoded).ok_or_else(|| {
        "unsupported tokenizer.json: precompiled_charsmap is not valid base64".to_string()
    })?;

    Charsmap::parse(&bytes)
}

fn check_pre_tokenizer(pre_tokenizer: &serde_json::Value) -> Result<(), String> {
    if pre_tokenizer["type"] != "Metaspace" {
        return Err(unsupported(
            "pre_tokenizer.type",
            &pre_tokenizer["type"],
            "Metaspace",
        ));
    }
    if pre_tokenizer["replacement"] != "\u{2581}" {
        return Err(unsupported(
            "pre_tokenizer.replacement",
            &pre_tokenizer["replacement"],
            "\"\u{2581}\"",
        ));
    }
    let always =
        pre_tokenizer["add_prefix_space"] == true || pre_tokenizer["prepend_scheme"] == "always";
    let split = pre_tokenizer.get("split").is_none() || pre_tokenizer["split"] == true;
    if !always || !split {
        return Err(unsupported(
            "pre_tokenizer",
            pre_tokenizer,
            "add_prefix_space true (or prepend_scheme always) and split true",
        ));
    }

    Ok(())
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0_u32;
    let mut bits = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }

    Some(out)
}

/// SentencePiece's `precompiled_charsmap`: a Darts double-array trie over UTF-8 bytes whose
/// values are offsets into a block of NUL-terminated replacement strings.
#[derive(Debug)]
struct Charsmap {
    units: Vec<u32>,
    replacements: String,
}

impl Charsmap {
    fn parse(bytes: &[u8]) -> Result<Charsmap, String> {
        let size = u32::from_le_bytes(
            bytes
                .get(..4)
                .ok_or_else(|| {
                    "unsupported tokenizer.json: precompiled_charsmap is truncated".to_string()
                })?
                .try_into()
                .unwrap(),
        ) as usize;
        let trie = bytes.get(4..4 + size).ok_or_else(|| {
            "unsupported tokenizer.json: precompiled_charsmap is truncated".to_string()
        })?;
        let units = trie
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| u32::from_le_bytes(*chunk))
            .collect();
        let replacements = String::from_utf8(bytes[4 + size..].to_vec()).map_err(|_| {
            "unsupported tokenizer.json: precompiled_charsmap replacements are not UTF-8"
                .to_string()
        })?;

        Ok(Charsmap {
            units,
            replacements,
        })
    }

    /// The replacement of the shortest prefix of `chunk` in the trie, as `spm_precompiled`
    /// `transform` does (it never checks that the prefix covers the whole chunk).
    fn transform(&self, chunk: &str) -> Option<&str> {
        let mut node = 0_usize;
        let mut unit = *self.units.first()? as usize;
        node ^= offset(unit);
        for byte in chunk.bytes() {
            if byte == 0 {
                return None;
            }
            node ^= byte as usize;
            unit = *self.units.get(node)? as usize;
            if unit & ((1 << 31) | 0xFF) != byte as usize {
                return None;
            }
            node ^= offset(unit);
            if (unit >> 8) & 1 == 1 {
                let value = (*self.units.get(node)? as usize) & ((1 << 31) - 1);
                let rest = self.replacements.get(value..)?;
                let end = rest.find('\0').unwrap_or(rest.len());

                return Some(&rest[..end]);
            }
        }

        None
    }

    fn normalize(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for grapheme in text.graphemes(true) {
            if grapheme.len() < 6
                && let Some(replacement) = self.transform(grapheme)
            {
                out.push_str(replacement);
                continue;
            }
            for (index, character) in grapheme.char_indices() {
                match self.transform(&grapheme[index..index + character.len_utf8()]) {
                    Some(replacement) => out.push_str(replacement),
                    None => out.push(character),
                }
            }
        }

        out
    }
}

fn offset(unit: usize) -> usize {
    (unit >> 10) << ((unit & (1 << 9)) >> 6)
}

#[cfg(test)]
pub(crate) fn tiny_tokenizer_json(pieces: &[(&str, f64)], charsmap: &[(&str, &str)]) -> String {
    let map = tiny_charsmap(charsmap);
    // `Charsmap::parse` reads a 4-byte little-endian trie size.
    let trie_size = u32::try_from(map.units.len() * 4).expect("a tiny trie fits in u32");
    let mut bytes = trie_size.to_le_bytes().to_vec();
    for unit in &map.units {
        bytes.extend(unit.to_le_bytes());
    }
    bytes.extend(map.replacements.as_bytes());
    let encoded = base64_encode(&bytes);
    let mask_id = pieces.len() as u32 + 4;
    let mut vocab = vec![
        serde_json::json!(["<s>", 0.0]),
        serde_json::json!(["<pad>", 0.0]),
        serde_json::json!(["</s>", 0.0]),
        serde_json::json!(["<unk>", 0.0]),
    ];
    for (piece, score) in pieces {
        vocab.push(serde_json::json!([piece, score]));
    }
    vocab.push(serde_json::json!(["<mask>", 0.0]));
    serde_json::json!({
        "added_tokens": [
            {"id": 0, "content": "<s>", "special": true, "normalized": false, "lstrip": false, "rstrip": false, "single_word": false},
            {"id": 1, "content": "<pad>", "special": true, "normalized": false, "lstrip": false, "rstrip": false, "single_word": false},
            {"id": 2, "content": "</s>", "special": true, "normalized": false, "lstrip": false, "rstrip": false, "single_word": false},
            {"id": 3, "content": "<unk>", "special": true, "normalized": false, "lstrip": false, "rstrip": false, "single_word": false},
            {"id": mask_id, "content": "<mask>", "special": true, "normalized": false, "lstrip": false, "rstrip": false, "single_word": false}
        ],
        "normalizer": {
            "type": "Sequence",
            "normalizers": [
                {"type": "Precompiled", "precompiled_charsmap": encoded},
                {"type": "Replace", "pattern": {"Regex": " {2,}"}, "content": " "}
            ]
        },
        "pre_tokenizer": {"type": "Metaspace", "replacement": "\u{2581}", "add_prefix_space": true},
        "post_processor": {"type": "TemplateProcessing"},
        "model": {"type": "Unigram", "unk_id": 3, "byte_fallback": false, "vocab": vocab}
    })
    .to_string()
}

#[cfg(test)]
fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let value = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(value >> 18) as usize & 63] as char);
        out.push(ALPHABET[(value >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(value >> 6) as usize & 63] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[value as usize & 63] as char);
        } else {
            out.push('=');
        }
    }

    out
}

#[cfg(test)]
fn tiny_charsmap(entries: &[(&str, &str)]) -> Charsmap {
    let mut replacements = String::new();
    let mut nodes: Vec<std::collections::BTreeMap<u8, usize>> = vec![Default::default()];
    let mut leaf_of_node: Vec<Option<usize>> = vec![None];
    for (key, value) in entries {
        let offset = replacements.len();
        replacements.push_str(value);
        replacements.push('\0');
        let mut node = 0;
        for (index, byte) in key.bytes().enumerate() {
            let next = match nodes[node].get(&byte) {
                Some(child) => *child,
                None => {
                    nodes.push(Default::default());
                    leaf_of_node.push(None);
                    let child = nodes.len() - 1;
                    nodes[node].insert(byte, child);
                    child
                }
            };
            if index + 1 == key.len() {
                leaf_of_node[next] = Some(offset);
            }
            node = next;
        }
    }
    let base = |node: usize| node * 512;
    let mut units = vec![0_u32; 512 * (nodes.len() + 1)];
    for (node, children) in nodes.iter().enumerate() {
        for (byte, child) in children {
            let index = base(node) + *byte as usize;
            let offset = (index ^ base(*child)) as u32;
            let has_leaf = if leaf_of_node[*child].is_some() {
                1 << 8
            } else {
                0
            };
            units[index] = (offset << 10) | has_leaf | u32::from(*byte);
        }
        if let Some(value) = leaf_of_node[node] {
            units[base(node)] = (1 << 31) | value as u32;
        }
    }
    units[0] = 0;

    Charsmap {
        units,
        replacements,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokenizer(pieces: &[(&str, f64)]) -> Unigram {
        let text = tiny_tokenizer_json(pieces, &[]);

        Unigram::from_tokenizer_json(&text, pieces.len() + 5).unwrap()
    }

    #[test]
    fn charsmap_takes_the_shortest_prefix() {
        let map = tiny_charsmap(&[("a", "X"), ("ab", "Y"), ("A", "a")]);

        assert_eq!(map.transform("ab"), Some("X"));
        assert_eq!(map.transform("Az"), Some("a"));
        assert_eq!(map.transform("q"), None);
        assert_eq!(map.transform("\u{0}"), None);
    }

    #[test]
    fn normalizes_graphemes_then_chars() {
        let map = tiny_charsmap(&[("e\u{301}", "é"), ("é", "e"), ("ﬁ", "fi")]);
        assert_eq!(map.normalize("e\u{301}"), "é");
        assert_eq!(map.normalize("ﬁ"), "fi");

        let long = tiny_charsmap(&[("abcdef", "X"), ("a", "A")]);
        assert_eq!(long.normalize("abcdef"), "Abcdef");
    }

    #[test]
    fn serialized_charsmap_normalizes() {
        let text = tiny_tokenizer_json(&[("\u{2581}a", -1.0)], &[("A", "a")]);
        let model = Unigram::from_tokenizer_json(&text, 6).unwrap();

        assert_eq!(model.encode("A", 512), vec![0, 4, 2]);
        assert_eq!(model.encode("A", 512), model.encode("a", 512));
    }

    #[test]
    fn collapses_spaces_and_prefixes_metaspace() {
        let model = tokenizer(&[("\u{2581}a", -1.0), ("\u{2581}b", -1.0), ("\u{2581}", -3.0)]);

        assert_eq!(model.encode("a  b", 512), vec![0, 4, 5, 2]);
        assert_eq!(model.encode("a", 512), vec![0, 4, 2]);
    }

    #[test]
    fn viterbi_picks_the_best_total_score() {
        let model = tokenizer(&[
            ("\u{2581}ab", -5.0),
            ("\u{2581}a", -1.0),
            ("b", -1.0),
            ("\u{2581}", -3.0),
        ]);

        assert_eq!(model.encode("ab", 512), vec![0, 5, 6, 2]);

        let model = tokenizer(&[
            ("\u{2581}ab", -2.0),
            ("\u{2581}a", -1.0),
            ("b", -1.0),
            ("\u{2581}", -3.0),
        ]);
        assert_eq!(model.encode("ab", 512), vec![0, 4, 2]);
    }

    #[test]
    fn unknown_chars_fuse_into_one_unk() {
        let model = tokenizer(&[("a", -1.0)]);

        assert_eq!(model.encode("zz", 512), vec![0, 3, 2]);
    }

    #[test]
    fn special_tokens_split_first() {
        let model = tokenizer(&[("\u{2581}a", -1.0), ("\u{2581}b", -1.0), ("\u{2581}", -3.0)]);

        assert_eq!(model.encode("a<s>b", 512), vec![0, 4, 0, 5, 2]);
        assert_eq!(model.encode("a</s>b", 512), vec![0, 4, 2, 5, 2]);
    }

    #[test]
    fn blank_and_empty_text() {
        let model = tokenizer(&[("\u{2581}", -3.0)]);

        assert_eq!(model.encode("", 512), vec![0, 2]);
        assert_eq!(model.encode("   ", 512), vec![0, 4, 2]);
    }

    #[test]
    fn truncates_to_max_tokens() {
        let pieces: Vec<(String, f64)> = (0..10)
            .map(|index| (format!("\u{2581}piece{index}"), -1.0))
            .collect();
        let borrowed: Vec<(&str, f64)> = pieces
            .iter()
            .map(|(piece, score)| (piece.as_str(), *score))
            .collect();
        let model = tokenizer(&borrowed);
        let text: Vec<String> = (0..10).map(|index| format!("piece{index}")).collect();

        let ids = model.encode(&text.join(" "), 6);

        assert_eq!(ids.len(), 6);
        assert_eq!(ids[0], 0);
        assert_eq!(ids[5], 2);
        assert_eq!(ids[1], 4);
    }

    #[test]
    fn rejects_unsupported_tokenizer_json() {
        let valid = tiny_tokenizer_json(&[("\u{2581}a", -1.0)], &[]);
        let check = |text: &str, expected: &str| {
            let error = Unigram::from_tokenizer_json(text, 6).unwrap_err();
            assert!(error.contains(expected), "{expected}: {error}");
        };

        check(&valid.replace("\"Unigram\"", "\"WordPiece\""), "model.type");
        check(
            &valid.replace("\"byte_fallback\":false", "\"byte_fallback\":true"),
            "byte_fallback",
        );
        check(
            &valid.replace("\"type\":\"Replace\"", "\"type\":\"Prepend\""),
            "Replace",
        );
        check(
            &valid.replace("\"replacement\":\"\u{2581}\"", "\"replacement\":\"_\""),
            "replacement",
        );
        check(
            &valid.replace("\"normalized\":false", "\"normalized\":true"),
            "added_tokens",
        );
        check(
            &valid.replace(
                "\"precompiled_charsmap\":\"",
                "\"precompiled_charsmap\":\"!",
            ),
            "base64",
        );
        let wrong_size = Unigram::from_tokenizer_json(&valid, 99).unwrap_err();
        assert!(wrong_size.contains("expected 99"), "{wrong_size}");
        let not_json = Unigram::from_tokenizer_json("{", 6).unwrap_err();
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
        let tokenizer = Unigram::from_tokenizer_json(&text, 250_002).expect("real vocab");

        let golden: Vec<(&str, Vec<u32>)> = vec![
            (
                "passage: Widgets deploys run on Mondays, not Fridays.",
                vec![
                    0, 46692, 12, 58302, 3794, 7, 8, 13158, 4778, 11675, 98, 68318, 7, 4, 959,
                    41626, 7, 5, 2,
                ],
            ),
            (
                "query: which weekday do we ship the gadget app to prod",
                vec![
                    0, 41, 1294, 12, 3129, 5895, 5636, 54, 642, 109923, 70, 88100, 4027, 47, 502,
                    71, 2,
                ],
            ),
            (
                "Server staging dimatikan setiap akhir pekan",
                vec![
                    0, 22687, 1924, 9966, 45, 43551, 66, 7028, 27259, 280, 331, 2,
                ],
            ),
            (
                "café déjà-vu naïve 東京 ck_test-v2.0!",
                vec![
                    0, 26216, 15154, 9, 1783, 24, 9392, 272, 6, 22888, 6, 2594, 454, 6954, 9, 334,
                    73011, 38, 2,
                ],
            ),
            (
                "¿Con qué frecuencia se hacen las copias de seguridad?",
                vec![
                    0, 3936, 11935, 13042, 135588, 40, 58165, 576, 41625, 7, 8, 28759, 32, 2,
                ],
            ),
            (
                "Wie lange bleiben Nachrichten im Kafka-Thema? Straße",
                vec![
                    0, 4887, 9614, 44066, 148479, 566, 176518, 9, 3957, 192, 32, 90515, 2,
                ],
            ),
            (
                "orders-ro.internal port 7878 \t\n tabs",
                vec![
                    0, 12989, 7, 9, 516, 5, 10433, 6236, 11469, 361, 200439, 20928, 7, 2,
                ],
            ),
            (
                "Привет мир, 日本語のテキスト",
                vec![0, 1813, 18454, 11373, 4, 6, 98449, 154, 193508, 2],
            ),
            (
                "emoji 🚀 and control\u{7}char",
                vec![0, 28, 121505, 6, 247206, 136, 6226, 9254, 2],
            ),
            (
                "family 👨‍👩‍👧 flag 🇮🇩 skin 👍🏽",
                vec![
                    0, 14449, 6, 244314, 6, 244785, 6, 245719, 49938, 6, 246026, 247289, 21722, 6,
                    118280, 245164, 2,
                ],
            ),
            ("İstanbul ǅ ß ﬁ", vec![0, 10621, 391, 869, 6, 20036, 809, 2]),
            (
                "ΟΔΥΣΣΕΥΣ ΣΟΦΟΣ",
                vec![
                    0, 2108, 12623, 162395, 75427, 162395, 5127, 10350, 33393, 49021, 2,
                ],
            ),
            ("été CAFÉ e\u{301}", vec![0, 5325, 6, 166566, 6642, 393, 2]),
            (
                "don't stop—now…",
                vec![0, 2301, 25, 18, 7279, 2451, 35613, 27, 2],
            ),
            (
                "ﾃｽﾄ ＡＢＣ ① ² Ⅻ ㎏",
                vec![0, 6, 120256, 47457, 106, 116, 39198, 5279, 2],
            ),
            ("مرحبا بالعالم", vec![0, 665, 193478, 258, 1705, 77796, 2]),
            ("สวัสดีครับ", vec![0, 6, 92185, 36955, 3641, 5242, 2]),
            ("नमस्ते दुनिया", vec![0, 68700, 97883, 29405, 2]),
            ("שלום עולם", vec![0, 56976, 71107, 2]),
            ("", vec![0, 2]),
            ("   ", vec![0, 6, 2]),
            (
                "\u{200b}zero width nbsp",
                vec![0, 45234, 6, 146984, 6, 82678, 2],
            ),
            (
                "  leading and   trailing  ",
                vec![0, 105207, 136, 141037, 214, 6, 2],
            ),
            (
                "line one\nline two\r\nline three",
                vec![0, 13315, 1632, 13315, 6626, 13315, 17262, 2],
            ),
            (
                "special <s> and </s> and <mask> and <unk> <pad>",
                vec![0, 5361, 6, 0, 136, 6, 2, 136, 6, 250001, 136, 6, 3, 6, 1, 2],
            ),
            ("a<s>b", vec![0, 10, 0, 876, 2]),
            ("한국어 텍스트", vec![0, 193751, 239355, 2]),
            ("Tiếng Việt có dấu", vec![0, 116721, 3763, 524, 39973, 2]),
            (
                "pada hari apa rilis ke produksi",
                vec![0, 843, 2651, 2241, 1427, 4086, 311, 65906, 2],
            ),
            (
                "\u{feff}bom and \u{fffd} replacement and \u{0} nul",
                vec![0, 8634, 136, 91995, 674, 136, 6, 3, 87610, 2],
            ),
            ("𝐁𝐨𝐥𝐝 math 𝔣𝔯𝔞𝔨", vec![0, 147424, 48909, 588, 92, 2]),
        ];

        for (text, expected) in golden {
            assert_eq!(tokenizer.encode(text, 512), expected, "{text:?}");
        }
        let repeated = "x".repeat(101);
        let mut expected = vec![0, 20112, 52219];
        expected.extend(std::iter::repeat_n(43883, 32));
        expected.push(2);
        assert_eq!(tokenizer.encode(&repeated, 512), expected);
        let words = "word ".repeat(600);
        let mut expected = vec![0];
        expected.extend(std::iter::repeat_n(2565, 510));
        expected.push(2);
        assert_eq!(tokenizer.encode(&words, 512), expected);
    }
}
