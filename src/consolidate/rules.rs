use jiff::Timestamp;

use crate::extract::merge::{evidence_time, same_quote};
use crate::model::{RecordContent, RecordState, Source, Status};
use crate::store::StoredRecord;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    pub id: String,
    pub trust: u8,
    pub time: Option<Timestamp>,
    pub valid_from: Option<Timestamp>,
}

/// The index of the one side that wins a conflict, per extraction's evidence
/// rule: the highest trust and a known evidence time strictly newer than every
/// other side's. Everything else stays a conflict.
pub fn settle(sides: &[Side]) -> Option<usize> {
    if sides.len() < 2 {
        return None;
    }

    for (index, side) in sides.iter().enumerate() {
        let Some(time) = side.time else {
            continue;
        };
        if sides.iter().any(|other| other.trust > side.trust) {
            continue;
        }
        let newer = sides.iter().enumerate().all(|(other_index, other)| {
            other_index == index || other.time.is_some_and(|other_time| time > other_time)
        });
        if newer {
            return Some(index);
        }
    }

    None
}

pub fn settle_time(state: &RecordState) -> Option<Timestamp> {
    let filtered = RecordState {
        content: state.content.clone(),
        status: state.status,
        sources: state
            .sources
            .iter()
            .filter(|source| {
                !matches!(
                    source,
                    Source::RepoCheck { result, .. } if result != "supported"
                )
            })
            .cloned()
            .collect(),
        links: state.links.clone(),
    };

    evidence_time(&filtered)
}

pub fn loser_cut(
    winner: &RecordContent,
    winner_time: Timestamp,
    loser: &RecordContent,
) -> Timestamp {
    let candidate = match winner.valid_from {
        Some(from) if loser.valid_from.is_none_or(|loser_from| from > loser_from) => from,
        _ => winner_time,
    };

    match loser.valid_from {
        Some(loser_from) => candidate.max(loser_from),
        None => candidate,
    }
}

pub fn survivor(sides: &[(&StoredRecord, u8)]) -> usize {
    let mut best = 0usize;
    for (index, (record, trust)) in sides.iter().enumerate() {
        let (record, trust) = (*record, *trust);
        let (best_record, best_trust) = sides[best];
        let better = trust > best_trust
            || (trust == best_trust
                && (record.state.sources.len() > best_record.state.sources.len()
                    || (record.state.sources.len() == best_record.state.sources.len()
                        && (record.created_at < best_record.created_at
                            || (record.created_at == best_record.created_at
                                && record.id < best_record.id)))));
        if better {
            best = index;
        }
    }

    best
}

fn alias_is_valid(alias: &str) -> bool {
    let length = alias.chars().count();
    length > 0 && length <= 200 && !alias.contains('\n') && !alias.contains('\r')
}

fn add_alias(
    aliases: &mut Vec<String>,
    title_key: &str,
    alias: &str,
    duplicate_id: &str,
    notes: &mut Vec<String>,
) {
    let alias = alias.trim();
    if alias.is_empty() {
        return;
    }
    if !alias_is_valid(alias) {
        if !notes.iter().any(|note| note.contains(duplicate_id)) {
            notes.push(format!(
                "{duplicate_id}: a title or alias is not a valid alias (1 to 200 chars without a newline); skipped"
            ));
        }

        return;
    }
    if aliases.len() >= 50 {
        return;
    }
    let key = crate::model::normalize_key(alias);
    if key == title_key
        || aliases
            .iter()
            .any(|existing| crate::model::normalize_key(existing) == key)
    {
        return;
    }
    aliases.push(alias.to_string());
}

