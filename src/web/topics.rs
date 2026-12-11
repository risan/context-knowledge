//! Automatic topics for a docs page: a deterministic spherical k-means over
//! the records' search vectors, labelled with their most distinctive title
//! words. No provider call is involved.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use crate::store::web::DocsStatuses;

pub const UNSORTED_LABEL: &str = "Not yet sorted";

pub const SMALL_SCOPE: usize = 30;
const MIN_TOPIC_SIZE: usize = 3;
const MAX_TOPICS: usize = 60;
const MAX_ITERATIONS: usize = 25;
const LABEL_WORDS: usize = 3;
const SEED: u64 = 0x636b_746f_7069_6373;
const EPSILON: f32 = 1e-6;

pub type Fingerprint = [u8; 32];

#[derive(Clone, Debug)]
pub struct TopicInput {
    pub title: String,
    pub vector: Option<Vec<f32>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topic {
    pub label: String,
    pub members: Vec<usize>,
    pub unsorted: bool,
}

/// Groups every item into exactly one topic. The result depends only on the
/// input, so the same items give the same topics on every call.
pub fn cluster(items: &[TopicInput]) -> Vec<Topic> {
    if items.is_empty() {
        return Vec::new();
    }
    if items.len() < SMALL_SCOPE {
        return vec![Topic {
            label: String::new(),
            members: (0..items.len()).collect(),
            unsorted: false,
        }];
    }

    let dims = items
        .iter()
        .find_map(|item| item.vector.as_ref().map(Vec::len))
        .unwrap_or(0);
    let mut sorted = Vec::new();
    let mut unsorted = Vec::new();
    let mut flat = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match item
            .vector
            .as_deref()
            .and_then(|vector| normalised(vector, dims))
        {
            Some(unit) => {
                sorted.push(index);
                flat.extend(unit);
            }
            None => unsorted.push(index),
        }
    }

    let words: Vec<Vec<String>> = items.iter().map(|item| label_words(&item.title)).collect();
    let groups: Vec<Vec<usize>> = group_vectors(&flat, dims, sorted.len())
        .into_iter()
        .map(|group| group.into_iter().map(|position| sorted[position]).collect())
        .collect();
    let labels = label_groups(&groups, &words);
    let mut topics: Vec<Topic> = groups
        .into_iter()
        .zip(labels)
        .map(|(members, label)| Topic {
            label,
            members,
            unsorted: false,
        })
        .collect();
    topics.sort_by(|left, right| {
        right
            .members
            .len()
            .cmp(&left.members.len())
            .then_with(|| left.label.cmp(&right.label))
    });
    if !unsorted.is_empty() {
        topics.push(Topic {
            label: UNSORTED_LABEL.to_string(),
            members: unsorted,
            unsorted: true,
        });
    }

    topics
}

fn normalised(vector: &[f32], dims: usize) -> Option<Vec<f32>> {
    if dims == 0 || vector.len() != dims {
        return None;
    }
    let norm = dot(vector, vector).sqrt();
    if !norm.is_finite() || norm < 1e-12 {
        return None;
    }

    Some(vector.iter().map(|value| value / norm).collect())
}

/// Eight independent sums let the compiler vectorise the loop.
fn dot(left: &[f32], right: &[f32]) -> f32 {
    let (left_chunks, left_rest) = left.as_chunks::<8>();
    let (right_chunks, right_rest) = right.as_chunks::<8>();
    let mut lanes = [0.0_f32; 8];
    for (left, right) in left_chunks.iter().zip(right_chunks) {
        for lane in 0..8 {
            lanes[lane] += left[lane] * right[lane];
        }
    }
    let rest: f32 = left_rest
        .iter()
        .zip(right_rest)
        .map(|(left, right)| left * right)
        .sum();

    lanes.iter().sum::<f32>() + rest
}

