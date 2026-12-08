use std::time::{Duration, Instant};

use jiff::Timestamp;

use crate::correct::body_lines;
use crate::model::Link;
use crate::store::StoredRecord;

const FOLD_MIN: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffRow {
    Same {
        old: usize,
        new: usize,
        text: String,
    },
    Removed {
        old: usize,
        text: String,
    },
    Added {
        new: usize,
        text: String,
    },
    Folded(usize),
}

pub fn body_rows(old: &str, new: &str) -> Vec<DiffRow> {
    let old_lines = body_lines(old);
    let new_lines = body_lines(new);
    let deadline = Instant::now() + Duration::from_secs(1);
    let ops = similar::capture_diff_slices_deadline(
        similar::Algorithm::Myers,
        &old_lines,
        &new_lines,
        Some(deadline),
    );
    let mut rows = Vec::new();
    for op in ops {
        match op.as_tag_tuple() {
            (similar::DiffTag::Equal, old_range, new_range) => {
                if old_range.len() > FOLD_MIN {
                    rows.push(DiffRow::Folded(old_range.len()));
                    continue;
                }
                for (offset, index) in old_range.enumerate() {
                    rows.push(DiffRow::Same {
                        old: index + 1,
                        new: new_range.start + offset + 1,
                        text: old_lines[index].to_string(),
                    });
                }
            }
            (similar::DiffTag::Delete, old_range, _) => {
                for index in old_range {
                    rows.push(DiffRow::Removed {
                        old: index + 1,
                        text: old_lines[index].to_string(),
                    });
                }
            }
            (similar::DiffTag::Insert, _, new_range) => {
                for index in new_range {
                    rows.push(DiffRow::Added {
                        new: index + 1,
                        text: new_lines[index].to_string(),
                    });
                }
            }
            (similar::DiffTag::Replace, old_range, new_range) => {
                for index in old_range {
                    rows.push(DiffRow::Removed {
                        old: index + 1,
                        text: old_lines[index].to_string(),
                    });
                }
                for index in new_range {
                    rows.push(DiffRow::Added {
                        new: index + 1,
                        text: new_lines[index].to_string(),
                    });
                }
            }
        }
    }

    rows
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldChange {
    pub field: &'static str,
    pub old: String,
    pub new: String,
}

fn time_text(value: Option<Timestamp>) -> String {
    value
        .map(|timestamp| timestamp.to_string())
        .unwrap_or_else(|| "-".to_string())
}

fn aliases_text(aliases: &[String]) -> String {
    serde_json::to_string(aliases).expect("a list of strings serializes")
}

pub fn field_changes(old: &StoredRecord, new: &StoredRecord) -> Vec<FieldChange> {
    let mut changes = Vec::new();
    let mut compare = |field: &'static str, old_value: String, new_value: String| {
        if old_value != new_value {
            changes.push(FieldChange {
                field,
                old: old_value,
                new: new_value,
            });
        }
    };
    compare(
        "kind",
        old.state.content.kind.clone(),
        new.state.content.kind.clone(),
    );
    compare(
        "title",
        old.state.content.title.clone(),
        new.state.content.title.clone(),
    );
    compare(
        "scope",
        old.state.content.scope.clone(),
        new.state.content.scope.clone(),
    );
    compare(
        "status",
        old.state.status.as_str().to_string(),
        new.state.status.as_str().to_string(),
    );
    // A JSON list keeps ["a", "b"] apart from ["a, b"]; a joined string would not.
    compare(
        "aliases",
        aliases_text(&old.state.content.aliases),
        aliases_text(&new.state.content.aliases),
    );
    compare(
        "valid_from",
        time_text(old.state.content.valid_from),
        time_text(new.state.content.valid_from),
    );
    compare(
        "valid_until",
        time_text(old.state.content.valid_until),
        time_text(new.state.content.valid_until),
    );
    compare(
        "action",
        old.change.action.as_str().to_string(),
        new.change.action.as_str().to_string(),
    );
    compare(
        "device",
        old.change.device.clone().unwrap_or_else(|| "-".to_string()),
        new.change.device.clone().unwrap_or_else(|| "-".to_string()),
    );
    compare(
        "restored_from",
        old.change
            .restored_from
            .map(|version| version.to_string())
            .unwrap_or_else(|| "-".to_string()),
        new.change
            .restored_from
            .map(|version| version.to_string())
            .unwrap_or_else(|| "-".to_string()),
    );

    changes
}

