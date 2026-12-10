pub mod agy;
pub mod claude;
pub mod codex;
pub mod jsonl;
pub mod omp;
pub mod opencode;
pub mod privacy;
pub mod progress;
pub mod scope;
pub mod state;
pub mod touched;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use jiff::{Timestamp, Unit};
use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::api::{
    CollectRunReport, HarnessRunReport, RunResult, SessionUpload, SkipCounts, UnknownFormatSession,
};
use crate::client::{Client, ClientError};
use crate::config::{CollectConfig, LocalPaths};
use crate::model::{self, Author, Harness, Turn};

use self::privacy::{PrivateScan, clean_turn};
use self::progress::Progress;
use self::scope::{
    Identities, IncludeWalk, MAX_WALK_DIRS, RepoFinder, ScopeRules, SkipReason, ancestors,
    repos_under,
};
use self::state::{CollectState, Position, RunLock};
use self::touched::Touched;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHeader {
    pub harness: Harness,
    pub native_id: String,
    pub parent: Option<String>,
    pub cwd: String,
    pub started_at: Timestamp,
    pub version: Option<String>,
    pub repo_hint: Option<String>,
    pub child: bool,
}

pub const IN_MEMORY_LINE: u64 = 8 * 1024 * 1024;
pub const READ_CHUNK_TURNS: usize = 2000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceRef {
    File(PathBuf),
    OpenCode { db: PathBuf, session: String },
}

#[derive(Clone, Debug)]
pub struct Found {
    pub header: SessionHeader,
    pub source: SourceRef,
    pub end: i64,
}

#[derive(Clone, Debug)]
pub struct Discovery {
    pub installed: bool,
    pub found: Vec<Found>,
    pub unknown: Vec<UnknownFormatSession>,
    pub unknown_headers: Vec<SessionHeader>,
    pub error: Option<String>,
}

impl Discovery {
    pub(crate) fn new(installed: bool) -> Discovery {
        Discovery {
            installed,
            found: Vec::new(),
            unknown: Vec::new(),
            unknown_headers: Vec::new(),
            error: None,
        }
    }

    /// Every session found so far, unknown-format ones included.
    pub fn sessions(&self) -> usize {
        self.found.len() + self.unknown.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRecord {
    pub end: i64,
    pub message: String,
    pub turns: Vec<Turn>,
    /// Tool calls whose input named path candidates, with the turn index of the
    /// call's own tool turn.
    pub calls: Vec<ToolCall>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCall {
    pub turn: usize,
    pub candidates: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnsRead {
    pub records: Vec<SourceRecord>,
    pub end: i64,
    pub malformed: i64,
    pub unknown_version: Option<String>,
    pub more: bool,
}

/// A content list that a harness stores either as one string or as an array of
/// blocks. Parsed by hand so an untagged enum never buffers a whole message.
#[derive(Debug, Default)]
pub struct ContentValue {
    pub text: Option<String>,
    pub blocks: Vec<ContentBlock>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ContentBlock {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub text: Option<String>,
    pub name: Option<String>,
    pub input: Option<serde_json::Value>,
    pub arguments: Option<serde_json::Value>,
    pub content: Option<ContentValue>,
    pub output: Option<ContentValue>,
}

impl<'de> Deserialize<'de> for ContentValue {
    fn deserialize<D>(deserializer: D) -> Result<ContentValue, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ContentVisitor;

        impl<'de> Visitor<'de> for ContentVisitor {
            type Value = ContentValue;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a string or an array of content blocks")
            }

            fn visit_str<E>(self, value: &str) -> Result<ContentValue, E>
            where
                E: de::Error,
            {
                Ok(ContentValue {
                    text: Some(value.to_string()),
                    blocks: Vec::new(),
                })
            }

            fn visit_string<E>(self, value: String) -> Result<ContentValue, E>
            where
                E: de::Error,
            {
                Ok(ContentValue {
                    text: Some(value),
                    blocks: Vec::new(),
                })
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<ContentValue, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut blocks = Vec::new();
                while let Some(block) = sequence.next_element::<ContentBlock>()? {
                    blocks.push(block);
                }

                Ok(ContentValue { text: None, blocks })
            }
        }

        deserializer.deserialize_any(ContentVisitor)
    }
}

pub(crate) fn parse_timestamp(text: &str) -> Option<jiff::Timestamp> {
    text.parse::<jiff::Timestamp>()
        .ok()?
        .round(Unit::Second)
        .ok()
}

pub(crate) fn timestamp_from_millis(millis: i64) -> Option<jiff::Timestamp> {
    jiff::Timestamp::from_millisecond(millis)
        .ok()?
        .round(Unit::Second)
        .ok()
}

pub(crate) fn major_version(version: &str) -> Option<i64> {
    version.split('.').next()?.parse().ok()
}

pub(crate) fn content_text(content: &ContentValue) -> Option<String> {
    if let Some(text) = &content.text {
        return Some(text.clone());
    }

    let parts: Vec<&str> = content
        .blocks
        .iter()
        .filter(|block| {
            matches!(
                block.kind.as_deref(),
                Some("text" | "input_text" | "output_text")
            )
        })
        .filter_map(|block| block.text.as_deref())
        .collect();
    if parts.is_empty() {
        return None;
    }

    Some(parts.join("\n"))
}

pub(crate) fn make_turn(
    author: Author,
    at: Option<jiff::Timestamp>,
    text: impl Into<String>,
) -> Option<Turn> {
    let text = text.into();
    if text.trim().is_empty() {
        return None;
    }

    Some(Turn { author, at, text })
}

pub fn tool_input_text(value: &serde_json::Value) -> String {
    let mut text = String::new();
    write_json_value(value, &mut text);

    text
}

fn write_json_value(value: &serde_json::Value, out: &mut String) {
    match value {
        serde_json::Value::String(text) => {
            out.push('"');
            out.push_str(text);
            out.push('"');
        }
        serde_json::Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_value(item, out);
            }
            out.push(']');
        }
        serde_json::Value::Object(map) => {
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push('"');
                out.push_str(key);
                out.push('"');
                out.push(':');
                write_json_value(item, out);
            }
            out.push('}');
        }
        other => out.push_str(&other.to_string()),
    }
}