fn topic_count(vectored: usize) -> usize {
    let wanted = ((vectored as f64 / 3.0).sqrt().round() as usize).clamp(2, MAX_TOPICS);

    wanted.min(vectored / MIN_TOPIC_SIZE)
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);

        mixed ^ (mixed >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }
}

/// Clusters `count` unit vectors stored back to back; every position ends in
/// exactly one returned group, in ascending order.
fn group_vectors(flat: &[f32], dims: usize, count: usize) -> Vec<Vec<usize>> {
    if count == 0 {
        return Vec::new();
    }
    let everything = || vec![(0..count).collect::<Vec<usize>>()];
    let wanted = topic_count(count);
    if wanted < 2 {
        return everything();
    }

    let row = |index: usize| &flat[index * dims..(index + 1) * dims];
    let mut centers = seed_centers(flat, dims, count, wanted);
    let k = centers.len() / dims;
    if k < 2 {
        return everything();
    }

    let mut assignment = vec![usize::MAX; count];
    for _ in 0..MAX_ITERATIONS {
        let mut changed = false;
        for (index, slot) in assignment.iter_mut().enumerate() {
            let best = nearest_center(&centers, dims, row(index));
            if *slot != best {
                *slot = best;
                changed = true;
            }
        }
        if !changed {
            break;
        }
        recompute_centers(&mut centers, flat, dims, &assignment);
    }
    recompute_centers(&mut centers, flat, dims, &assignment);

    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); k];
    for (index, center) in assignment.iter().enumerate() {
        groups[*center].push(index);
    }
    let mut kept: Vec<(Vec<usize>, usize)> = groups
        .into_iter()
        .enumerate()
        .filter(|(_, members)| !members.is_empty())
        .map(|(center, members)| (members, center))
        .collect();
    let big: Vec<usize> = kept
        .iter()
        .enumerate()
        .filter(|(_, (members, _))| members.len() >= MIN_TOPIC_SIZE)
        .map(|(position, _)| position)
        .collect();
    if big.is_empty() {
        return everything();
    }

    let mut moved: Vec<(usize, usize)> = Vec::new();
    for (members, _) in kept
        .iter()
        .filter(|(members, _)| members.len() < MIN_TOPIC_SIZE)
    {
        for member in members {
            let mut best = big[0];
            let mut best_cosine = f32::NEG_INFINITY;
            for target in &big {
                let center = kept[*target].1;
                let cosine = dot(row(*member), &centers[center * dims..(center + 1) * dims]);
                if cosine > best_cosine {
                    best_cosine = cosine;
                    best = *target;
                }
            }
            moved.push((best, *member));
        }
    }
    for (target, member) in moved {
        kept[target].0.push(member);
    }

    kept.into_iter()
        .filter(|(members, _)| members.len() >= MIN_TOPIC_SIZE)
        .map(|(mut members, _)| {
            members.sort_unstable();
            members
        })
        .collect()
}

/// Deterministic k-means++: the first center is the item closest to the sum of
/// all vectors, the others are drawn by distance from the chosen ones.
fn seed_centers(flat: &[f32], dims: usize, count: usize, wanted: usize) -> Vec<f32> {
    let row = |index: usize| &flat[index * dims..(index + 1) * dims];
    let mut total = vec![0.0_f32; dims];
    for index in 0..count {
        for (sum, value) in total.iter_mut().zip(row(index)) {
            *sum += value;
        }
    }
    let mut first = 0;
    let mut first_score = f32::NEG_INFINITY;
    for index in 0..count {
        let score = dot(row(index), &total);
        if score > first_score {
            first_score = score;
            first = index;
        }
    }

    let mut random = SplitMix64(SEED);
    let mut centers = row(first).to_vec();
    let mut chosen = vec![false; count];
    chosen[first] = true;
    let mut best: Vec<f32> = (0..count)
        .map(|index| dot(row(index), row(first)))
        .collect();
    while centers.len() / dims < wanted {
        let weights: Vec<f32> = (0..count)
            .map(|index| {
                if chosen[index] {
                    0.0
                } else {
                    let weight = (1.0 - best[index]).max(0.0);
                    if weight < EPSILON { 0.0 } else { weight }
                }
            })
            .collect();
        let sum: f64 = weights.iter().map(|weight| f64::from(*weight)).sum();
        if sum <= 0.0 {
            break;
        }
        let target = random.unit() * sum;
        let mut running = 0.0_f64;
        let mut pick = None;
        for (index, weight) in weights.iter().enumerate() {
            if *weight == 0.0 {
                continue;
            }
            running += f64::from(*weight);
            pick = Some(index);
            if running > target {
                break;
            }
        }
        let Some(pick) = pick else {
            break;
        };
        chosen[pick] = true;
        centers.extend_from_slice(row(pick));
        for (index, best) in best.iter_mut().enumerate() {
            *best = best.max(dot(row(index), row(pick)));
        }
    }

    centers
}