pub fn merge_into(
    survivor: &RecordState,
    duplicates: &[&RecordState],
) -> (RecordState, Vec<String>) {
    let mut notes = Vec::new();
    let mut state = RecordState {
        content: survivor.content.clone(),
        status: survivor.status,
        sources: survivor.sources.clone(),
        links: survivor.links.clone(),
    };
    let title_key = crate::model::normalize_key(&state.content.title);
    let mut aliases = state.content.aliases.clone();
    aliases.truncate(50);

    for duplicate in duplicates {
        for source in &duplicate.sources {
            match source {
                Source::Session {
                    harness,
                    session,
                    quotes,
                    ..
                } => {
                    let existing = state
                        .sources
                        .iter_mut()
                        .find_map(|candidate| match candidate {
                            Source::Session {
                                harness: existing_harness,
                                session: existing_session,
                                quotes,
                                ..
                            } if existing_harness == harness && existing_session == session => {
                                Some(quotes)
                            }
                            _ => None,
                        });
                    match existing {
                        Some(existing) => {
                            for quote in quotes {
                                if !existing.iter().any(|other| same_quote(other, quote)) {
                                    existing.push(quote.clone());
                                }
                            }
                        }
                        None => {
                            state.sources.push(Source::Session {
                                harness: harness.clone(),
                                session: session.clone(),
                                quotes: quotes.clone(),
                                added_at: match source {
                                    Source::Session { added_at, .. } => *added_at,
                                    _ => unreachable!("matched a session source"),
                                },
                            });
                        }
                    }
                }
                other => {
                    if !state.sources.contains(other) {
                        state.sources.push(other.clone());
                    }
                }
            }
        }

        for alias in &duplicate.content.aliases {
            add_alias(
                &mut aliases,
                &title_key,
                alias,
                &duplicate.content.title,
                &mut notes,
            );
        }
        add_alias(
            &mut aliases,
            &title_key,
            &duplicate.content.title,
            &duplicate.content.title,
            &mut notes,
        );
    }

    state.content.aliases = aliases;

    (state, notes)
}

