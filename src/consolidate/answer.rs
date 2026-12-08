use std::collections::BTreeMap;

use serde_json::Value;

use crate::checks::{Evidence, RepoCheckSpec};
use crate::extract::output::{collapse_whitespace, json_object_of};
use crate::model::{RecordContent, Status};
use crate::store::StoredRecord;

use super::{Base, Batch, BatchKind, ItemInput, MAX_PHRASINGS, Op, Proposal, REASON_CHARS};

fn reason_of(value: &Value) -> Option<String> {
    let reason = value.get("reason")?.as_str()?.trim();
    if reason.is_empty() {
        return None;
    }

    Some(reason.chars().take(REASON_CHARS).collect())
}

fn list_of<'a>(root: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match root.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(format!("{key} must be a list")),
    }
}

fn strings_of(value: &Value, key: &str) -> Option<Vec<String>> {
    value
        .get(key)?
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_string))
        .collect()
}

struct Lookup<'a> {
    item_of: BTreeMap<String, usize>,
    bases: BTreeMap<String, Base>,
    batch: &'a Batch,
    records: &'a BTreeMap<String, StoredRecord>,
}

impl<'a> Lookup<'a> {
    fn new(batch: &'a Batch, records: &'a BTreeMap<String, StoredRecord>) -> Lookup<'a> {
        let mut item_of = BTreeMap::new();
        for (index, item) in batch.items.iter().enumerate() {
            for handle in &item.handles {
                item_of.insert(handle.clone(), index);
            }
        }

        Lookup {
            item_of,
            bases: batch.handles.clone(),
            batch,
            records,
        }
    }

    fn base(&self, handle: &str) -> Option<&Base> {
        self.bases.get(handle)
    }

    fn record(&self, handle: &str) -> Option<&StoredRecord> {
        let base = self.base(handle)?;

        self.records.get(&base.id)
    }

    fn item_index(&self, handle: &str) -> Option<usize> {
        self.item_of.get(handle).copied()
    }

    fn handles_of(&self, value: &Value, key: &str) -> Option<Vec<String>> {
        let handles = strings_of(value, key)?;
        if handles.is_empty() {
            return None;
        }

        Some(handles)
    }
}

fn record_handles(value: &Value, lookup: &Lookup<'_>) -> Option<Vec<String>> {
    let handles = lookup.handles_of(value, "records")?;
    let mut seen = std::collections::HashSet::new();
    for handle in &handles {
        lookup.base(handle)?;
        if !seen.insert(handle.clone()) {
            return None;
        }
    }

    Some(handles)
}

fn one_item(handles: &[String], lookup: &Lookup<'_>) -> Option<usize> {
    let mut index = None;
    for handle in handles {
        let current = lookup.item_index(handle)?;
        match index {
            None => index = Some(current),
            Some(existing) if existing == current => {}
            Some(_) => return None,
        }
    }

    index
}

fn merge_entry(value: &Value, lookup: &Lookup<'_>, reason: String) -> Result<Proposal, String> {
    let handles = record_handles(value, lookup).ok_or("unknown or repeated record")?;
    if !(2..=5).contains(&handles.len()) {
        return Err("a merge needs 2 to 5 records".to_string());
    }
    one_item(&handles, lookup).ok_or("a merge mixes items")?;

    let mut records = Vec::new();
    for handle in &handles {
        let base = lookup.base(handle).ok_or("unknown record")?;
        if base.cut {
            return Err("a merge names a cut record".to_string());
        }
        let record = lookup.record(handle).ok_or("a record is missing")?;
        if !matches!(record.state.status, Status::Unverified | Status::Confirmed) {
            return Err("a merge names a conflict or archived record".to_string());
        }
        records.push(record);
    }
    let first = records[0];
    for record in &records[1..] {
        let same = record.state.content.kind == first.state.content.kind
            && record.state.content.scope == first.state.content.scope
            && record.state.content.valid_from == first.state.content.valid_from
            && record.state.content.valid_until == first.state.content.valid_until;
        if !same {
            return Err("merge records differ in kind, scope or window".to_string());
        }
    }
    let bases = lookup
        .batch
        .record_bases(&handles)
        .ok_or("unknown record")?;
    let ids = records.iter().map(|record| record.id.clone()).collect();
    let item = one_item(&handles, lookup).expect("checked above");

    Ok(Proposal {
        input: lookup.batch.items[item].input.clone(),
        op: Op::Merge { records: ids },
        bases,
        reason,
    })
}

