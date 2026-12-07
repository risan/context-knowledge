use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;

use crate::extract::{Decision, Finding, Retarget, Target};
use crate::model::{CONFLICTS_WITH, Quote, RecordState, SUPERSEDES, Source, Status};
use crate::store::StoredRecord;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RecordRef {
    Existing(String),
    Created(usize),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeStats {
    pub new: i64,
    pub evidence: i64,
    pub superseded: i64,
    pub conflict: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergePlan {
    pub creates: Vec<RecordState>,
    /// Record id to its base version and final state.
    pub updates: BTreeMap<String, (i64, RecordState)>,
    pub finding_records: Vec<Option<RecordRef>>,
    pub links: Vec<(RecordRef, String, RecordRef)>,
    pub redo: BTreeMap<usize, Retarget>,
    pub stats: MergeStats,
}

pub fn finding_time(finding: &Finding) -> Option<Timestamp> {
    let mut latest = None;
    for quote in &finding.quotes {
        let at = quote.at?;
        latest = Some(match latest {
            Some(current) => Timestamp::max(current, at),
            None => at,
        });
    }

    latest
}

pub fn evidence_time(state: &RecordState) -> Option<Timestamp> {
    if state.sources.is_empty() {
        return None;
    }

    let mut latest = None;
    for source in &state.sources {
        let at = match source {
            Source::Session { quotes, .. } => {
                let mut newest = None;
                for quote in quotes {
                    let at = quote.at?;
                    newest = Some(match newest {
                        Some(current) => Timestamp::max(current, at),
                        None => at,
                    });
                }
                match newest {
                    Some(newest) => newest,
                    None => continue,
                }
            }
            Source::Owner { added_at, .. }
            | Source::Client { added_at, .. }
            | Source::RepoCheck { added_at, .. } => *added_at,
        };
        latest = Some(match latest {
            Some(current) => Timestamp::max(current, at),
            None => at,
        });
    }

    latest
}

pub fn trust_rank(status: Status) -> u8 {
    match status {
        Status::Confirmed => 1,
        _ => 0,
    }
}

pub fn same_quote(a: &Quote, b: &Quote) -> bool {
    a.author == b.author && a.at == b.at && a.text == b.text
}

fn new_state(
    finding: &Finding,
    status: Status,
    session: (&str, &str),
    now: Timestamp,
) -> RecordState {
    RecordState {
        content: finding.content.clone(),
        status,
        sources: vec![Source::Session {
            harness: session.0.to_string(),
            session: session.1.to_string(),
            quotes: finding.quotes.clone(),
            added_at: now,
        }],
        links: Vec::new(),
    }
}

fn merge_aliases(state: &mut RecordState, aliases: &[String]) {
    for alias in aliases {
        if state.content.aliases.len() >= 50 {
            break;
        }
        let key = crate::model::normalize_key(alias);
        if !state
            .content
            .aliases
            .iter()
            .any(|existing| crate::model::normalize_key(existing) == key)
        {
            state.content.aliases.push(alias.clone());
        }
    }
}

fn add_evidence(state: &mut RecordState, finding: &Finding, session: (&str, &str), now: Timestamp) {
    let existing = state.sources.iter_mut().find_map(|source| match source {
        Source::Session {
            harness,
            session: source_session,
            quotes,
            ..
        } if harness == session.0 && source_session == session.1 => Some(quotes),
        _ => None,
    });
    match existing {
        Some(quotes) => {
            for quote in &finding.quotes {
                if !quotes.iter().any(|existing| same_quote(existing, quote)) {
                    quotes.push(quote.clone());
                }
            }
        }
        None => state.sources.push(Source::Session {
            harness: session.0.to_string(),
            session: session.1.to_string(),
            quotes: finding.quotes.clone(),
            added_at: now,
        }),
    }

    merge_aliases(state, &finding.content.aliases);
    if finding.confirmed && state.status == Status::Unverified {
        state.status = Status::Confirmed;
    }
}

fn resolve_target(target: &Target, finding_records: &[Option<RecordRef>]) -> Option<RecordRef> {
    match target {
        Target::Record(id) => Some(RecordRef::Existing(id.clone())),
        Target::Finding(index) => finding_records.get(*index).cloned().flatten(),
    }
}

fn retarget_at(
    position: usize,
    superseded_by: &BTreeMap<RecordRef, RecordRef>,
    creator: &[usize],
    finding_records: &[Option<RecordRef>],
) -> Retarget {
    let mut excluded = Vec::new();
    let mut offer = BTreeSet::new();
    for superseded in superseded_by.keys() {
        if let RecordRef::Existing(id) = superseded {
            excluded.push(Target::Record(id.clone()));
        }

        let mut terminal = superseded.clone();
        while let Some(next) = superseded_by.get(&terminal) {
            terminal = next.clone();
        }
        if let RecordRef::Created(index) = terminal
            && let Some(&finding) = creator.get(index)
        {
            offer.insert(finding);
        }
    }
    for earlier in 0..position {
        if let Some(Some(record)) = finding_records.get(earlier)
            && superseded_by.contains_key(record)
        {
            excluded.push(Target::Finding(earlier));
        }
    }
    excluded.sort();
    excluded.dedup();

    Retarget {
        excluded,
        offer: offer.into_iter().collect(),
    }
}

pub fn plan(
    findings: &[Finding],
    decisions: &[Decision],
    records: &BTreeMap<String, StoredRecord>,
    session: (&str, &str),
    now: Timestamp,
) -> MergePlan {
    let mut working: BTreeMap<RecordRef, RecordState> = records
        .iter()
        .map(|(id, record)| (RecordRef::Existing(id.clone()), record.state.clone()))
        .collect();
    let mut creates: Vec<RecordState> = Vec::new();
    let mut creator: Vec<usize> = Vec::new();
    let mut finding_records: Vec<Option<RecordRef>> = Vec::new();
    let mut superseded_by: BTreeMap<RecordRef, RecordRef> = BTreeMap::new();
    let mut links: Vec<(RecordRef, String, RecordRef)> = Vec::new();
    let mut redo: BTreeMap<usize, Retarget> = BTreeMap::new();
    let mut stats = MergeStats::default();

    for (index, finding) in findings.iter().enumerate() {
        let decision = decisions.get(index);
        let target = match decision {
            Some(Decision::Same(target)) | Some(Decision::Changed(target)) => {
                resolve_target(target, &finding_records)
            }
            _ => None,
        };
        // C6 rule 7: a record the caller did not load is treated as `New`.
        let missing = matches!(&target, Some(reference @ RecordRef::Existing(_)) if !working.contains_key(reference));
        let decision = if missing {
            Some(&Decision::New)
        } else {
            decision
        };
        let stale = match decision {
            Some(Decision::Same(_)) | Some(Decision::Changed(_)) => target
                .as_ref()
                .is_none_or(|record| superseded_by.contains_key(record)),
            _ => false,
        };
        if stale {
            redo.insert(
                index,
                retarget_at(index, &superseded_by, &creator, &finding_records),
            );
            finding_records.push(None);
            continue;
        }

        match decision {
            Some(Decision::New) => {
                let status = if finding.confirmed {
                    Status::Confirmed
                } else {
                    Status::Unverified
                };
                let state = new_state(finding, status, session, now);
                working.insert(RecordRef::Created(creates.len()), state.clone());
                creates.push(state);
                creator.push(index);
                finding_records.push(Some(RecordRef::Created(creates.len() - 1)));
                stats.new += 1;
            }
            Some(Decision::Same(_)) => {
                let target = target.expect("a resolved target");
                let state = working.get_mut(&target).expect("a working copy");
                add_evidence(state, finding, session, now);
                finding_records.push(Some(target));
                stats.evidence += 1;
            }
            Some(Decision::Changed(_)) => {
                let target = target.expect("a resolved target");
                let target_state = working.get(&target).expect("a working copy").clone();
                if target_state.status == Status::Conflict {
                    let created = RecordRef::Created(creates.len());
                    let state = new_state(finding, Status::Conflict, session, now);
                    working.insert(created.clone(), state.clone());
                    creates.push(state);
                    creator.push(index);
                    links.push((created.clone(), CONFLICTS_WITH.to_string(), target.clone()));
                    finding_records.push(Some(created));
                    stats.conflict += 1;
                } else {
                    let finding_at = finding_time(finding);
                    let record_at = evidence_time(&target_state);
                    let rank = u8::from(finding.confirmed);
                    let supersedes = matches!(
                        (finding_at, record_at),
                        (Some(finding_at), Some(record_at)) if finding_at > record_at
                    ) && rank >= trust_rank(target_state.status);
                    if supersedes {
                        let finding_at = finding_at.expect("a comparable time");
                        let created = RecordRef::Created(creates.len());
                        let status = if finding.confirmed {
                            Status::Confirmed
                        } else {
                            Status::Unverified
                        };
                        let state = new_state(finding, status, session, now);
                        working.insert(created.clone(), state.clone());
                        creates.push(state);
                        creator.push(index);
                        links.push((created.clone(), SUPERSEDES.to_string(), target.clone()));
                        superseded_by.insert(target.clone(), created.clone());
                        finding_records.push(Some(created));

                        let cut = match finding.content.valid_from {
                            Some(from)
                                if target_state.content.valid_from.is_none_or(|old| from > old) =>
                            {
                                from
                            }
                            _ => finding_at,
                        };
                        let cut = match target_state.content.valid_from {
                            Some(old) if cut < old => old,
                            _ => cut,
                        };
                        let old = working.get_mut(&target).expect("a working copy");
                        old.status = Status::Outdated;
                        old.content.valid_until = Some(match old.content.valid_until {
                            Some(existing) => Timestamp::min(existing, cut),
                            None => cut,
                        });
                        stats.superseded += 1;
                    } else {
                        let created = RecordRef::Created(creates.len());
                        let state = new_state(finding, Status::Conflict, session, now);
                        working.insert(created.clone(), state.clone());
                        creates.push(state);
                        creator.push(index);
                        links.push((created.clone(), CONFLICTS_WITH.to_string(), target.clone()));
                        finding_records.push(Some(created));

                        let old = working.get_mut(&target).expect("a working copy");
                        old.status = Status::Conflict;
                        stats.conflict += 1;
                    }
                }
            }
            None => finding_records.push(None),
        }
    }

    for (index, finding) in findings.iter().enumerate() {
        let Some(from) = finding_records.get(index).cloned().flatten() else {
            continue;
        };
        for (link_type, to) in &finding.links {
            let Some(target) = finding_records.get(*to).cloned().flatten() else {
                continue;
            };
            if target == from {
                continue;
            }
            links.push((from.clone(), link_type.clone(), target));
        }
    }
    links.sort();
    links.dedup();

    // Later findings change earlier creates (evidence, a conflict, a closed
    // window), so the stored creates are the final working copies.
    for (index, state) in creates.iter_mut().enumerate() {
        *state = working[&RecordRef::Created(index)].clone();
    }

    let mut updates = BTreeMap::new();
    for (id, record) in records {
        let state = &working[&RecordRef::Existing(id.clone())];
        if state != &record.state {
            updates.insert(id.clone(), (record.version, state.clone()));
        }
    }

    MergePlan {
        creates,
        updates,
        finding_records,
        links,
        redo,
        stats,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use jiff::Timestamp;

    use super::*;
    use crate::extract::{Decision, Finding, Target};
    use crate::model::{Action, Author, Change, Quote, RecordContent, RecordState, Source, Status};
    use crate::store::StoredRecord;

    const T0: &str = "2026-11-01T00:00:00Z";
    const T1: &str = "2026-12-01T00:00:00Z";
    const T2: &str = "2026-12-05T00:00:00Z";

    fn ts(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn content(title: &str, body: &str) -> RecordContent {
        RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    fn quote(text: &str, author: Author, at: Option<Timestamp>) -> Quote {
        Quote {
            author,
            at,
            text: text.to_string(),
        }
    }

    fn finding_with(content: RecordContent, quotes: Vec<Quote>, confirmed: bool) -> Finding {
        Finding {
            content,
            links: Vec::new(),
            quotes,
            confirmed,
        }
    }

    fn finding(title: &str, body: &str, at: &str, confirmed: bool) -> Finding {
        finding_with(
            content(title, body),
            vec![quote("q", Author::User, Some(ts(at)))],
            confirmed,
        )
    }

    fn owner_source(at: &str) -> Source {
        Source::Owner {
            note: None,
            added_at: ts(at),
        }
    }

    fn session_source(quotes: Vec<Quote>, at: &str) -> Source {
        Source::Session {
            harness: "claude".to_string(),
            session: "s1".to_string(),
            quotes,
            added_at: ts(at),
        }
    }

    fn record(
        id: &str,
        title: &str,
        body: &str,
        status: Status,
        sources: Vec<Source>,
    ) -> (String, StoredRecord) {
        let id = id.to_string();
        let state = RecordState {
            content: content(title, body),
            status,
            sources,
            links: Vec::new(),
        };

        (
            id.clone(),
            StoredRecord {
                id,
                version: 1,
                current_version: 1,
                state,
                created_at: ts(T0),
                updated_at: ts(T0),
                change: Change {
                    action: Action::Add,
                    device: None,
                    restored_from: None,
                },
            },
        )
    }

    fn store_map(items: Vec<(String, StoredRecord)>) -> BTreeMap<String, StoredRecord> {
        items.into_iter().collect()
    }

    fn session() -> (&'static str, &'static str) {
        ("claude", "s1")
    }

    fn run(
        findings: &[Finding],
        decisions: &[Decision],
        records: &BTreeMap<String, StoredRecord>,
    ) -> MergePlan {
        plan(findings, decisions, records, session(), ts(T2))
    }

    #[test]
    fn unloaded_record_target_is_new() {
        let records = store_map(Vec::new());
        let findings = vec![
            finding("Port", "8000", T1, true),
            finding("Cache", "redis", T1, false),
        ];
        let decisions = vec![
            Decision::Same(Target::Record("gone".to_string())),
            Decision::Changed(Target::Record("gone".to_string())),
        ];

        let plan = run(&findings, &decisions, &records);

        assert_eq!(plan.creates.len(), 2);
        assert_eq!(plan.creates[0].status, Status::Confirmed);
        assert_eq!(plan.creates[1].status, Status::Unverified);
        assert!(plan.updates.is_empty());
        assert!(plan.links.is_empty());
        assert_eq!(plan.stats.new, 2);
    }

    fn session_quotes(state: &RecordState) -> Vec<Quote> {
        state
            .sources
            .iter()
            .find_map(|source| match source {
                Source::Session { quotes, .. } => Some(quotes.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn same_fact_adds_evidence_without_a_new_record() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Unverified,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let mut finding = finding("Server port", "port 7878", T1, true);
        finding.content.aliases = vec!["deploy".to_string()];

        let plan = run(
            &[finding],
            &[Decision::Same(Target::Record(id.clone()))],
            &records,
        );

        assert!(plan.creates.is_empty());
        assert_eq!(plan.stats.evidence, 1);
        let (version, state) = &plan.updates[&id];
        assert_eq!(*version, 1);
        assert_eq!(state.status, Status::Confirmed);
        assert_eq!(session_quotes(state).len(), 1);
        assert!(state.content.aliases.contains(&"deploy".to_string()));
    }

    #[test]
    fn same_fact_merges_quotes_into_the_same_session_source() {
        let old = quote("old words", Author::User, Some(ts(T0)));
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Unverified,
            vec![session_source(vec![old.clone()], T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let new = quote("new words", Author::User, Some(ts(T1)));
        let finding = finding_with(
            content("Server port", "port 7878"),
            vec![old.clone(), new.clone()],
            false,
        );

        let plan = run(
            &[finding],
            &[Decision::Same(Target::Record(id.clone()))],
            &records,
        );

        let (_, state) = &plan.updates[&id];
        let quotes = session_quotes(state);
        assert_eq!(quotes.len(), 2);
        assert_eq!(quotes[0], old);
        assert_eq!(quotes[1], new);
    }

    #[test]
    fn user_restatement_of_assistant_words_is_kept_and_confirms() {
        let assistant = quote("use tabs", Author::Assistant, Some(ts(T0)));
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Indentation",
            "use tabs",
            Status::Unverified,
            vec![session_source(vec![assistant.clone()], T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let user = quote("use tabs", Author::User, Some(ts(T1)));
        let finding = finding_with(content("Indentation", "use tabs"), vec![user.clone()], true);

        let plan = run(
            &[finding],
            &[Decision::Same(Target::Record(id.clone()))],
            &records,
        );

        let (_, state) = &plan.updates[&id];
        let quotes = session_quotes(state);
        assert_eq!(quotes.len(), 2);
        assert_eq!(quotes[0], assistant);
        assert_eq!(quotes[1], user);
        assert_eq!(state.status, Status::Confirmed);
    }

    #[test]
    fn same_words_at_a_newer_time_are_kept() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Unverified,
            vec![session_source(
                vec![quote("same", Author::User, Some(ts(T0)))],
                T0,
            )],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let finding = finding_with(
            content("Server port", "port 7878"),
            vec![quote("same", Author::User, Some(ts(T1)))],
            false,
        );

        let plan = run(
            &[finding],
            &[Decision::Same(Target::Record(id.clone()))],
            &records,
        );

        let (_, state) = &plan.updates[&id];
        assert_eq!(session_quotes(state).len(), 2);
        assert_eq!(evidence_time(state), Some(ts(T1)));
    }

    #[test]
    fn evidence_keeps_conflict_and_confirmed_status() {
        let (conflict_id, conflict) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Conflict,
            vec![owner_source(T0)],
        );
        let (confirmed_id, confirmed) = record(
            "bbbbbbbbbb",
            "Server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![
            (conflict_id.clone(), conflict),
            (confirmed_id.clone(), confirmed),
        ]);
        let plain = finding("Server port", "port 7878", T1, false);

        let plan = run(
            &[plain.clone(), plain],
            &[
                Decision::Same(Target::Record(conflict_id.clone())),
                Decision::Same(Target::Record(confirmed_id.clone())),
            ],
            &records,
        );

        assert_eq!(plan.updates[&conflict_id].1.status, Status::Conflict);
        assert_eq!(plan.updates[&confirmed_id].1.status, Status::Confirmed);
    }

    #[test]
    fn newer_changed_fact_supersedes_with_a_closed_window() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let finding = finding("Server port", "port 8000", T1, true);

        let plan = run(
            &[finding],
            &[Decision::Changed(Target::Record(id.clone()))],
            &records,
        );

        assert_eq!(plan.creates.len(), 1);
        assert_eq!(plan.creates[0].status, Status::Confirmed);
        assert_eq!(plan.stats.superseded, 1);
        let (_, state) = &plan.updates[&id];
        assert_eq!(state.status, Status::Outdated);
        assert_eq!(state.content.valid_until, Some(ts(T1)));
        assert!(plan.links.contains(&(
            RecordRef::Created(0),
            SUPERSEDES.to_string(),
            RecordRef::Existing(id)
        )));
    }

    #[test]
    fn supersede_uses_the_findings_valid_from_as_the_cut() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let mut finding = finding("Server port", "port 8000", T2, true);
        finding.content.valid_from = Some(ts(T1));

        let plan = run(
            &[finding],
            &[Decision::Changed(Target::Record(id.clone()))],
            &records,
        );

        assert_eq!(plan.updates[&id].1.content.valid_until, Some(ts(T1)));
    }

    #[test]
    fn cut_never_precedes_the_records_valid_from() {
        let (id, mut stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        stored.state.content.valid_from = Some(ts(T1));
        let records = store_map(vec![(id.clone(), stored)]);
        let mut finding = finding("Server port", "port 8000", "2026-11-15T00:00:00Z", true);
        finding.content.valid_from = Some(ts(T0));

        let plan = run(
            &[finding],
            &[Decision::Changed(Target::Record(id.clone()))],
            &records,
        );

        assert_eq!(plan.updates[&id].1.content.valid_until, Some(ts(T1)));
    }

    #[test]
    fn unverified_finding_against_confirmed_record_is_a_conflict() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let finding = finding("Server port", "port 8000", T1, false);

        let plan = run(
            &[finding],
            &[Decision::Changed(Target::Record(id.clone()))],
            &records,
        );

        assert_eq!(plan.creates.len(), 1);
        assert_eq!(plan.creates[0].status, Status::Conflict);
        assert_eq!(plan.updates[&id].1.status, Status::Conflict);
        assert!(plan.links.contains(&(
            RecordRef::Created(0),
            CONFLICTS_WITH.to_string(),
            RecordRef::Existing(id)
        )));
        assert_eq!(plan.stats.conflict, 1);
    }

    #[test]
    fn older_finding_never_supersedes() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T1)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let finding = finding("Server port", "port 8000", T0, true);

        let plan = run(
            &[finding],
            &[Decision::Changed(Target::Record(id.clone()))],
            &records,
        );

        assert_eq!(plan.creates[0].status, Status::Conflict);
        assert_eq!(plan.updates[&id].1.status, Status::Conflict);
        assert_ne!(plan.updates[&id].1.status, Status::Outdated);
    }

    #[test]
    fn unknown_time_is_a_conflict() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let untimed = finding_with(
            content("Server port", "port 8000"),
            vec![quote("q", Author::User, None)],
            true,
        );
        let plan = run(
            &[untimed],
            &[Decision::Changed(Target::Record(id.clone()))],
            &records,
        );
        assert_eq!(plan.creates[0].status, Status::Conflict);

        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Confirmed,
            vec![session_source(vec![quote("q", Author::User, None)], T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let finding = finding("Server port", "port 8000", T2, true);
        let plan = run(
            &[finding],
            &[Decision::Changed(Target::Record(id.clone()))],
            &records,
        );
        assert_eq!(plan.creates[0].status, Status::Conflict);
    }

    #[test]
    fn one_unknown_quote_time_makes_the_order_unclear() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let mixed = finding_with(
            content("Server port", "port 8000"),
            vec![
                quote("q", Author::User, Some(ts(T2))),
                quote("q", Author::User, None),
            ],
            true,
        );
        let plan = run(
            &[mixed],
            &[Decision::Changed(Target::Record(id.clone()))],
            &records,
        );
        assert_eq!(plan.creates[0].status, Status::Conflict);

        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Confirmed,
            vec![session_source(
                vec![
                    quote("q", Author::User, Some(ts(T0))),
                    quote("q", Author::User, None),
                ],
                T0,
            )],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let finding = finding("Server port", "port 8000", T2, true);
        let plan = run(
            &[finding],
            &[Decision::Changed(Target::Record(id.clone()))],
            &records,
        );
        assert_eq!(plan.creates[0].status, Status::Conflict);
    }

    #[test]
    fn equal_time_is_a_conflict() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T1)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let finding = finding("Server port", "port 8000", T1, true);

        let plan = run(
            &[finding],
            &[Decision::Changed(Target::Record(id.clone()))],
            &records,
        );

        assert_eq!(plan.creates[0].status, Status::Conflict);
    }

    #[test]
    fn changed_against_a_conflict_record_joins_the_conflict() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Conflict,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let finding = finding("Server port", "port 8000", T2, true);

        let plan = run(
            &[finding],
            &[Decision::Changed(Target::Record(id.clone()))],
            &records,
        );

        assert_eq!(plan.creates.len(), 1);
        assert_eq!(plan.creates[0].status, Status::Conflict);
        assert!(!plan.updates.contains_key(&id));
        assert!(plan.links.contains(&(
            RecordRef::Created(0),
            CONFLICTS_WITH.to_string(),
            RecordRef::Existing(id)
        )));
    }

    #[test]
    fn evidence_time_uses_added_at_for_owner_client_and_repo_check_sources() {
        let state = RecordState {
            content: content("Server port", "port 7878"),
            status: Status::Confirmed,
            sources: vec![
                owner_source(T0),
                Source::Client {
                    device: "laptop".to_string(),
                    added_at: ts(T1),
                },
                Source::RepoCheck {
                    repo: "github.com/acme/widgets".to_string(),
                    commit: "abc".to_string(),
                    paths: Vec::new(),
                    result: "pass".to_string(),
                    added_at: ts(T2),
                },
            ],
            links: Vec::new(),
        };

        assert_eq!(evidence_time(&state), Some(ts(T2)));
    }

    #[test]
    fn two_findings_on_one_record_give_one_update() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "Server port",
            "port 7878",
            Status::Unverified,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let first = finding_with(
            content("Server port", "port 7878"),
            vec![quote("one", Author::User, Some(ts(T1)))],
            false,
        );
        let second = finding_with(
            content("Server port", "port 7878"),
            vec![quote("two", Author::User, Some(ts(T2)))],
            false,
        );

        let plan = run(
            &[first, second],
            &[
                Decision::Same(Target::Record(id.clone())),
                Decision::Same(Target::Record(id.clone())),
            ],
            &records,
        );

        assert_eq!(plan.updates.len(), 1);
        assert_eq!(session_quotes(&plan.updates[&id].1).len(), 2);
    }

    #[test]
    fn same_as_an_earlier_finding_adds_to_its_record() {
        let records = store_map(Vec::new());
        let first = finding_with(
            content("Server port", "port 7878"),
            vec![quote("one", Author::User, Some(ts(T1)))],
            false,
        );
        let second = finding_with(
            content("Server port", "port 7878"),
            vec![quote("two", Author::User, Some(ts(T2)))],
            false,
        );

        let plan = run(
            &[first, second],
            &[Decision::New, Decision::Same(Target::Finding(0))],
            &records,
        );

        assert_eq!(plan.creates.len(), 1);
        assert_eq!(session_quotes(&plan.creates[0]).len(), 2);
        assert_eq!(plan.finding_records[1], Some(RecordRef::Created(0)));
    }

    #[test]
    fn decision_against_a_target_superseded_in_the_job_is_redone() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "ck server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let first = finding("ck server port", "port 8000", T1, true);
        let second = finding("ck server port", "port 9000", T2, true);

        let plan = run(
            &[first, second],
            &[
                Decision::Changed(Target::Record(id.clone())),
                Decision::Changed(Target::Record(id.clone())),
            ],
            &records,
        );

        assert_eq!(plan.redo.len(), 1);
        let retarget = &plan.redo[&1];
        assert_eq!(retarget.excluded, vec![Target::Record(id)]);
        assert_eq!(retarget.offer, vec![0]);
        assert_eq!(plan.finding_records[1], None);
    }

    #[test]
    fn restated_old_value_after_an_in_job_change_is_redone() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "ck server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let original = stored.state.content.clone();
        let records = store_map(vec![(id.clone(), stored)]);
        let first = finding("ck server port", "port 8000", T1, true);
        let second = finding_with(
            original,
            vec![quote("port 7878", Author::User, Some(ts(T2)))],
            true,
        );

        let plan = run(
            &[first, second],
            &[
                Decision::Changed(Target::Record(id.clone())),
                Decision::Same(Target::Record(id.clone())),
            ],
            &records,
        );

        assert!(plan.redo.contains_key(&1));
        assert!(session_quotes(&plan.updates[&id].1).is_empty());
    }

    #[test]
    fn redone_decision_against_the_replacement_applies() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "ck server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let first = finding("ck server port", "port 8000", T1, true);
        let second = finding("ck server port", "port 9000", T2, true);

        let plan = run(
            &[first, second],
            &[
                Decision::Changed(Target::Record(id.clone())),
                Decision::Changed(Target::Finding(0)),
            ],
            &records,
        );

        assert!(plan.redo.is_empty());
        assert_eq!(plan.updates[&id].1.status, Status::Outdated);
        assert_eq!(plan.creates[0].status, Status::Outdated);
        assert_eq!(plan.creates[0].content.valid_until, Some(ts(T2)));
        assert_eq!(plan.creates[1].status, Status::Confirmed);
        assert!(plan.links.contains(&(
            RecordRef::Created(0),
            SUPERSEDES.to_string(),
            RecordRef::Existing(id)
        )));
        assert!(plan.links.contains(&(
            RecordRef::Created(1),
            SUPERSEDES.to_string(),
            RecordRef::Created(0)
        )));
        let current: Vec<&RecordState> = plan.creates.iter().collect();
        assert_eq!(
            current
                .iter()
                .filter(|state| state.status == Status::Confirmed)
                .count(),
            1
        );
    }

    #[test]
    fn redo_exclusions_are_those_before_the_finding() {
        let (first_id, first) = record(
            "aaaaaaaaaa",
            "ck server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let (second_id, second) = record(
            "bbbbbbbbbb",
            "store engine",
            "Postgres 16",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(first_id.clone(), first), (second_id.clone(), second)]);
        let findings = vec![
            finding("ck server port", "port 8000", T1, true),
            finding("ck server port", "port 9000", T2, true),
            finding("store engine", "Postgres 17", T1, true),
            finding("store engine", "Postgres 18", T2, true),
        ];
        let decisions = vec![
            Decision::Changed(Target::Record(first_id.clone())),
            Decision::Changed(Target::Record(first_id.clone())),
            Decision::Changed(Target::Record(second_id.clone())),
            Decision::Changed(Target::Record(second_id.clone())),
        ];

        let plan = run(&findings, &decisions, &records);

        assert_eq!(
            plan.redo[&1].excluded,
            vec![Target::Record(first_id.clone())]
        );
        assert_eq!(plan.redo[&1].offer, vec![0]);
        assert_eq!(
            plan.redo[&3].excluded,
            vec![Target::Record(first_id), Target::Record(second_id)]
        );
        assert_eq!(plan.redo[&3].offer, vec![0, 2]);
    }

    #[test]
    fn redo_offers_only_the_end_of_a_chain() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "ck server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let findings = vec![
            finding("ck server port", "port 8000", T1, true),
            finding("ck server port", "port 9000", T2, true),
            finding("ck server port", "port 10000", T2, true),
        ];
        let decisions = vec![
            Decision::Changed(Target::Record(id.clone())),
            Decision::Changed(Target::Finding(0)),
            Decision::Changed(Target::Finding(0)),
        ];

        let plan = run(&findings, &decisions, &records);

        assert!(plan.redo.contains_key(&2));
        let retarget = &plan.redo[&2];
        assert_eq!(
            retarget.excluded,
            vec![Target::Record(id), Target::Finding(0)]
        );
        assert_eq!(retarget.offer, vec![1]);
    }

    #[test]
    fn evidence_findings_of_a_superseded_record_are_excluded() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "ck server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let findings = vec![
            finding("ck server port", "port 7878", T1, true),
            finding("ck server port", "port 8000", T2, true),
            finding("ck server port", "port 9000", T2, true),
        ];
        let decisions = vec![
            Decision::Same(Target::Record(id.clone())),
            Decision::Changed(Target::Record(id.clone())),
            Decision::Changed(Target::Finding(0)),
        ];

        let plan = run(&findings, &decisions, &records);

        assert!(plan.redo.contains_key(&2));
        assert_eq!(
            plan.redo[&2].excluded,
            vec![Target::Record(id), Target::Finding(0)]
        );
        assert_eq!(plan.redo[&2].offer, vec![1]);
    }

    #[test]
    fn findings_depending_on_a_redone_finding_are_redone() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "ck server port",
            "port 7878",
            Status::Confirmed,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let findings = vec![
            finding("ck server port", "port 8000", T1, true),
            finding("ck server port", "port 9000", T2, true),
            finding("ck server port", "port 8000", T2, true),
        ];
        let decisions = vec![
            Decision::Changed(Target::Record(id.clone())),
            Decision::Changed(Target::Record(id)),
            Decision::Same(Target::Finding(1)),
        ];

        let plan = run(&findings, &decisions, &records);

        assert!(plan.redo.contains_key(&1));
        assert!(plan.redo.contains_key(&2));
    }

    #[test]
    fn changed_against_an_earlier_finding_with_unclear_order_conflicts() {
        let records = store_map(Vec::new());
        let first = finding("ck server port", "port 7878", T1, true);
        let second = finding("ck server port", "port 8000", T1, true);

        let plan = run(
            &[first, second],
            &[Decision::New, Decision::Changed(Target::Finding(0))],
            &records,
        );

        assert_eq!(plan.creates.len(), 2);
        assert_eq!(plan.creates[0].status, Status::Conflict);
        assert_eq!(plan.creates[1].status, Status::Conflict);
        assert!(plan.links.contains(&(
            RecordRef::Created(1),
            CONFLICTS_WITH.to_string(),
            RecordRef::Created(0)
        )));
    }

    #[test]
    fn links_between_findings_resolve_to_records() {
        let (id, stored) = record(
            "aaaaaaaaaa",
            "ck server port",
            "port 7878",
            Status::Unverified,
            vec![owner_source(T0)],
        );
        let records = store_map(vec![(id.clone(), stored)]);
        let mut first = finding("ck server port", "port 7878", T1, false);
        first.links = vec![("relates_to".to_string(), 1), ("relates_to".to_string(), 1)];
        let mut second = finding("billing batch", "nightly", T1, false);
        second.links = vec![("relates_to".to_string(), 0)];

        let plan = run(
            &[first, second],
            &[Decision::Same(Target::Record(id.clone())), Decision::New],
            &records,
        );

        assert_eq!(plan.links.len(), 2);
        assert!(plan.links.contains(&(
            RecordRef::Existing(id.clone()),
            "relates_to".to_string(),
            RecordRef::Created(0)
        )));
        assert!(plan.links.contains(&(
            RecordRef::Created(0),
            "relates_to".to_string(),
            RecordRef::Existing(id)
        )));
    }
}