pub(crate) fn tool_text(name: Option<&str>, input: Option<&serde_json::Value>) -> Option<String> {
    let name = name.unwrap_or_default();
    let input = match input {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(value) => tool_input_text(value),
        None => String::new(),
    };

    let text = match (name.is_empty(), input.is_empty()) {
        (true, true) => String::new(),
        (true, false) => input,
        (false, true) => name.to_string(),
        (false, false) => format!("{name} {input}"),
    };
    if text.is_empty() {
        return None;
    }

    Some(text)
}

const MAX_BATCH_TURNS: usize = 500;
const MAX_BATCH_BYTES: usize = 1024 * 1024;
const MAX_REPORT_ERRORS: usize = 10;
const MAX_REPORT_SAMPLES: usize = 20;
const MAX_REPORT_ERROR_BYTES: usize = 500;

pub struct RunOptions {
    pub history: bool,
    pub dry_run: bool,
}

pub struct RunSummary {
    pub harnesses: Vec<HarnessRunReport>,
    pub skipped: SkipCounts,
    pub unknown_format_sessions: Vec<UnknownFormatSession>,
    pub would_collect: Vec<(Harness, Option<String>, i64)>,
    pub uploaded_sessions: i64,
    pub uploaded_turns: i64,
    pub refused: Vec<String>,
    pub aborted: Option<String>,
}

/// One record of a read whose turns are numbered from the session's start.
#[derive(Clone, Debug)]
pub struct AckRecord {
    pub end: i64,
    pub message: String,
    pub turns: i64,
    pub carry: PrivateScan,
}

#[derive(Clone, Debug)]
struct NumberedTurn {
    seq: i64,
    turn: Turn,
}

pub fn next_quarter_hour(timestamp: jiff::Timestamp) -> jiff::Timestamp {
    jiff::Timestamp::from_second((timestamp.as_second().div_euclid(900) + 1) * 900)
        .expect("a quarter-hour boundary is a valid timestamp")
}