fn contradiction_entry(
    value: &Value,
    lookup: &Lookup<'_>,
    reason: String,
) -> Result<Proposal, String> {
    let handles = record_handles(value, lookup).ok_or("unknown or repeated record")?;
    if handles.len() != 2 {
        return Err("a contradiction needs exactly 2 records".to_string());
    }
    let item = one_item(&handles, lookup).ok_or("a contradiction mixes items")?;
    for handle in &handles {
        let base = lookup.base(handle).ok_or("unknown record")?;
        if base.cut {
            return Err("a contradiction names a cut record".to_string());
        }
        let record = lookup.record(handle).ok_or("a record is missing")?;
        if !matches!(record.state.status, Status::Unverified | Status::Confirmed) {
            return Err("a contradiction names a conflict or archived record".to_string());
        }
    }
    let bases = lookup
        .batch
        .record_bases(&handles)
        .ok_or("unknown record")?;
    let a = lookup.record(&handles[0]).expect("checked").id.clone();
    let b = lookup.record(&handles[1]).expect("checked").id.clone();

    Ok(Proposal {
        input: lookup.batch.items[item].input.clone(),
        op: Op::Contradiction { a, b },
        bases,
        reason,
    })
}

fn durable_entry(value: &Value, lookup: &Lookup<'_>, reason: String) -> Result<Proposal, String> {
    let handles = lookup
        .handles_of(value, "from")
        .ok_or("durable needs records")?;
    if handles.len() > 10 {
        return Err("durable cites more than 10 records".to_string());
    }
    let mut seen = std::collections::HashSet::new();
    let mut scope = None;
    for handle in &handles {
        let base = lookup.base(handle).ok_or("unknown record")?;
        // One record can have a handle in two items (reviewed in one, a
        // candidate in another); its derived_from link must be written once.
        if !seen.insert(base.id.clone()) {
            return Err("durable repeats a record".to_string());
        }
        let record = lookup.record(handle).ok_or("a record is missing")?;
        match &scope {
            None => scope = Some(record.state.content.scope.clone()),
            Some(existing) if existing == &record.state.content.scope => {}
            Some(_) => return Err("durable cites records of different scopes".to_string()),
        }
    }
    let scope = scope.ok_or("durable cites no record")?;
    let content = RecordContent {
        kind: value
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        body: value
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        aliases: strings_of(value, "aliases").unwrap_or_default(),
        scope,
        valid_from: serde_json::from_value(value.get("valid_from").cloned().unwrap_or(Value::Null))
            .map_err(|_| "invalid valid_from".to_string())?,
        valid_until: serde_json::from_value(
            value.get("valid_until").cloned().unwrap_or(Value::Null),
        )
        .map_err(|_| "invalid valid_until".to_string())?,
    };
    let content = content.normalize()?;
    let first = lookup.item_index(&handles[0]).ok_or("unknown record")?;
    let bases = lookup
        .batch
        .record_bases(&handles)
        .ok_or("unknown record")?;
    let from = handles
        .iter()
        .map(|handle| lookup.record(handle).expect("checked").id.clone())
        .collect();

    Ok(Proposal {
        input: lookup.batch.items[first].input.clone(),
        op: Op::Durable { from, content },
        bases,
        reason,
    })
}

fn record_entry(
    value: &Value,
    lookup: &Lookup<'_>,
    reason: String,
    allow_conflict: bool,
    allow_cut: bool,
    build: impl FnOnce(String) -> Op,
) -> Result<Proposal, String> {
    let handle = value
        .get("record")
        .and_then(Value::as_str)
        .ok_or("no record")?;
    let base = lookup.base(handle).ok_or("unknown record")?;
    let item = lookup.item_index(handle).ok_or("unknown record")?;
    let item_handle = lookup.batch.items[item]
        .handles
        .first()
        .ok_or("empty item")?;
    if item_handle != handle {
        return Err("the record is not the item's input record".to_string());
    }
    if base.cut && !allow_cut {
        return Err("the record is cut".to_string());
    }
    let record = lookup.record(handle).ok_or("a record is missing")?;
    let allowed = matches!(record.state.status, Status::Unverified | Status::Confirmed)
        || (allow_conflict && record.state.status == Status::Conflict);
    if !allowed {
        return Err("the record has no current status".to_string());
    }

    Ok(Proposal {
        input: ItemInput::Record(record.id.clone()),
        op: build(record.id.clone()),
        bases: vec![base.clone()],
        reason,
    })
}