pub fn contradicted_status(
    state: &RecordState,
    commit_time: Timestamp,
) -> (Status, Option<Timestamp>) {
    match settle_time(state) {
        Some(time) if time <= commit_time => {
            let until = match state.content.valid_from {
                Some(from) => commit_time.max(from),
                None => commit_time,
            };
            (Status::Outdated, Some(until))
        }
        _ => (Status::Conflict, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consolidate::Base;
    use crate::model::Quote;
    use crate::model::{Action, Change, Link};

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn content(title: &str) -> RecordContent {
        RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: format!("body of {title}"),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    fn state(title: &str) -> RecordState {
        RecordState {
            content: content(title),
            status: Status::Unverified,
            sources: Vec::new(),
            links: Vec::new(),
        }
    }

    fn stored(id: &str, title: &str, created: &str) -> StoredRecord {
        StoredRecord {
            id: id.to_string(),
            version: 1,
            current_version: 1,
            state: state(title),
            created_at: at(created),
            updated_at: at(created),
            change: Change {
                action: Action::Extract,
                device: None,
                restored_from: None,
            },
        }
    }

    fn session(harness: &str, id: &str, text: &str, added: &str) -> Source {
        Source::Session {
            harness: harness.to_string(),
            session: id.to_string(),
            quotes: vec![Quote {
                author: crate::model::Author::User,
                at: Some(at(added)),
                text: text.to_string(),
            }],
            added_at: at(added),
        }
    }

    fn side(id: &str, trust: u8, time: Option<&str>) -> Side {
        Side {
            id: id.to_string(),
            trust,
            time: time.map(at),
            valid_from: None,
        }
    }

    #[test]
    fn settle_picks_the_newer_side_with_enough_trust() {
        assert_eq!(
            settle(&[
                side("a", 0, Some("2026-12-02T00:00:00Z")),
                side("b", 0, Some("2026-12-01T00:00:00Z")),
            ]),
            Some(0)
        );
        assert_eq!(
            settle(&[
                side("a", 0, Some("2026-12-02T00:00:00Z")),
                side("b", 1, Some("2026-12-01T00:00:00Z")),
            ]),
            None
        );
        assert_eq!(
            settle(&[
                side("a", 1, Some("2026-12-02T00:00:00Z")),
                side("b", 0, Some("2026-12-01T00:00:00Z")),
            ]),
            Some(0)
        );
        assert_eq!(
            settle(&[
                side("a", 0, None),
                side("b", 0, Some("2026-12-01T00:00:00Z")),
            ]),
            None
        );
        assert_eq!(
            settle(&[
                side("a", 0, Some("2026-12-01T00:00:00Z")),
                side("b", 0, Some("2026-12-01T00:00:00Z")),
            ]),
            None
        );
        assert_eq!(
            settle(&[
                side("a", 0, Some("2026-12-01T00:00:00Z")),
                side("b", 0, Some("2026-12-02T00:00:00Z")),
                side("c", 0, Some("2026-12-03T00:00:00Z")),
            ]),
            Some(2)
        );
    }

    #[test]
    fn settle_time_ignores_checks_that_do_not_support() {
        let mut record = state("One");
        record
            .sources
            .push(session("claude", "s1", "old", "2026-12-01T00:00:00Z"));
        record.sources.push(Source::RepoCheck {
            repo: "github.com/acme/api".to_string(),
            commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
            paths: Vec::new(),
            result: "contradicted".to_string(),
            added_at: at("2026-12-09T00:00:00Z"),
        });

        assert_eq!(settle_time(&record), Some(at("2026-12-01T00:00:00Z")));

        record.sources.push(Source::RepoCheck {
            repo: "github.com/acme/api".to_string(),
            commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
            paths: Vec::new(),
            result: "supported".to_string(),
            added_at: at("2026-12-10T00:00:00Z"),
        });
        assert_eq!(settle_time(&record), Some(at("2026-12-10T00:00:00Z")));
    }

    #[test]
    fn loser_cut_mirrors_extraction() {
        let mut winner = content("Winner");
        let mut loser = content("Loser");

        winner.valid_from = Some(at("2026-12-05T00:00:00Z"));
        assert_eq!(
            loser_cut(&winner, at("2026-12-06T00:00:00Z"), &loser),
            at("2026-12-05T00:00:00Z")
        );

        winner.valid_from = None;
        assert_eq!(
            loser_cut(&winner, at("2026-12-06T00:00:00Z"), &loser),
            at("2026-12-06T00:00:00Z")
        );

        loser.valid_from = Some(at("2026-12-07T00:00:00Z"));
        assert_eq!(
            loser_cut(&winner, at("2026-12-06T00:00:00Z"), &loser),
            at("2026-12-07T00:00:00Z")
        );
    }

    #[test]
    fn survivor_prefers_trust_then_sources_then_age_then_id() {
        let mut old = stored("aaaaaaaaaa", "Old", "2026-12-01T00:00:00Z");
        old.state
            .sources
            .push(session("claude", "s1", "q", "2026-12-01T00:00:00Z"));
        let mut trusted = stored("bbbbbbbbbb", "Trusted", "2026-12-03T00:00:00Z");
        trusted
            .state
            .sources
            .push(session("claude", "s2", "q", "2026-12-01T00:00:00Z"));

        assert_eq!(survivor(&[(&old, 0), (&trusted, 1)]), 1, "trust wins");
        assert_eq!(
            survivor(&[(&old, 0), (&trusted, 0)]),
            0,
            "older wins on the same trust"
        );

        let mut sourced = stored("cccccccccc", "Sourced", "2026-12-04T00:00:00Z");
        sourced
            .state
            .sources
            .push(session("claude", "s3", "q", "2026-12-01T00:00:00Z"));
        sourced
            .state
            .sources
            .push(session("codex", "s4", "q", "2026-12-01T00:00:00Z"));
        assert_eq!(
            survivor(&[(&old, 0), (&sourced, 0)]),
            1,
            "more sources wins"
        );

        let same = stored("aaaaaaaaaa", "Same", "2026-12-01T00:00:00Z");
        let other = stored("bbbbbbbbbb", "Other", "2026-12-01T00:00:00Z");
        assert_eq!(survivor(&[(&other, 0), (&same, 0)]), 1, "smallest id wins");
    }

    #[test]
    fn merge_into_combines_sources_aliases_and_titles() {
        let mut first = state("First");
        first
            .sources
            .push(session("claude", "s1", "one", "2026-12-01T00:00:00Z"));
        first.content.aliases = vec!["alias-one".to_string()];
        let mut second = state("Second title");
        second
            .sources
            .push(session("claude", "s1", "one", "2026-12-01T00:00:00Z"));
        second
            .sources
            .push(session("claude", "s1", "two", "2026-12-02T00:00:00Z"));
        second.content.aliases = vec!["alias-two".to_string()];
        let mut third = state("Third");
        third
            .sources
            .push(session("codex", "s2", "three", "2026-12-03T00:00:00Z"));

        let (merged, notes) = merge_into(&first, &[&second, &third]);

        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(merged.content.title, "First");
        assert_eq!(merged.status, Status::Unverified);
        assert_eq!(merged.sources.len(), 2);
        let Source::Session { quotes, .. } = &merged.sources[0] else {
            panic!("not a session source");
        };
        assert_eq!(quotes.len(), 2);
        assert!(merged.content.aliases.contains(&"alias-two".to_string()));
        assert!(merged.content.aliases.contains(&"Second title".to_string()));
        assert!(merged.content.aliases.contains(&"Third".to_string()));
        assert!(merged.content.normalize().is_ok());
    }

    #[test]
    fn long_duplicate_title_is_not_an_alias() {
        let first = state("First");
        let mut second = state(&"a".repeat(250));

        let (merged, notes) = merge_into(&first, &[&second]);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(merged.content.aliases.is_empty());
        assert!(merged.content.normalize().is_ok());

        second.content.title = "Short".to_string();
        let mut many = first.clone();
        for index in 0..60 {
            many.content.aliases.push(format!("alias-{index}"));
        }
        let (merged, _) = merge_into(&many, &[&second]);
        assert!(merged.content.aliases.len() <= 50);
    }

    #[test]
    fn contradicted_status_outdates_old_claims_and_conflicts_new_ones() {
        let mut record = state("One");
        record
            .sources
            .push(session("claude", "s1", "q", "2026-12-01T00:00:00Z"));
        record.content.valid_from = Some(at("2026-11-30T00:00:00Z"));

        let (status, until) = contradicted_status(&record, at("2026-12-05T00:00:00Z"));
        assert_eq!(status, Status::Outdated);
        assert_eq!(until, Some(at("2026-12-05T00:00:00Z")));

        let (status, until) = contradicted_status(&record, at("2026-11-01T00:00:00Z"));
        assert_eq!(status, Status::Conflict);
        assert_eq!(until, None);

        let mut late = state("Late");
        late.sources
            .push(session("claude", "s3", "q", "2026-11-01T00:00:00Z"));
        late.content.valid_from = Some(at("2026-12-01T00:00:00Z"));
        let (status, until) = contradicted_status(&late, at("2026-11-20T00:00:00Z"));
        assert_eq!(status, Status::Outdated);
        assert_eq!(until, Some(at("2026-12-01T00:00:00Z")));

        let mut newer = state("Newer");
        newer
            .sources
            .push(session("claude", "s2", "q", "2026-12-09T00:00:00Z"));
        let (status, until) = contradicted_status(&newer, at("2026-12-05T00:00:00Z"));
        assert_eq!(status, Status::Conflict);
        assert_eq!(until, None);

        let mut unknown = state("Unknown");
        unknown.sources.push(Source::Owner {
            note: None,
            added_at: at("2026-12-01T00:00:00Z"),
        });
        unknown.sources.clear();
        let (status, _) = contradicted_status(&unknown, at("2026-12-05T00:00:00Z"));
        assert_eq!(status, Status::Conflict);
    }

    #[test]
    fn side_uses_links_and_base_types() {
        let _ = Base {
            id: "aaaaaaaaaa".to_string(),
            key: "key".to_string(),
            cut: false,
        };
        let _ = Link {
            link_type: "supersedes".to_string(),
            target: "bbbbbbbbbb".to_string(),
        };
    }
}