fn nearest_center(centers: &[f32], dims: usize, vector: &[f32]) -> usize {
    let mut best = 0;
    let mut best_cosine = f32::NEG_INFINITY;
    for (index, center) in centers.chunks_exact(dims).enumerate() {
        let cosine = dot(vector, center);
        if cosine > best_cosine {
            best_cosine = cosine;
            best = index;
        }
    }

    best
}

/// A center with no members, or whose members cancel out, keeps its value.
fn recompute_centers(centers: &mut [f32], flat: &[f32], dims: usize, assignment: &[usize]) {
    let k = centers.len() / dims;
    let mut sums = vec![0.0_f32; centers.len()];
    for (index, center) in assignment.iter().enumerate() {
        let vector = &flat[index * dims..(index + 1) * dims];
        for (sum, value) in sums[center * dims..(center + 1) * dims]
            .iter_mut()
            .zip(vector)
        {
            *sum += value;
        }
    }
    for center in 0..k {
        let sum = &sums[center * dims..(center + 1) * dims];
        let norm = dot(sum, sum).sqrt();
        if !norm.is_finite() || norm < EPSILON {
            continue;
        }
        for (target, value) in centers[center * dims..(center + 1) * dims]
            .iter_mut()
            .zip(sum)
        {
            *target = value / norm;
        }
    }
}

const STOPWORDS: &[&str] = &[
    "about", "above", "after", "again", "all", "also", "and", "any", "are", "because", "been",
    "before", "being", "between", "both", "but", "can", "could", "did", "does", "doing", "done",
    "down", "during", "each", "few", "for", "from", "further", "had", "has", "have", "having",
    "her", "here", "his", "how", "into", "its", "just", "more", "most", "must", "not", "now",
    "off", "once", "only", "other", "our", "out", "over", "own", "per", "same", "should", "some",
    "such", "than", "that", "the", "their", "them", "then", "there", "these", "they", "this",
    "those", "through", "too", "under", "until", "use", "used", "uses", "using", "very", "was",
    "were", "what", "when", "where", "which", "while", "who", "will", "with", "within", "without",
    "would", "you", "your",
];

/// Lowercased title words worth a label: no stopword, no number, no word
/// under three characters.
pub fn label_words(title: &str) -> Vec<String> {
    title
        .to_lowercase()
        .split(|character: char| {
            !(character.is_alphanumeric() || character == '_' || character == '-')
        })
        .map(|word| word.trim_matches(['-', '_']))
        .filter(|word| word.chars().count() >= 3)
        .filter(|word| !word.chars().all(|character| character.is_ascii_digit()))
        .filter(|word| !STOPWORDS.contains(word))
        .map(str::to_string)
        .collect()
}