pub fn parse_review(
    text: &str,
    batch: &Batch,
    records: &BTreeMap<String, StoredRecord>,
) -> Result<(Vec<Proposal>, Vec<String>), String> {
    let root = Value::Object(json_object_of(text)?);
    let mut proposals = Vec::new();
    let mut invalid = Vec::new();
    let lookup = Lookup::new(batch, records);

    for entry in list_of(&root, "merges")? {
        let Some(reason) = reason_of(entry) else {
            invalid.push("merge: no reason".to_string());
            continue;
        };
        match merge_entry(entry, &lookup, reason) {
            Ok(proposal) => proposals.push(proposal),
            Err(reason) => invalid.push(format!("merge: {reason}")),
        }
    }

    for entry in list_of(&root, "contradictions")? {
        let Some(reason) = reason_of(entry) else {
            invalid.push("contradiction: no reason".to_string());
            continue;
        };
        match contradiction_entry(entry, &lookup, reason) {
            Ok(proposal) => proposals.push(proposal),
            Err(reason) => invalid.push(format!("contradiction: {reason}")),
        }
    }

    for entry in list_of(&root, "durable")? {
        let Some(reason) = reason_of(entry) else {
            invalid.push("durable: no reason".to_string());
            continue;
        };
        match durable_entry(entry, &lookup, reason) {
            Ok(proposal) => proposals.push(proposal),
            Err(reason) => invalid.push(format!("durable: {reason}")),
        }
    }

    for entry in list_of(&root, "trivial")? {
        let Some(reason) = reason_of(entry) else {
            invalid.push("trivial: no reason".to_string());
            continue;
        };
        // A cut record is never archived as trivial: the model did not see all
        // of it (D5).
        match record_entry(entry, &lookup, reason, true, false, |id| Op::Trivial {
            record: id,
        }) {
            Ok(proposal) => proposals.push(proposal),
            Err(reason) => invalid.push(format!("trivial: {reason}")),
        }
    }

    for entry in list_of(&root, "checks")? {
        let Some(reason) = reason_of(entry) else {
            invalid.push("check: no reason".to_string());
            continue;
        };
        let Some(terms) = strings_of(entry, "terms") else {
            invalid.push("check: no terms".to_string());
            continue;
        };
        let paths = strings_of(entry, "paths").unwrap_or_default();
        let build = |id: String| Op::Check {
            record: id,
            terms: terms.clone(),
            paths: paths.clone(),
        };
        // A check may name a cut record: verify sends the whole claim (D15).
        match record_entry(entry, &lookup, reason, true, true, build) {
            Ok(proposal) => {
                let Op::Check { record, .. } = &proposal.op else {
                    unreachable!("built a check proposal");
                };
                let spec = RepoCheckSpec {
                    repo: lookup
                        .records
                        .get(record)
                        .map(|record| record.state.content.scope.clone())
                        .unwrap_or_default(),
                    terms,
                    paths,
                };
                match spec.validate() {
                    Ok(()) => proposals.push(proposal),
                    Err(reason) => invalid.push(format!("check: {reason}")),
                }
            }
            Err(reason) => invalid.push(format!("check: {reason}")),
        }
    }

    Ok((proposals, invalid))
}

fn query_items(batch: &Batch) -> Vec<(usize, String)> {
    let mut items = Vec::new();
    for item in &batch.items {
        if let ItemInput::Query(index) = item.input
            && let Some(handle) = item.handles.first()
        {
            items.push((index, handle.clone()));
        }
    }

    items
}

pub fn parse_expand(text: &str, batch: &Batch) -> Result<Vec<(usize, Vec<String>)>, String> {
    if batch.kind != BatchKind::Expand {
        return Err("not an expand batch".to_string());
    }
    let root = Value::Object(json_object_of(text)?);
    let known = query_items(batch);
    let mut answers = Vec::new();
    for entry in list_of(&root, "queries")? {
        let Some(handle) = entry.get("query").and_then(Value::as_str) else {
            continue;
        };
        let Some((index, _)) = known.iter().find(|(_, known)| known == handle) else {
            continue;
        };
        let Some(searches) = entry.get("searches").and_then(Value::as_array) else {
            continue;
        };
        let mut phrasings = Vec::new();
        for search in searches {
            let Some(search) = search.as_str() else {
                continue;
            };
            let search = search.trim();
            if search.is_empty()
                || search.chars().count() > 100
                || search.chars().any(char::is_control)
            {
                continue;
            }
            if phrasings.len() >= MAX_PHRASINGS {
                break;
            }
            phrasings.push(search.to_string());
        }
        answers.push((*index, phrasings));
    }

    Ok(answers)
}