pub fn checkpoint(start: &Position, records: &[AckRecord], read_end: i64, acked: i64) -> Position {
    let mut offset = start.offset;
    let mut covered = 0;
    let mut carry = start.carry.clone();
    let mut all_covered = true;
    for record in records {
        if covered + record.turns > acked {
            all_covered = false;

            break;
        }
        covered += record.turns;
        offset = record.end;
        carry = if record.carry.depth > 0 || record.carry.in_key {
            Some(self::state::Carry {
                message: record.message.clone(),
                depth: record.carry.depth,
                in_key: record.carry.in_key,
            })
        } else {
            None
        };
    }
    // Every turn of the read is covered, so the offset moves past the records
    // and past whatever the read skipped (malformed or ignored records).
    if all_covered {
        offset = read_end;
    }

    Position {
        offset,
        turns: start.turns + covered,
        carry,
    }
}

pub fn run_report(
    summary: &RunSummary,
    started_at: jiff::Timestamp,
    finished_at: jiff::Timestamp,
    history: bool,
    setup_at: Option<jiff::Timestamp>,
) -> CollectRunReport {
    let mut errors = Vec::new();
    if let Some(aborted) = &summary.aborted {
        errors.push(aborted.clone());
    }
    errors.extend(summary.refused.iter().cloned());
    for harness in &summary.harnesses {
        if let Some(error) = &harness.error {
            errors.push(format!("{}: {error}", harness.harness.as_str()));
        }
    }
    errors.truncate(MAX_REPORT_ERRORS);
    let errors = errors
        .into_iter()
        .map(|error| truncate_bytes(&error, MAX_REPORT_ERROR_BYTES))
        .collect();
    let unknown_format_sessions = summary
        .unknown_format_sessions
        .iter()
        .take(MAX_REPORT_SAMPLES)
        .cloned()
        .collect();
    let partial = !summary.refused.is_empty()
        || summary
            .harnesses
            .iter()
            .any(|harness| harness.error.is_some());
    let result = if summary.aborted.is_some() {
        RunResult::Failed
    } else if partial {
        RunResult::Partial
    } else {
        RunResult::Ok
    };

    CollectRunReport {
        started_at,
        finished_at,
        history,
        result,
        harnesses: summary.harnesses.clone(),
        skipped: summary.skipped,
        unknown_format_sessions,
        errors,
        next_run_at: setup_at.map(|_| next_quarter_hour(finished_at)),
    }
}

fn truncate_bytes(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut cut = limit;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }

    text[..cut].to_string()
}

fn discover_harness(
    harness: Harness,
    paths: &LocalPaths,
    state: &mut CollectState,
    on_session: &mut dyn FnMut(usize),
) -> Discovery {
    match harness {
        Harness::Claude => claude::discover(&paths.claude_projects, state, on_session),
        Harness::Codex => codex::discover(&paths.codex_sessions, state, on_session),
        Harness::Omp => omp::discover(&paths.omp_sessions, state, on_session),
        Harness::Opencode => opencode::discover(&paths.opencode_db, on_session),
        Harness::Agy => agy::discover(&paths.agy_root, state, on_session),
    }
}

fn read_harness(
    harness: Harness,
    source: &SourceRef,
    from: i64,
    child: bool,
) -> Result<TurnsRead, String> {
    match harness {
        Harness::Claude => claude::read_turns(source, from, child),
        Harness::Codex => codex::read_turns(source, from, child),
        Harness::Omp => omp::read_turns(source, from, child),
        Harness::Opencode => opencode::read_turns(source, from, child),
        Harness::Agy => agy::read_turns(source, from, child),
    }
}

fn client_message(client: &Client, error: ClientError) -> String {
    crate::cli::client_failure(error, client.base_url()).message
}

fn scan_line(harness: Harness, count: usize) -> String {
    format!("scanning {}: {count} sessions", harness.as_str())
}

const LOOKING_LINE: &str = "looking for repositories under include roots";

fn upload_line(done: usize, total: usize, turns: i64) -> String {
    format!("uploading {done}/{total} sessions, {turns} turns")
}

#[derive(Clone, Debug)]
struct RecordCalls {
    end: i64,
    calls: Vec<CleanedCall>,
}

#[derive(Clone, Debug)]
struct CleanedCall {
    candidates: Vec<String>,
    unchanged: bool,
}