pub fn list_changes<T: PartialEq + Clone>(old: &[T], new: &[T]) -> (Vec<T>, Vec<T>) {
    let added = new
        .iter()
        .filter(|item| !old.contains(item))
        .cloned()
        .collect();
    let removed = old
        .iter()
        .filter(|item| !new.contains(item))
        .cloned()
        .collect();

    (added, removed)
}

pub fn link_text(link: &Link) -> String {
    format!("{} → {}", link.link_type, link.target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Action, Change, RecordContent, RecordState};

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn record(title: &str, body: &str, version: i64) -> StoredRecord {
        StoredRecord {
            id: "0123456789".to_string(),
            version,
            current_version: version,
            state: RecordState {
                content: RecordContent {
                    kind: "fact".to_string(),
                    title: title.to_string(),
                    body: body.to_string(),
                    aliases: Vec::new(),
                    scope: "global".to_string(),
                    valid_from: None,
                    valid_until: None,
                },
                status: crate::model::Status::Unverified,
                sources: Vec::new(),
                links: Vec::new(),
            },
            created_at: at("2026-12-01T00:00:00Z"),
            updated_at: at("2026-12-01T00:00:00Z"),
            change: Change {
                action: Action::Add,
                device: Some("seed".to_string()),
                restored_from: None,
            },
        }
    }

    #[test]
    fn body_rows_number_old_and_new_lines() {
        let rows = body_rows("one\ntwo", "zero\none\ntwo");

        assert_eq!(
            rows,
            vec![
                DiffRow::Added {
                    new: 1,
                    text: "zero".to_string()
                },
                DiffRow::Same {
                    old: 1,
                    new: 2,
                    text: "one".to_string()
                },
                DiffRow::Same {
                    old: 2,
                    new: 3,
                    text: "two".to_string()
                },
            ]
        );
    }

    #[test]
    fn replace_lists_removed_then_added_lines() {
        let rows = body_rows("one\ntwo\nthree", "one\n2\nthree");

        assert_eq!(
            rows,
            vec![
                DiffRow::Same {
                    old: 1,
                    new: 1,
                    text: "one".to_string()
                },
                DiffRow::Removed {
                    old: 2,
                    text: "two".to_string()
                },
                DiffRow::Added {
                    new: 2,
                    text: "2".to_string()
                },
                DiffRow::Same {
                    old: 3,
                    new: 3,
                    text: "three".to_string()
                },
            ]
        );
    }

    #[test]
    fn long_unchanged_runs_are_folded() {
        let old: String = (1..=7)
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let rows = body_rows(&old, &old);

        assert_eq!(rows, vec![DiffRow::Folded(7)]);
    }

    #[test]
    fn field_changes_list_only_changed_fields() {
        let old = record("Old", "body", 1);
        let mut new = record("New", "body", 2);
        new.state.content.scope = "github.com/a/b".to_string();
        new.state.status = crate::model::Status::Confirmed;
        new.state.content.valid_until = Some(at("2026-12-20T00:00:00Z"));
        new.change.action = Action::Edit;

        let changes = field_changes(&old, &new);
        let fields: Vec<&str> = changes.iter().map(|change| change.field).collect();

        assert_eq!(
            fields,
            vec!["title", "scope", "status", "valid_until", "action"]
        );
        let title = changes
            .iter()
            .find(|change| change.field == "title")
            .unwrap();
        assert_eq!(title.old, "Old");
        assert_eq!(title.new, "New");
    }

    #[test]
    fn alias_change_is_listed_even_when_the_joined_text_is_equal() {
        let mut old = record("Same", "body", 1);
        old.state.content.aliases = vec!["a".to_string(), "b".to_string()];
        let mut new = record("Same", "body", 2);
        new.state.content.aliases = vec!["a, b".to_string()];

        let changes = field_changes(&old, &new);
        let aliases = changes
            .iter()
            .find(|change| change.field == "aliases")
            .expect("the alias change is listed");

        assert_ne!(aliases.old, aliases.new);
    }

    #[test]
    fn list_changes_finds_added_and_removed() {
        let old = vec!["a".to_string(), "b".to_string()];
        let new = vec!["b".to_string(), "c".to_string()];

        let (added, removed) = list_changes(&old, &new);

        assert_eq!(added, vec!["c".to_string()]);
        assert_eq!(removed, vec!["a".to_string()]);
    }
}