pub fn parse_answer(
    text: &str,
    batch: &Batch,
) -> Result<Vec<(usize, Option<Base>, String)>, String> {
    if batch.kind != BatchKind::Answer {
        return Err("not an answer batch".to_string());
    }
    let root = Value::Object(json_object_of(text)?);
    let known = query_items(batch);
    let mut answers = Vec::new();
    for entry in list_of(&root, "answers")? {
        let Some(handle) = entry.get("query").and_then(Value::as_str) else {
            continue;
        };
        let Some((index, _)) = known.iter().find(|(_, known)| known == handle) else {
            continue;
        };
        let Some(reason) = reason_of(entry) else {
            continue;
        };
        let base = match entry.get("record") {
            None | Some(Value::Null) => None,
            Some(Value::String(record)) => {
                let item = batch
                    .items
                    .iter()
                    .find(|item| item.input == ItemInput::Query(*index))
                    .ok_or("unknown query")?;
                if !item.handles.contains(record) {
                    continue;
                }
                match batch.handles.get(record) {
                    Some(base) => Some(base.clone()),
                    None => continue,
                }
            }
            Some(_) => continue,
        };
        answers.push((*index, base, reason));
    }

    // Each query keeps one decision: repeats of the same decision collapse, and
    // a query given two different decisions is answered by none (a gap).
    let mut decided: Vec<(usize, Option<Base>, String)> = Vec::new();
    for (index, base, reason) in answers {
        let Some(earlier) = decided.iter_mut().find(|entry| entry.0 == index) else {
            decided.push((index, base, reason));
            continue;
        };
        let same = earlier.1.as_ref().map(|base| &base.id) == base.as_ref().map(|base| &base.id);
        if !same {
            earlier.1 = None;
            earlier.2 = "the answer gave this query more than one decision".to_string();
        }
    }

    Ok(decided)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerdictResult {
    Supported,
    Contradicted,
    Unknown,
}

impl VerdictResult {
    pub fn as_str(&self) -> &'static str {
        match self {
            VerdictResult::Supported => "supported",
            VerdictResult::Contradicted => "contradicted",
            VerdictResult::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvidenceQuote {
    pub path: String,
    pub line: u32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub result: VerdictResult,
    pub quotes: Vec<EvidenceQuote>,
    pub reason: String,
}

pub fn parse_verify(text: &str) -> Result<Verdict, String> {
    let root = Value::Object(json_object_of(text)?);
    let mut result = match root.get("result").and_then(Value::as_str) {
        Some("supported") => VerdictResult::Supported,
        Some("contradicted") => VerdictResult::Contradicted,
        Some("unknown") => VerdictResult::Unknown,
        _ => return Err("result must be supported, contradicted or unknown".to_string()),
    };
    let mut quotes = Vec::new();
    if let Some(entries) = root.get("quotes") {
        let entries = entries.as_array().ok_or("quotes must be a list")?;
        for entry in entries {
            let path = entry
                .get("path")
                .and_then(Value::as_str)
                .ok_or("a quote has no path")?;
            let line = entry
                .get("line")
                .and_then(Value::as_u64)
                .ok_or("a quote has no line")?;
            let text = entry
                .get("text")
                .and_then(Value::as_str)
                .ok_or("a quote has no text")?;
            let line = u32::try_from(line).map_err(|_| "a quote line is too large".to_string())?;
            quotes.push(EvidenceQuote {
                path: path.to_string(),
                line,
                text: text.to_string(),
            });
        }
    }
    let reason = root
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(REASON_CHARS)
        .collect::<String>();
    // R4: every change carries a reason. A deciding verdict without one is
    // unusable, exactly like one whose quotes do not appear in the evidence.
    if result != VerdictResult::Unknown && reason.trim().is_empty() {
        result = VerdictResult::Unknown;
    }

    Ok(Verdict {
        result,
        quotes,
        reason,
    })
}

pub fn check_quotes(verdict: &Verdict, evidence: &Evidence) -> Verdict {
    let mut lines: BTreeMap<(String, u32), String> = BTreeMap::new();
    for file in &evidence.files {
        for (line, text) in &file.lines {
            lines.insert((file.path.clone(), *line), collapse_whitespace(text));
        }
    }
    for entry in &evidence.matches {
        lines.insert(
            (entry.path.clone(), entry.line),
            collapse_whitespace(&entry.text),
        );
    }

    let mut quotes = Vec::new();
    for quote in &verdict.quotes {
        let collapsed = collapse_whitespace(&quote.text);
        if collapsed.chars().count() < 3 {
            continue;
        }
        if let Some(line) = lines.get(&(quote.path.clone(), quote.line))
            && line.contains(&collapsed)
        {
            quotes.push(quote.clone());
        }
    }

    let mut kept = verdict.clone();
    kept.quotes = quotes;
    if kept.quotes.is_empty() && kept.result != VerdictResult::Unknown {
        kept.result = VerdictResult::Unknown;
    }

    kept
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::checks::{Evidence, EvidenceFile, EvidenceMatch};
    use crate::consolidate::BatchItem;
    use crate::model::{Action, Change, RecordState, Source};

    fn at(text: &str) -> jiff::Timestamp {
        text.parse().unwrap()
    }

    fn record(id: &str, title: &str, scope: &str, status: Status) -> StoredRecord {
        StoredRecord {
            id: id.to_string(),
            version: 1,
            current_version: 1,
            state: RecordState {
                content: RecordContent {
                    kind: "fact".to_string(),
                    title: title.to_string(),
                    body: format!("body of {title}"),
                    aliases: Vec::new(),
                    scope: scope.to_string(),
                    valid_from: None,
                    valid_until: None,
                },
                status,
                sources: vec![Source::Session {
                    harness: "claude".to_string(),
                    session: "s1".to_string(),
                    quotes: Vec::new(),
                    added_at: at("2026-12-01T00:00:00Z"),
                }],
                links: Vec::new(),
            },
            created_at: at("2026-12-01T00:00:00Z"),
            updated_at: at("2026-12-01T00:00:00Z"),
            change: Change {
                action: Action::Extract,
                device: None,
                restored_from: None,
            },
        }
    }

    fn batch(records: &[&StoredRecord], candidates: &[&StoredRecord]) -> Batch {
        let mut handles = BTreeMap::new();
        let mut item_handles = Vec::new();
        for (index, record) in records.iter().enumerate() {
            let handle = format!("r{}", index + 1);
            item_handles.push(handle.clone());
            handles.insert(
                handle,
                Base {
                    id: record.id.clone(),
                    key: super::super::claim_key(&record.state),
                    cut: false,
                },
            );
        }
        let mut items = vec![BatchItem {
            input: ItemInput::Record(records[0].id.clone()),
            handles: item_handles,
        }];
        for (index, record) in candidates.iter().enumerate() {
            let handle = format!("r{}", records.len() + index + 1);
            handles.insert(
                handle.clone(),
                Base {
                    id: record.id.clone(),
                    key: super::super::claim_key(&record.state),
                    cut: false,
                },
            );
            items[0].handles.push(handle);
        }
        Batch {
            kind: BatchKind::Review,
            handles,
            items,
            prompt: String::new(),
            start_record: 0,
        }
    }

    fn reviews(records: &[StoredRecord]) -> BTreeMap<String, StoredRecord> {
        records
            .iter()
            .map(|record| (record.id.clone(), (*record).clone()))
            .collect()
    }

    #[test]
    fn review_answer_that_is_not_an_object_is_an_error() {
        let first = record("aaaaaaaaaa", "One", "global", Status::Unverified);
        let batch = batch(&[&first], &[]);

        assert!(parse_review("not json", &batch, &reviews(&[first])).is_err());
        assert!(parse_review("[1,2]", &batch, &reviews(&[])).is_err());
    }

    #[test]
    fn review_answer_drops_each_invalid_entry() {
        let a = record("aaaaaaaaaa", "A", "global", Status::Unverified);
        let a2 = record("bbbbbbbbbb", "A2", "global", Status::Unverified);
        let conflict = record("cccccccccc", "C", "global", Status::Conflict);
        let repo = record("dddddddddd", "D", "github.com/acme/api", Status::Unverified);
        let other = record(
            "eeeeeeeeee",
            "E",
            "github.com/acme/other",
            Status::Unverified,
        );
        let cut = record("ffffffffff", "F", "global", Status::Unverified);
        let mut handles = BTreeMap::new();
        let records = [&a, &a2, &conflict, &cut, &repo, &other];
        for (index, record) in records.iter().enumerate() {
            handles.insert(
                format!("r{}", index + 1),
                Base {
                    id: record.id.clone(),
                    key: super::super::claim_key(&record.state),
                    cut: record.id == cut.id,
                },
            );
        }
        let batch = Batch {
            kind: BatchKind::Review,
            handles,
            items: vec![
                BatchItem {
                    input: ItemInput::Record(a.id.clone()),
                    handles: vec![
                        "r1".to_string(),
                        "r2".to_string(),
                        "r3".to_string(),
                        "r4".to_string(),
                    ],
                },
                BatchItem {
                    input: ItemInput::Record(repo.id.clone()),
                    handles: vec!["r5".to_string(), "r6".to_string()],
                },
            ],
            prompt: String::new(),
            start_record: 0,
        };
        let all = reviews(&[a, a2, conflict, repo, other, cut]);
        let answer = json!({
            "merges": [
                {"records": ["r1", "r9"], "reason": "unknown"},
                {"records": ["r1", "r6"], "reason": "across items"},
                {"records": ["r1", "r3"], "reason": "conflict"},
                {"records": ["r1", "r4"], "reason": "cut"},
                {"records": ["r1"], "reason": "too few"},
                {"records": ["r1", "r2"], "reason": "valid merge"}
            ],
            "contradictions": [
                {"records": ["r1", "r9"], "reason": "unknown"},
                {"records": ["r1", "r6"], "reason": "across items"},
                {"records": ["r1", "r3"], "reason": "conflict"},
                {"records": ["r1", "r2"], "reason": "valid contradiction"}
            ],
            "durable": [
                {"from": ["r1", "r6"], "kind": "fact", "title": "T", "body": "B", "reason": "across scopes"},
                {"from": ["r1"], "kind": "fact", "title": "", "body": "B", "reason": "bad title"},
                {"from": ["r1"], "kind": "fact", "title": "Durable", "body": "B", "status": "confirmed", "reason": "valid"}
            ],
            "trivial": [
                {"record": "r2", "reason": "candidate"},
                {"record": "r4", "reason": "cut"},
                {"record": "r5", "reason": "valid"}
            ],
            "checks": [
                {"record": "r1", "terms": ["port"], "paths": [], "reason": "global record"},
                {"record": "r5", "terms": ["port"], "paths": ["../x"], "reason": "bad path"},
                {"record": "r5", "terms": ["x"], "paths": [], "reason": "short term"},
                {"record": "r5", "terms": ["port"], "paths": ["src"], "reason": "valid"}
            ]
        })
        .to_string();

        let (proposals, invalid) = parse_review(&answer, &batch, &all).unwrap();

        assert_eq!(invalid.len(), 15, "{invalid:?}");
        assert_eq!(proposals.len(), 5, "{proposals:?}");
        assert!(proposals.iter().any(|p| matches!(p.op, Op::Merge { .. })));
        assert!(
            proposals
                .iter()
                .any(|p| matches!(p.op, Op::Contradiction { .. }))
        );
        assert!(proposals.iter().any(|p| matches!(p.op, Op::Durable { .. })));
        assert!(proposals.iter().any(|p| matches!(p.op, Op::Trivial { .. })));
        assert!(proposals.iter().any(|p| matches!(p.op, Op::Check { .. })));
    }

    #[test]
    fn expand_limits_searches() {
        let batch = Batch {
            kind: BatchKind::Expand,
            handles: BTreeMap::new(),
            items: vec![BatchItem {
                input: ItemInput::Query(3),
                handles: vec!["q1".to_string()],
            }],
            prompt: String::new(),
            start_record: 0,
        };
        let answer = json!({"queries": [
            {"query": "q1", "searches": ["one", "two", "three", "four", "five", "six"]},
            {"query": "q9", "searches": ["unknown"]}
        ]})
        .to_string();

        let expanded = parse_expand(&answer, &batch).unwrap();

        assert_eq!(expanded.len(), 1);
        assert_eq!(expanded[0].0, 3);
        assert_eq!(expanded[0].1.len(), MAX_PHRASINGS);
    }

    #[test]
    fn answer_must_name_one_of_the_query_candidates() {
        let candidate = record("aaaaaaaaaa", "Answer", "global", Status::Unverified);
        let mut handles = BTreeMap::new();
        handles.insert(
            "r1".to_string(),
            Base {
                id: candidate.id.clone(),
                key: super::super::claim_key(&candidate.state),
                cut: false,
            },
        );
        let batch = Batch {
            kind: BatchKind::Answer,
            handles,
            items: vec![BatchItem {
                input: ItemInput::Query(0),
                handles: vec!["q1".to_string(), "r1".to_string()],
            }],
            prompt: String::new(),
            start_record: 0,
        };
        let good =
            json!({"answers": [{"query": "q1", "record": "r1", "reason": "fits"}]}).to_string();
        let outside =
            json!({"answers": [{"query": "q1", "record": "r9", "reason": "fits"}]}).to_string();
        let none =
            json!({"answers": [{"query": "q1", "record": null, "reason": "none"}]}).to_string();

        assert_eq!(parse_answer(&good, &batch).unwrap().len(), 1);
        assert!(parse_answer(&good, &batch).unwrap()[0].1.is_some());
        assert!(parse_answer(&outside, &batch).unwrap().is_empty());
        assert!(parse_answer(&none, &batch).unwrap()[0].1.is_none());
    }

    #[test]
    fn a_query_given_two_decisions_is_a_gap() {
        let one = record("aaaaaaaaaa", "One", "global", Status::Unverified);
        let two = record("bbbbbbbbbb", "Two", "global", Status::Unverified);
        let mut handles = BTreeMap::new();
        for (handle, record) in [("r1", &one), ("r2", &two)] {
            handles.insert(
                handle.to_string(),
                Base {
                    id: record.id.clone(),
                    key: super::super::claim_key(&record.state),
                    cut: false,
                },
            );
        }
        let batch = Batch {
            kind: BatchKind::Answer,
            handles,
            items: vec![BatchItem {
                input: ItemInput::Query(0),
                handles: vec!["q1".to_string(), "r1".to_string(), "r2".to_string()],
            }],
            prompt: String::new(),
            start_record: 0,
        };
        let decision = |record: Value| json!({"query": "q1", "record": record, "reason": "r"});
        let cases = [
            (vec![json!("r1"), json!("r2")], None),
            (vec![json!("r1"), Value::Null], None),
            (vec![Value::Null, json!("r1")], None),
            (vec![json!("r1"), json!("r1")], Some(one.id.clone())),
            (vec![Value::Null, Value::Null], None),
        ];
        for (records, expected) in cases {
            let entries: Vec<Value> = records.iter().cloned().map(decision).collect();
            let text = json!({"answers": entries}).to_string();

            let answers = parse_answer(&text, &batch).unwrap();

            assert_eq!(answers.len(), 1, "{records:?}");
            assert_eq!(
                answers[0].1.as_ref().map(|base| base.id.clone()),
                expected,
                "{records:?}"
            );
        }
    }

    #[test]
    fn verify_quotes_must_appear_in_the_evidence() {
        let evidence = Evidence {
            repo: "github.com/acme/api".to_string(),
            commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
            committed_at: at("2026-12-01T00:00:00Z"),
            files: vec![EvidenceFile {
                path: "config.toml".to_string(),
                kind: "file".to_string(),
                lines: vec![(1, "port =  7878".to_string())],
                entries: Vec::new(),
            }],
            matches: vec![EvidenceMatch {
                path: "config.toml".to_string(),
                line: 1,
                text: "port = 7878".to_string(),
            }],
            truncated: false,
        };
        let verdict = parse_verify(
            &json!({"result": "supported", "quotes": [
                {"path": "config.toml", "line": 1, "text": "port = 7878"},
                {"path": "config.toml", "line": 1, "text": "port = 9999"},
                {"path": "other.toml", "line": 1, "text": "port = 7878"}
            ], "reason": "same"})
            .to_string(),
        )
        .unwrap();

        let kept = check_quotes(&verdict, &evidence);

        assert_eq!(kept.quotes.len(), 1);
        assert_eq!(kept.result, VerdictResult::Supported);

        let wrong = parse_verify(
            &json!({"result": "supported", "quotes": [
                {"path": "config.toml", "line": 1, "text": "port = 9999"}
            ], "reason": "wrong"})
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            check_quotes(&wrong, &evidence).result,
            VerdictResult::Unknown
        );
    }

    #[test]
    fn verify_without_a_reason_changes_nothing() {
        let quote = json!({"path": "config.toml", "line": 1, "text": "port = 7878"});
        for result in ["supported", "contradicted"] {
            let missing =
                parse_verify(&json!({"result": result, "quotes": [quote]}).to_string()).unwrap();
            assert_eq!(
                missing.result,
                VerdictResult::Unknown,
                "a {result} verdict without a reason can change a record"
            );

            let blank = parse_verify(
                &json!({"result": result, "quotes": [quote], "reason": "   "}).to_string(),
            )
            .unwrap();
            assert_eq!(blank.result, VerdictResult::Unknown);
        }
        let unknown =
            parse_verify(&json!({"result": "unknown", "quotes": [quote]}).to_string()).unwrap();
        assert_eq!(unknown.result, VerdictResult::Unknown);
    }

    #[test]
    fn durable_entry_ignores_a_status_field() {
        let first = record("aaaaaaaaaa", "One", "global", Status::Unverified);
        let batch = batch(&[&first], &[]);
        let answer = json!({"durable": [{
            "from": ["r1"], "kind": "fact", "title": "Two", "body": "B",
            "status": "confirmed", "reason": "derived"
        }]})
        .to_string();

        let (proposals, invalid) = parse_review(&answer, &batch, &reviews(&[first])).unwrap();

        assert!(invalid.is_empty(), "{invalid:?}");
        let Op::Durable { content, .. } = &proposals[0].op else {
            panic!("not durable");
        };
        assert_eq!(content.title, "Two");
    }

    #[test]
    fn durable_citing_one_record_under_two_handles_is_invalid() {
        let a = record("aaaaaaaaaa", "A", "global", Status::Unverified);
        let b = record("bbbbbbbbbb", "B", "global", Status::Unverified);
        let mut handles = BTreeMap::new();
        for (handle, record) in [("r1", &a), ("r2", &b), ("r3", &a)] {
            handles.insert(
                handle.to_string(),
                Base {
                    id: record.id.clone(),
                    key: super::super::claim_key(&record.state),
                    cut: false,
                },
            );
        }
        let batch = Batch {
            kind: BatchKind::Review,
            handles,
            items: vec![
                BatchItem {
                    input: ItemInput::Record(a.id.clone()),
                    handles: vec!["r1".to_string()],
                },
                BatchItem {
                    input: ItemInput::Record(b.id.clone()),
                    handles: vec!["r2".to_string(), "r3".to_string()],
                },
            ],
            prompt: String::new(),
            start_record: 0,
        };
        let answer = json!({"durable": [
            {"from": ["r1", "r3"], "kind": "fact", "title": "Twice", "body": "B", "reason": "same record"},
            {"from": ["r1", "r2"], "kind": "fact", "title": "Both", "body": "B", "reason": "valid"}
        ]})
        .to_string();

        let (proposals, invalid) = parse_review(&answer, &batch, &reviews(&[a, b])).unwrap();

        assert_eq!(invalid.len(), 1, "{invalid:?}");
        assert_eq!(proposals.len(), 1, "{proposals:?}");
        let Op::Durable { content, from } = &proposals[0].op else {
            panic!("not durable");
        };
        assert_eq!(content.title, "Both");
        assert_eq!(from.len(), 2);
    }

    #[test]
    fn a_check_may_name_a_cut_record_but_trivial_may_not() {
        let long = record(
            "aaaaaaaaaa",
            "Long",
            "github.com/acme/api",
            Status::Unverified,
        );
        let mut handles = BTreeMap::new();
        handles.insert(
            "r1".to_string(),
            Base {
                id: long.id.clone(),
                key: super::super::claim_key(&long.state),
                cut: true,
            },
        );
        let batch = Batch {
            kind: BatchKind::Review,
            handles,
            items: vec![BatchItem {
                input: ItemInput::Record(long.id.clone()),
                handles: vec!["r1".to_string()],
            }],
            prompt: String::new(),
            start_record: 0,
        };
        let all = reviews(&[long]);
        let answer = json!({
            "trivial": [{"record": "r1", "reason": "looks trivial"}],
            "checks": [{"record": "r1", "terms": ["7878"], "paths": ["config.toml"], "reason": "a config claim"}]
        })
        .to_string();

        let (proposals, invalid) = parse_review(&answer, &batch, &all).unwrap();

        assert_eq!(proposals.len(), 1, "{invalid:?}");
        assert!(matches!(proposals[0].op, Op::Check { .. }));
        assert_eq!(invalid.len(), 1);
        assert!(invalid[0].starts_with("trivial:"));
    }
}