fn clean_records(
    read: &TurnsRead,
    start: &Position,
) -> (Vec<AckRecord>, Vec<NumberedTurn>, Vec<RecordCalls>) {
    let mut scan = PrivateScan::default();
    let mut scan_message: Option<String> = None;
    if let Some(carry) = &start.carry
        && read.records.first().map(|record| record.message.as_str())
            == Some(carry.message.as_str())
    {
        scan = PrivateScan {
            depth: carry.depth,
            in_key: carry.in_key,
        };
        scan_message = Some(carry.message.clone());
    }

    let mut records = Vec::new();
    let mut numbered = Vec::new();
    let mut calls_per_record = Vec::new();
    let mut next_number = start.turns;
    for record in &read.records {
        if scan_message.as_deref() != Some(record.message.as_str()) {
            scan = PrivateScan::default();
            scan_message = Some(record.message.clone());
        }
        let mut count = 0;
        let mut cleaned_calls = Vec::new();
        for (index, turn) in record.turns.iter().enumerate() {
            let raw = turn.text.clone();
            let pieces = clean_turn(&mut scan, turn.clone());
            let cleaned: String = pieces.iter().map(|piece| piece.text.as_str()).collect();
            let unchanged = cleaned == raw;
            for piece in pieces {
                numbered.push(NumberedTurn {
                    seq: next_number,
                    turn: piece,
                });
                next_number += 1;
                count += 1;
            }
            for call in record.calls.iter().filter(|call| call.turn == index) {
                cleaned_calls.push(CleanedCall {
                    candidates: call.candidates.clone(),
                    unchanged,
                });
            }
        }
        calls_per_record.push(RecordCalls {
            end: record.end,
            calls: cleaned_calls,
        });
        records.push(AckRecord {
            end: record.end,
            message: record.message.clone(),
            turns: count,
            carry: scan,
        });
    }

    (records, numbered, calls_per_record)
}

fn count_source(
    harness: Harness,
    found: &Found,
    touched: &mut Touched,
    finder: &mut RepoFinder,
    home: &Path,
) -> Result<bool, String> {
    let mut changed = false;
    loop {
        let start = touched.position.clone();
        let read = read_harness(harness, &found.source, start.offset, found.header.child)?;
        let (records, numbered, calls) = clean_records(&read, &start);
        for record in &calls {
            let _ = record.end;
            for call in &record.calls {
                if !call.unchanged {
                    continue;
                }
                let mut identities = Vec::new();
                for candidate in &call.candidates {
                    let path = touched::resolve(candidate, Path::new(&found.header.cwd), home);
                    if let Some(identity) = finder.identity(&path) {
                        identities.push(identity);
                    }
                }
                changed |= touched.add_call(&identities);
            }
        }
        let next = checkpoint(&start, &records, read.end, numbered.len() as i64);
        changed |= next.offset != start.offset;
        touched.position = next.clone();
        if read.unknown_version.is_some() || !read.more || next.offset == start.offset {
            break;
        }
    }

    Ok(changed)
}