/// c-TF-IDF: a word scores high in a topic when it is frequent there and rare
/// in the others.
fn label_groups(groups: &[Vec<usize>], words: &[Vec<String>]) -> Vec<String> {
    let counts: Vec<HashMap<&str, usize>> = groups
        .iter()
        .map(|group| {
            let mut counts: HashMap<&str, usize> = HashMap::new();
            for member in group {
                for word in &words[*member] {
                    *counts.entry(word.as_str()).or_default() += 1;
                }
            }

            counts
        })
        .collect();
    let mut overall: HashMap<&str, usize> = HashMap::new();
    for topic in &counts {
        for (word, count) in topic {
            *overall.entry(word).or_default() += count;
        }
    }
    let total: usize = overall.values().sum();
    let average = total as f64 / groups.len().max(1) as f64;

    counts
        .iter()
        .enumerate()
        .map(|(index, topic)| {
            let size: usize = topic.values().sum();
            let mut scored: Vec<(&str, f64)> = topic
                .iter()
                .map(|(word, count)| {
                    let score =
                        (*count as f64 / size as f64) * (1.0 + average / overall[word] as f64).ln();

                    (*word, score)
                })
                .collect();
            scored.sort_by(|left, right| {
                right.1.total_cmp(&left.1).then_with(|| left.0.cmp(right.0))
            });
            if scored.is_empty() {
                return format!("Topic {}", index + 1);
            }

            scored
                .iter()
                .take(LABEL_WORDS)
                .map(|(word, _)| *word)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .collect()
}

/// Changes whenever a topic input does: the model, the records, their titles
/// (the labels are built from them), their versions, and the vector values
/// themselves. An edit leaves the old vector in the index until the worker
/// re-embeds, so only the bytes show the swap. A replacing import keeps ids and
/// versions, so only the title shows a change there.
pub fn fingerprint<'a>(
    model: &str,
    items: impl IntoIterator<Item = (&'a str, &'a str, i64, Option<&'a [f32]>)>,
) -> Fingerprint {
    let mut hasher = Sha256::new();
    hasher.update(model.as_bytes());
    for (id, title, version, vector) in items {
        hasher.update(id.as_bytes());
        hasher.update(title.len().to_le_bytes());
        hasher.update(title.as_bytes());
        hasher.update(version.to_le_bytes());
        match vector {
            Some(values) => {
                hasher.update([1_u8]);
                let bytes: Vec<u8> = values
                    .iter()
                    .flat_map(|value| value.to_le_bytes())
                    .collect();
                hasher.update(&bytes);
            }
            None => hasher.update([0_u8]),
        }
    }

    hasher.finalize().into()
}

type CacheKey = (String, DocsStatuses);
type CacheEntry = (Fingerprint, Arc<Vec<Topic>>);

#[derive(Default)]
pub struct TopicCache {
    entries: Mutex<HashMap<CacheKey, CacheEntry>>,
}

impl TopicCache {
    /// Runs `compute` with no lock held; two cold loads may both compute, and
    /// they get the same result.
    pub fn get_or_compute(
        &self,
        key: CacheKey,
        fingerprint: Fingerprint,
        compute: impl FnOnce() -> Vec<Topic>,
    ) -> Arc<Vec<Topic>> {
        {
            let entries = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((stored, topics)) = entries.get(&key)
                && *stored == fingerprint
            {
                return Arc::clone(topics);
            }
        }

        let topics = Arc::new(compute());
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, (fingerprint, Arc::clone(&topics)));

        topics
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIMS: usize = 8;

    fn noisy(axis: usize, seed: u64) -> Vec<f32> {
        let mut random = SplitMix64(seed);
        let mut vector: Vec<f32> = (0..DIMS)
            .map(|_| (random.unit() as f32 - 0.5) * 0.1)
            .collect();
        vector[axis] += 1.0;

        vector
    }

    fn item(title: &str, vector: Option<Vec<f32>>) -> TopicInput {
        TopicInput {
            title: title.to_string(),
            vector,
        }
    }

    fn subjects(per_subject: usize) -> Vec<TopicInput> {
        let mut items = Vec::new();
        for number in 0..per_subject {
            items.push(item(
                &format!("billing invoice aa{number:02}x"),
                Some(noisy(0, number as u64)),
            ));
        }
        for number in 0..per_subject {
            items.push(item(
                &format!("worker queue bb{number:02}x"),
                Some(noisy(1, 100 + number as u64)),
            ));
        }

        items
    }

    fn every_item_once(topics: &[Topic], total: usize) {
        let mut seen: Vec<usize> = topics
            .iter()
            .flat_map(|topic| topic.members.iter().copied())
            .collect();
        seen.sort_unstable();

        assert_eq!(seen, (0..total).collect::<Vec<_>>());
    }

    #[test]
    fn separate_subjects_land_in_separate_topics() {
        let items = subjects(20);

        let topics = cluster(&items);

        every_item_once(&topics, 40);
        assert!(topics.len() >= 2);
        for topic in &topics {
            let first_subject = topic.members.iter().filter(|member| **member < 20).count();

            assert!(
                first_subject == 0 || first_subject == topic.members.len(),
                "{topic:?}"
            );
            let words: Vec<&str> = topic.label.split(", ").collect();
            let wanted: [&str; 2] = if topic.members[0] < 20 {
                ["billing", "invoice"]
            } else {
                ["worker", "queue"]
            };

            assert!(
                words.iter().any(|word| wanted.contains(word)),
                "{}",
                topic.label
            );
        }
    }

    #[test]
    fn same_input_same_topics() {
        let items = subjects(20);

        assert_eq!(cluster(&items), cluster(&items));
    }

    #[test]
    fn small_scope_has_one_unheaded_topic() {
        let mut items = subjects(12);
        items.truncate(24);
        for number in 0..5 {
            items.push(item(&format!("plain {number}"), None));
        }
        assert_eq!(items.len(), 29);

        let topics = cluster(&items);

        assert_eq!(topics.len(), 1);
        assert_eq!(topics[0].members.len(), 29);
        assert!(!topics[0].unsorted);
        assert!(topics[0].label.is_empty());
    }

    #[test]
    fn thirty_shown_with_few_vectors_are_clustered() {
        let mut items = subjects(10);
        for number in 0..20 {
            items.push(item(&format!("loose note {number}"), None));
        }
        assert_eq!(items.len(), 40);

        let topics = cluster(&items);

        every_item_once(&topics, 40);
        let last = topics.last().unwrap();
        assert!(last.unsorted);
        assert_eq!(last.label, UNSORTED_LABEL);
        assert_eq!(last.members, (20..40).collect::<Vec<_>>());
        for topic in &topics[..topics.len() - 1] {
            let first_subject = topic.members.iter().filter(|member| **member < 10).count();

            assert!(first_subject == 0 || first_subject == topic.members.len());
        }
    }

    #[test]
    fn items_without_vector_go_last_as_unsorted() {
        let mut items = subjects(16);
        for number in 0..3 {
            items.push(item(&format!("loose {number}"), None));
        }
        assert_eq!(items.len(), 35);

        let topics = cluster(&items);

        every_item_once(&topics, 35);
        let last = topics.last().unwrap();
        assert!(last.unsorted);
        assert_eq!(last.members, vec![32, 33, 34]);
        assert!(
            topics[..topics.len() - 1]
                .iter()
                .all(|topic| !topic.unsorted)
        );
    }

    #[test]
    fn identical_vectors_give_one_topic() {
        let items: Vec<TopicInput> = (0..40)
            .map(|number| item(&format!("same {number}"), Some(noisy(2, 7))))
            .collect();

        let topics = cluster(&items);

        assert_eq!(topics.len(), 1);
        assert_eq!(topics[0].members.len(), 40);
    }

    #[test]
    fn opposing_vectors_stay_finite() {
        let forward = vec![1.0_f32, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let backward: Vec<f32> = forward.iter().map(|value| -value).collect();
        let mut items = Vec::new();
        for number in 0..20 {
            items.push(item(&format!("forward {number}"), Some(forward.clone())));
        }
        for number in 0..20 {
            items.push(item(&format!("backward {number}"), Some(backward.clone())));
        }

        let topics = cluster(&items);

        every_item_once(&topics, 40);
        assert_eq!(topics.len(), 2);
        for topic in &topics {
            assert_eq!(topic.members.len(), 20);
        }
    }

    #[test]
    fn tiny_topics_are_dissolved() {
        let mut items: Vec<TopicInput> = (0..37)
            .map(|number| item(&format!("common {number}"), Some(noisy(0, number))))
            .collect();
        items.push(item("outlier", Some(noisy(5, 900))));
        items.push(item("twin one", Some(noisy(6, 901))));
        items.push(item("twin two", Some(noisy(6, 902))));

        let topics = cluster(&items);

        every_item_once(&topics, 40);
        assert!(
            topics
                .iter()
                .all(|topic| topic.members.len() >= MIN_TOPIC_SIZE)
        );
    }

    #[test]
    fn labels_skip_stopwords_numbers_and_short_words() {
        let words = label_words("The cache and the 2026 id of an API for ck_web-ui");

        assert_eq!(words, vec!["cache", "api", "ck_web-ui"]);

        let items: Vec<TopicInput> = (0..40)
            .map(|number| {
                item(
                    &format!("the and 2026 id cache{} of", number % 2),
                    Some(noisy(number % 2, number as u64)),
                )
            })
            .collect();
        for topic in cluster(&items) {
            for banned in ["the", "and", "2026", "id", "of"] {
                assert!(!topic.label.split(", ").any(|word| word == banned));
            }
        }
    }

    #[test]
    fn a_title_without_words_gets_a_numbered_label() {
        let items: Vec<TopicInput> = (0..30)
            .map(|number| item("the of", Some(noisy(0, number))))
            .collect();

        let topics = cluster(&items);

        for topic in &topics {
            assert!(topic.label.starts_with("Topic "), "{}", topic.label);
        }
    }

    #[test]
    fn fingerprint_tracks_titles_versions_and_vectors() {
        let first = [1.0_f32, 2.0];
        let second = [1.0_f32, 2.5];
        let base = fingerprint("m", [("a", "t", 1, Some(&first[..])), ("b", "t", 1, None)]);

        assert_eq!(
            base,
            fingerprint("m", [("a", "t", 1, Some(&first[..])), ("b", "t", 1, None)])
        );
        assert_ne!(
            base,
            fingerprint("m", [("a", "t", 2, Some(&first[..])), ("b", "t", 1, None)])
        );
        assert_ne!(
            base,
            fingerprint(
                "m",
                [
                    ("a", "t", 1, Some(&first[..])),
                    ("b", "t", 1, Some(&first[..]))
                ]
            )
        );
        assert_ne!(
            base,
            fingerprint("m", [("a", "t", 1, Some(&second[..])), ("b", "t", 1, None)])
        );
        assert_ne!(
            base,
            fingerprint("n", [("a", "t", 1, Some(&first[..])), ("b", "t", 1, None)])
        );
        assert_ne!(
            base,
            fingerprint(
                "m",
                [("a", "other", 1, Some(&first[..])), ("b", "t", 1, None)]
            )
        );
    }

    #[test]
    fn cache_reuses_until_fingerprint_changes() {
        let cache = TopicCache::default();
        let key = ("global".to_string(), DocsStatuses::Default);
        let topic = || {
            vec![Topic {
                label: String::new(),
                members: vec![0],
                unsorted: false,
            }]
        };

        let first = cache.get_or_compute(key.clone(), [1; 32], topic);
        let again = cache.get_or_compute(key.clone(), [1; 32], || panic!("recomputed"));
        let changed = cache.get_or_compute(key.clone(), [2; 32], topic);

        assert!(Arc::ptr_eq(&first, &again));
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_eq!(first, changed);
    }
}