pub fn run(
    options: &RunOptions,
    paths: &LocalPaths,
    config: &CollectConfig,
    client: Option<&Client>,
    now: jiff::Timestamp,
    mut progress: Progress,
) -> Result<RunSummary, String> {
    let _lock = if options.dry_run {
        None
    } else {
        Some(RunLock::acquire(&paths.state_dir)?)
    };
    let mut state = CollectState::open(&paths.state_dir.join("collect.db"))?;
    let setup_at = state.setup_at();
    if !options.history && setup_at.is_none() {
        return Err(
            "ck setup has not run on this machine; run ck setup, or ck collect --history to collect older sessions"
                .to_string(),
        );
    }

    let rules = ScopeRules::new(paths, config);
    let key = rules.rules_key();
    let mut finder = RepoFinder::new(&rules);
    let mut harness_runs = Vec::new();
    for harness in Harness::ALL {
        if !config.harnesses.contains(&harness) {
            continue;
        }
        progress.phase(&scan_line(harness, 0));
        let discovery = discover_harness(harness, paths, &mut state, &mut |count| {
            progress.update(&scan_line(harness, count));
        });
        harness_runs.push((
            HarnessRunReport {
                harness,
                installed: discovery.installed,
                sessions: 0,
                turns: 0,
                malformed: 0,
                unknown_format: discovery.unknown.len() as i64,
                error: discovery.error.clone(),
            },
            discovery,
        ));
    }

    let mut header_store: Vec<SessionHeader> = Vec::new();
    for (_, discovery) in &harness_runs {
        for found in &discovery.found {
            header_store.push(found.header.clone());
        }
        for header in &discovery.unknown_headers {
            header_store.push(header.clone());
        }
    }
    let parent_map: HashMap<(Harness, String), &SessionHeader> = header_store
        .iter()
        .map(|header| ((header.harness, header.native_id.clone()), header))
        .collect();

    let identities = RefCell::new(Identities::new());
    let identity_of =
        |header: &SessionHeader| identities.borrow_mut().identity(header, &rules.include);
    let empty_walk = BTreeSet::new();
    let mut include_walk = IncludeWalk::default();
    let mut candidates: Vec<(Harness, Found, Option<String>, Position)> = Vec::new();
    let mut skipped = SkipCounts::default();
    let mut refused: Vec<String> = Vec::new();

    for run in &mut harness_runs {
        let harness = run.0.harness;
        let found_sessions = std::mem::take(&mut run.1.found);
        for found in found_sessions {
            let chain = match ancestors(&found.header, &parent_map) {
                Ok(chain) => chain,
                Err(_) => {
                    skipped.unresolved_parent += 1;

                    continue;
                }
            };
            let root = chain.last().copied().unwrap_or(&found.header);
            let tracked = state.position(harness, &found.header.native_id).is_some()
                || state.position(harness, &root.native_id).is_some();
            let mut decision = rules.decide(
                &found.header,
                &chain,
                &identity_of,
                &empty_walk,
                tracked,
                options.history,
                setup_at,
            );
            if decision == Err(SkipReason::OutsideInclude)
                && let Some(repos) = include_walk.repos(
                    &config.include,
                    |roots| {
                        progress.phase(LOOKING_LINE);
                        repos_under(roots, MAX_WALK_DIRS)
                    },
                    &mut refused,
                )
            {
                decision = rules.decide(
                    &found.header,
                    &chain,
                    &identity_of,
                    repos,
                    tracked,
                    options.history,
                    setup_at,
                );
            }
            match decision {
                Ok(()) => {}
                Err(SkipReason::OwnJob) => {
                    skipped.own_job += 1;

                    continue;
                }
                Err(SkipReason::Excluded) => {
                    skipped.excluded += 1;

                    continue;
                }
                Err(SkipReason::OutsideInclude) => {
                    skipped.outside_include += 1;

                    continue;
                }
                Err(SkipReason::BeforeSetup) => {
                    skipped.before_setup += 1;

                    continue;
                }
                Err(SkipReason::UnresolvedParent) => {
                    skipped.unresolved_parent += 1;

                    continue;
                }
            }

            let saved = state.position(harness, &found.header.native_id);
            let start = match saved {
                None => Position::start(harness),
                Some(position) if found.end < position.offset => Position::start(harness),
                Some(position) if found.end != position.offset => position,
                Some(position)
                    if !state.touched_current(
                        harness,
                        &found.header.native_id,
                        &key,
                        found.end,
                    ) =>
                {
                    position
                }
                Some(_) => continue,
            };
            let identity = identity_of(&found.header);
            candidates.push((harness, found, identity, start));
        }
    }

    candidates.sort_by(|(left_harness, left, _, _), (right_harness, right, _, _)| {
        (left_harness, left.header.started_at, &left.header.native_id).cmp(&(
            right_harness,
            right.header.started_at,
            &right.header.native_id,
        ))
    });

    if options.dry_run {
        let mut groups: BTreeMap<(Harness, Option<String>), i64> = BTreeMap::new();
        for (harness, _, identity, _) in &candidates {
            *groups.entry((*harness, identity.clone())).or_insert(0) += 1;
        }

        progress.clear();

        return Ok(RunSummary {
            harnesses: harness_runs.into_iter().map(|(report, _)| report).collect(),
            skipped,
            unknown_format_sessions: Vec::new(),
            would_collect: groups
                .into_iter()
                .map(|((harness, identity), count)| (harness, identity, count))
                .collect(),
            uploaded_sessions: 0,
            uploaded_turns: 0,
            refused,
            aborted: None,
        });
    }

    let client = client.expect("a collection run has a client");
    let mut uploaded_sessions = 0;
    let mut uploaded_turns = 0;
    let mut aborted: Option<String> = None;
    let mut unknown_format_sessions: Vec<UnknownFormatSession> = harness_runs
        .iter()
        .flat_map(|(_, discovery)| discovery.unknown.iter().cloned())
        .collect();

    let total = candidates.len();
    let mut done = 0;
    if total > 0 {
        progress.phase(&upload_line(0, total, 0));
    }

    for (harness, found, identity, initial) in candidates {
        let harness_index = harness_runs
            .iter()
            .position(|(report, _)| report.harness == harness)
            .expect("a discovered harness");
        let mut start = initial;
        let mut known = start.turns;
        let mut gap_seen = false;
        let mut session_uploaded = false;
        let mut session_turns = 0;
        let mut session_malformed = 0;

        let mut touched = state
            .touched(harness, &found.header.native_id)
            .unwrap_or_else(|| Touched::start(harness, &key));
        if touched.rules_key != key || found.end < touched.position.offset {
            touched = Touched::start(harness, &key);
        }
        let counted = match count_source(harness, &found, &mut touched, &mut finder, &paths.home) {
            Ok(_) => match state.save_touched(harness, &found.header.native_id, &touched) {
                Ok(()) => true,
                Err(error) => {
                    aborted = Some(error);

                    false
                }
            },
            Err(error) => {
                refused.push(format!(
                    "{} {}: {error}",
                    harness.as_str(),
                    found.header.native_id
                ));

                false
            }
        };
        let list = touched.ranked(identity.as_deref(), |id| rules.excludes_identity(id));

        if counted {
            'read: loop {
                let read =
                    match read_harness(harness, &found.source, start.offset, found.header.child) {
                        Ok(read) => read,
                        Err(error) => {
                            refused.push(format!(
                                "{} {}: {error}",
                                harness.as_str(),
                                found.header.native_id
                            ));

                            break;
                        }
                    };
                session_malformed += read.malformed;
                let (records, numbered, _calls) = clean_records(&read, &start);
                session_turns += numbered.len() as i64;

                loop {
                    let mut batch: Vec<Turn> = Vec::new();
                    let mut first_turn = None;
                    let mut bytes = 0;
                    for turn in numbered.iter().filter(|turn| turn.seq >= known) {
                        if batch.len() == MAX_BATCH_TURNS {
                            break;
                        }
                        if !batch.is_empty() && bytes + turn.turn.text.len() > MAX_BATCH_BYTES {
                            break;
                        }
                        if first_turn.is_none() {
                            first_turn = Some(turn.seq);
                        }
                        bytes += turn.turn.text.len();
                        batch.push(turn.turn.clone());
                    }
                    let (first_turn, batch) = match first_turn {
                        Some(first_turn) => (first_turn, batch),
                        None => {
                            if touched.delivered || read.more {
                                break;
                            }

                            (known, Vec::new())
                        }
                    };
                    let upload = SessionUpload {
                        harness,
                        session: found.header.native_id.clone(),
                        parent: found.header.parent.clone(),
                        cwd: found.header.cwd.clone(),
                        repo: identity.clone(),
                        started_at: found.header.started_at,
                        first_turn,
                        turns: batch,
                        touched_repos: list.clone(),
                    };
                    match client.upload_session(&upload) {
                        Ok(response) => {
                            if response.turn_count < first_turn {
                                if gap_seen {
                                    refused.push(format!(
                                        "{} {}: the server lost turns again",
                                        harness.as_str(),
                                        found.header.native_id
                                    ));

                                    break 'read;
                                }
                                gap_seen = true;
                                known = response.turn_count;
                                start = Position::start(harness);

                                continue 'read;
                            }
                            known = response.turn_count;
                            if response.accepted > 0 {
                                session_uploaded = true;
                                uploaded_turns += response.accepted;
                            }
                            if !touched.delivered {
                                touched.delivered = true;
                                if let Err(error) =
                                    state.save_touched(harness, &found.header.native_id, &touched)
                                {
                                    aborted = Some(error);

                                    break 'read;
                                }
                            }
                            progress.update(&upload_line(done, total, uploaded_turns));
                            let next = checkpoint(&start, &records, read.end, known - start.turns);
                            if let Err(error) =
                                state.save_position(harness, &found.header.native_id, &next)
                            {
                                aborted = Some(error);

                                break 'read;
                            }
                        }
                        Err(ClientError::Rejected {
                            status: 400,
                            message,
                        }) => {
                            refused.push(format!(
                                "{} {}: {message}",
                                harness.as_str(),
                                found.header.native_id
                            ));

                            break 'read;
                        }
                        Err(error) => {
                            aborted = Some(client_message(client, error));

                            break 'read;
                        }
                    }
                }

                if let Some(version) = &read.unknown_version {
                    harness_runs[harness_index].0.unknown_format += 1;
                    unknown_format_sessions.push(UnknownFormatSession {
                        harness,
                        session: found.header.native_id.clone(),
                        version: Some(version.clone()),
                    });
                    let next = checkpoint(&start, &records, read.end, known - start.turns);
                    if let Err(error) = state.save_position(harness, &found.header.native_id, &next)
                    {
                        aborted = Some(error);
                    }

                    break;
                }

                let next = checkpoint(&start, &records, read.end, known - start.turns);
                if let Err(error) = state.save_position(harness, &found.header.native_id, &next) {
                    aborted = Some(error);

                    break;
                }
                if !read.more || next.offset == start.offset {
                    break;
                }
                start = next;
            }
        }

        if session_uploaded {
            uploaded_sessions += 1;
        }
        harness_runs[harness_index].0.sessions += 1;
        harness_runs[harness_index].0.turns += session_turns;
        harness_runs[harness_index].0.malformed += session_malformed;
        if aborted.is_none() {
            done += 1;
        }
        progress.update(&upload_line(done, total, uploaded_turns));
        if aborted.is_some() {
            break;
        }
    }

    if total > 0 {
        progress.end_phase();
    }
    progress.clear();

    let mut summary = RunSummary {
        harnesses: harness_runs.into_iter().map(|(report, _)| report).collect(),
        skipped,
        unknown_format_sessions,
        would_collect: Vec::new(),
        uploaded_sessions,
        uploaded_turns,
        refused,
        aborted,
    };
    let report = run_report(&summary, now, model::now(), options.history, setup_at);
    state.save_last_run(&report)?;
    if let Err(error) = client.report_collect_run(&report) {
        let message = client_message(client, error);
        state.mark_undelivered(&message)?;
        // The report is built; the delivery failure is told through `aborted`,
        // so the caller still prints the summary before the error (C10).
        let failure = format!("cannot report the run to the server: {message}");
        summary.aborted = Some(match summary.aborted.take() {
            Some(aborted) => format!("{aborted}; {failure}"),
            None => failure,
        });

        return Ok(summary);
    }
    state.mark_delivered()?;

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn next_quarter_hour_steps_to_the_next_boundary() {
        let boundary = |text: &str| next_quarter_hour(text.parse().unwrap()).to_string();

        assert_eq!(boundary("2026-12-01T15:00:00Z"), "2026-12-01T15:15:00Z");
        assert_eq!(boundary("2026-12-01T15:14:59Z"), "2026-12-01T15:15:00Z");
        assert_eq!(boundary("2026-12-01T10:21:00Z"), "2026-12-01T10:30:00Z");
    }

    #[test]
    fn checkpoint_moves_only_past_fully_acknowledged_records() {
        let start = Position {
            offset: 0,
            turns: 0,
            carry: None,
        };
        let scan = |depth: u32| PrivateScan {
            depth,
            in_key: false,
        };
        let records = [
            AckRecord {
                end: 10,
                message: "m1".to_string(),
                turns: 2,
                carry: scan(0),
            },
            AckRecord {
                end: 20,
                message: "m2".to_string(),
                turns: 0,
                carry: scan(1),
            },
            AckRecord {
                end: 30,
                message: "m3".to_string(),
                turns: 3,
                carry: scan(0),
            },
        ];

        let unacked = checkpoint(&start, &records, 30, 1);
        assert_eq!(unacked, start);

        let two = checkpoint(&start, &records, 30, 2);
        assert_eq!(two.offset, 20);
        assert_eq!(two.turns, 2);
        assert_eq!(
            two.carry.as_ref().map(|carry| carry.message.as_str()),
            Some("m2")
        );

        let four = checkpoint(&start, &records, 30, 4);
        assert_eq!(four.offset, 20);
        assert_eq!(four.turns, 2);

        let all = checkpoint(&start, &records, 35, 5);
        assert_eq!(all.offset, 35);
        assert_eq!(all.turns, 5);
        assert_eq!(all.carry, None);

        // A read of only skipped records (malformed or ignored) still moves on.
        let skipped_only = checkpoint(&start, &[], 42, 0);
        assert_eq!(skipped_only.offset, 42);
        assert_eq!(skipped_only.turns, 0);
    }

    #[test]
    fn run_report_caps_samples_and_error_lengths() {
        let ts = "2026-12-01T10:00:00Z".parse().unwrap();
        let long = "é".repeat(600);
        let summary = RunSummary {
            harnesses: vec![HarnessRunReport {
                harness: Harness::Omp,
                installed: true,
                sessions: 0,
                turns: 0,
                malformed: 0,
                unknown_format: 25,
                error: None,
            }],
            skipped: SkipCounts::default(),
            unknown_format_sessions: (0..25)
                .map(|index| UnknownFormatSession {
                    harness: Harness::Omp,
                    session: format!("s{index}"),
                    version: Some("4".to_string()),
                })
                .collect(),
            would_collect: Vec::new(),
            uploaded_sessions: 0,
            uploaded_turns: 0,
            refused: (0..12).map(|_| long.clone()).collect(),
            aborted: None,
        };

        let report = run_report(&summary, ts, ts, false, Some(ts));

        assert_eq!(report.unknown_format_sessions.len(), 20);
        assert_eq!(report.harnesses[0].unknown_format, 25);
        assert_eq!(report.errors.len(), 10);
        for error in &report.errors {
            assert!(error.len() <= 500, "{}", error.len());
            assert!(error.is_char_boundary(error.len()));
        }
    }

    #[test]
    fn tool_input_text_writes_strings_unescaped() {
        let value = json!({
            "header": "Authorization:\tBearer\tabcdefgh12345678",
            "cmd": "say \"hi\"\nnext",
            "n": 3,
            "ok": true,
            "list": ["a\tb", null]
        });

        assert_eq!(
            tool_input_text(&value),
            "{\"cmd\":\"say \"hi\"\nnext\",\"header\":\"Authorization:\tBearer\tabcdefgh12345678\",\"list\":[\"a\tb\",null],\"n\":3,\"ok\":true}"
        );
    }
    #[test]
    fn calls_count_only_when_cleaning_left_them_unchanged() {
        use crate::model::Author;

        let start = Position {
            offset: 0,
            turns: 0,
            carry: None,
        };
        let turn = |author: Author, text: &str| crate::model::Turn {
            author,
            at: None,
            text: text.to_string(),
        };
        let record = |end: i64, message: &str, text: &str, candidates: Vec<&str>| SourceRecord {
            end,
            message: message.to_string(),
            turns: vec![turn(Author::Tool, text)],
            calls: if candidates.is_empty() {
                Vec::new()
            } else {
                vec![ToolCall {
                    turn: 0,
                    candidates: candidates.iter().map(|value| value.to_string()).collect(),
                }]
            },
        };
        let read = TurnsRead {
            records: vec![
                record(10, "m0", "Bash {\"command\":\"ls /abs/x\"}", vec!["/abs/x"]),
                record(20, "m1", "before <private>alpha", Vec::new()),
                record(30, "m1", "Read {\"file_path\":\"/abs/p\"}", vec!["/abs/p"]),
                record(
                    40,
                    "m2",
                    "Read {\"api_token\":\"ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}",
                    vec!["/abs/k"],
                ),
            ],
            end: 40,
            malformed: 0,
            unknown_version: None,
            more: false,
        };

        let (_, _, calls) = clean_records(&read, &start);
        let flattened: Vec<(Vec<String>, bool)> = calls
            .iter()
            .flat_map(|record| record.calls.iter())
            .map(|call| (call.candidates.clone(), call.unchanged))
            .collect();

        assert_eq!(
            flattened,
            vec![
                (vec!["/abs/x".to_string()], true),
                (vec!["/abs/p".to_string()], false),
                (vec!["/abs/k".to_string()], false),
            ]
        );
    }
}
