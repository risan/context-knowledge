use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, Unit};
use serde::{Deserialize, Serialize};

use crate::repo;

pub const CONFLICTS_WITH: &str = "conflicts_with";
pub const SUPERSEDES: &str = "supersedes";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Unverified,
    Confirmed,
    Outdated,
    Conflict,
    Archived,
}

impl Status {
    pub const ALL: [Status; 5] = [
        Status::Unverified,
        Status::Confirmed,
        Status::Outdated,
        Status::Conflict,
        Status::Archived,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Unverified => "unverified",
            Status::Confirmed => "confirmed",
            Status::Outdated => "outdated",
            Status::Conflict => "conflict",
            Status::Archived => "archived",
        }
    }

    pub fn parse(text: &str) -> Option<Status> {
        match text {
            "unverified" => Some(Status::Unverified),
            "confirmed" => Some(Status::Confirmed),
            "outdated" => Some(Status::Outdated),
            "conflict" => Some(Status::Conflict),
            "archived" => Some(Status::Archived),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    User,
    Assistant,
    Tool,
}

impl Author {
    pub fn as_str(&self) -> &'static str {
        match self {
            Author::User => "user",
            Author::Assistant => "assistant",
            Author::Tool => "tool",
        }
    }

    pub fn parse(text: &str) -> Option<Author> {
        match text {
            "user" => Some(Author::User),
            "assistant" => Some(Author::Assistant),
            "tool" => Some(Author::Tool),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Harness {
    Claude,
    Codex,
    Omp,
    Opencode,
    Agy,
}

impl Harness {
    pub const ALL: [Harness; 5] = [
        Harness::Claude,
        Harness::Codex,
        Harness::Omp,
        Harness::Opencode,
        Harness::Agy,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Harness::Claude => "claude",
            Harness::Codex => "codex",
            Harness::Omp => "omp",
            Harness::Opencode => "opencode",
            Harness::Agy => "agy",
        }
    }

    pub fn parse(text: &str) -> Option<Harness> {
        match text {
            "claude" => Some(Harness::Claude),
            "codex" => Some(Harness::Codex),
            "omp" => Some(Harness::Omp),
            "opencode" => Some(Harness::Opencode),
            "agy" => Some(Harness::Agy),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub author: Author,
    pub at: Option<Timestamp>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    pub author: Author,
    pub at: Option<Timestamp>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Source {
    Session {
        harness: String,
        session: String,
        quotes: Vec<Quote>,
        added_at: Timestamp,
    },
    Owner {
        note: Option<String>,
        added_at: Timestamp,
    },
    Client {
        device: String,
        added_at: Timestamp,
    },
    RepoCheck {
        repo: String,
        commit: String,
        paths: Vec<String>,
        result: String,
        added_at: Timestamp,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    #[serde(rename = "type")]
    pub link_type: String,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RecordContent {
    pub kind: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub scope: String,
    #[serde(default)]
    pub valid_from: Option<Timestamp>,
    #[serde(default)]
    pub valid_until: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordState {
    pub content: RecordContent,
    pub status: Status,
    pub sources: Vec<Source>,
    pub links: Vec<Link>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Add,
    Edit,
    Confirm,
    Restore,
    Link,
    Extract,
    Correct,
    Consolidate,
    Check,
    Revert,
}

impl Action {
    pub fn as_str(&self) -> &'static str {
        match self {
            Action::Add => "add",
            Action::Edit => "edit",
            Action::Confirm => "confirm",
            Action::Restore => "restore",
            Action::Link => "link",
            Action::Extract => "extract",
            Action::Correct => "correct",
            Action::Consolidate => "consolidate",
            Action::Check => "check",
            Action::Revert => "revert",
        }
    }

    pub fn parse(text: &str) -> Option<Action> {
        match text {
            "add" => Some(Action::Add),
            "edit" => Some(Action::Edit),
            "confirm" => Some(Action::Confirm),
            "restore" => Some(Action::Restore),
            "link" => Some(Action::Link),
            "extract" => Some(Action::Extract),
            "correct" => Some(Action::Correct),
            "consolidate" => Some(Action::Consolidate),
            "check" => Some(Action::Check),
            "revert" => Some(Action::Revert),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub action: Action,
    pub device: Option<String>,
    pub restored_from: Option<i64>,
}

pub fn now() -> Timestamp {
    Timestamp::now()
        .round(Unit::Second)
        .expect("rounding to a whole second cannot fail")
}

pub fn normalize_key(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn parse_time_input(text: &str) -> Result<Timestamp, String> {
    let trimmed = text.trim();

    if let Ok(timestamp) = trimmed.parse::<Timestamp>() {
        return timestamp
            .round(Unit::Second)
            .map_err(|error| format!("invalid time {trimmed:?}: {error}"));
    }

    if let Ok(date) = trimmed.parse::<Date>() {
        let zoned = date
            .to_zoned_datetime(TimeZone::UTC)
            .map_err(|error| format!("invalid time {trimmed:?}: {error}"))?;

        return Ok(zoned.timestamp());
    }

    Err(format!(
        "invalid time {trimmed:?}: expected RFC 3339 or YYYY-MM-DD"
    ))
}

pub fn validate_link_type(text: &str) -> Result<String, String> {
    let trimmed = text.trim();
    let length = trimmed.chars().count();
    if length == 0 || length > 64 {
        return Err("link type must be 1 to 64 characters".to_string());
    }
    if trimmed.contains(char::is_whitespace) {
        return Err("link type must not contain whitespace".to_string());
    }

    Ok(trimmed.to_string())
}

fn round_seconds(timestamp: Timestamp, field: &str) -> Result<Timestamp, String> {
    timestamp
        .round(Unit::Second)
        .map_err(|error| format!("{field}: {error}"))
}

impl RecordContent {
    pub fn normalize(self) -> Result<RecordContent, String> {
        let kind = self.kind.trim().to_string();
        if kind.is_empty() || kind.chars().count() > 64 || kind.contains(char::is_control) {
            return Err("kind must be 1 to 64 characters without control characters".to_string());
        }

        let title = self.title.trim().to_string();
        let title_length = title.chars().count();
        if title_length == 0 || title_length > 300 {
            return Err("title must be 1 to 300 characters".to_string());
        }
        if title.contains('\n') || title.contains('\r') {
            return Err("title must not contain a newline".to_string());
        }

        let body = self.body.trim_end().to_string();
        if body.len() > 100_000 {
            return Err("body must be at most 100000 bytes".to_string());
        }

        let mut aliases: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for alias in self.aliases {
            let alias = alias.trim().to_string();
            if alias.is_empty() {
                continue;
            }
            if alias.chars().count() > 200 || alias.contains('\n') || alias.contains('\r') {
                return Err("alias must be 1 to 200 characters without a newline".to_string());
            }
            if seen.insert(normalize_key(&alias)) {
                aliases.push(alias);
            }
        }
        if aliases.len() > 50 {
            return Err("aliases must be at most 50".to_string());
        }

        let scope_text = self.scope.trim();
        let scope = if scope_text == "global" {
            "global".to_string()
        } else {
            repo::canonical_identity(scope_text)
                .ok_or_else(|| format!("scope {scope_text:?} is not global or a repo identity"))?
        };

        let valid_from = self
            .valid_from
            .map(|value| round_seconds(value, "valid_from"))
            .transpose()?;
        let valid_until = self
            .valid_until
            .map(|value| round_seconds(value, "valid_until"))
            .transpose()?;
        if let (Some(from), Some(until)) = (valid_from, valid_until)
            && from > until
        {
            return Err("valid_until must not be before valid_from".to_string());
        }

        Ok(RecordContent {
            kind,
            title,
            body,
            aliases,
            scope,
            valid_from,
            valid_until,
        })
    }

    pub fn same_claim(&self, other: &RecordContent) -> bool {
        self.kind == other.kind
            && self.title == other.title
            && self.body == other.body
            && self.scope == other.scope
            && self.valid_from == other.valid_from
            && self.valid_until == other.valid_until
    }
}

impl RecordState {
    pub fn new_from_client(content: RecordContent, device: &str, now: Timestamp) -> RecordState {
        RecordState {
            content,
            status: Status::Unverified,
            sources: vec![Source::Client {
                device: device.to_string(),
                added_at: now,
            }],
            links: Vec::new(),
        }
    }

    pub fn client_edit(&self, content: RecordContent, device: &str, now: Timestamp) -> RecordState {
        let status = if self.content.same_claim(&content) {
            self.status
        } else {
            Status::Unverified
        };

        let mut sources = self.sources.clone();
        let has_client = sources.iter().any(|source| {
            matches!(
                source,
                Source::Client { device: existing, .. } if existing == device
            )
        });
        if !has_client {
            sources.push(Source::Client {
                device: device.to_string(),
                added_at: now,
            });
        }

        RecordState {
            content,
            status,
            sources,
            links: self.links.clone(),
        }
    }

    pub fn owner_edit(&self, content: RecordContent, now: Timestamp) -> RecordState {
        let mut sources = self.sources.clone();
        sources.push(Source::Owner {
            note: None,
            added_at: now,
        });

        RecordState {
            content,
            status: Status::Confirmed,
            sources,
            links: self.links.clone(),
        }
    }

    pub fn owner_confirm(&self, note: Option<String>, now: Timestamp) -> RecordState {
        let mut sources = self.sources.clone();
        sources.push(Source::Owner {
            note,
            added_at: now,
        });

        RecordState {
            content: self.content.clone(),
            status: Status::Confirmed,
            sources,
            links: self.links.clone(),
        }
    }

    pub fn with_link(&self, link: Link) -> RecordState {
        let mut links = self.links.clone();
        if !links.contains(&link) {
            links.push(link);
        }

        RecordState {
            content: self.content.clone(),
            status: self.status,
            sources: self.sources.clone(),
            links,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(kind: &str, title: &str, body: &str) -> RecordContent {
        RecordContent {
            kind: kind.to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn normalize_canonicalizes_scope() {
        let mut c = content("fact", "Title", "body");
        c.scope = "GitHub.com/X.git".to_string();

        assert_eq!(c.normalize().unwrap().scope, "github.com/x");

        let mut global = content("fact", "Title", "body");
        global.scope = "global".to_string();
        assert_eq!(global.normalize().unwrap().scope, "global");
    }

    #[test]
    fn harness_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&Harness::Opencode).unwrap(),
            "\"opencode\""
        );
        assert_eq!(
            serde_json::from_str::<Harness>("\"opencode\"").unwrap(),
            Harness::Opencode
        );

        let names: Vec<&str> = Harness::ALL.iter().map(Harness::as_str).collect();
        assert_eq!(names, ["claude", "codex", "omp", "opencode", "agy"]);
        for harness in Harness::ALL {
            assert_eq!(Harness::parse(harness.as_str()), Some(harness));
        }

        assert_eq!(Harness::parse("vim"), None);
        assert!(serde_json::from_str::<Harness>("\"vim\"").is_err());
    }

    #[test]
    fn author_as_str_and_parse_round_trip() {
        assert_eq!(Author::User.as_str(), "user");
        assert_eq!(Author::Assistant.as_str(), "assistant");
        assert_eq!(Author::Tool.as_str(), "tool");
        for author in [Author::User, Author::Assistant, Author::Tool] {
            assert_eq!(Author::parse(author.as_str()), Some(author));
        }

        assert_eq!(Author::parse("system"), None);
    }

    #[test]
    fn action_extract_round_trips() {
        assert_eq!(Action::Extract.as_str(), "extract");
        assert_eq!(Action::parse("extract"), Some(Action::Extract));
    }

    #[test]
    fn action_correct_round_trips() {
        assert_eq!(Action::Correct.as_str(), "correct");
        assert_eq!(Action::parse("correct"), Some(Action::Correct));
        assert_eq!(
            serde_json::to_string(&Action::Correct).unwrap(),
            "\"correct\""
        );
    }

    #[test]
    fn consolidation_actions_round_trip() {
        for (action, name) in [
            (Action::Consolidate, "consolidate"),
            (Action::Check, "check"),
            (Action::Revert, "revert"),
        ] {
            assert_eq!(action.as_str(), name);
            assert_eq!(Action::parse(name), Some(action));
            assert_eq!(
                serde_json::to_string(&action).unwrap(),
                format!("\"{name}\"")
            );
            assert_eq!(
                serde_json::from_str::<Action>(&format!("\"{name}\"")).unwrap(),
                action
            );
        }
    }

    #[test]
    fn status_round_trips_as_snake_case() {
        assert_eq!(Status::Unverified.as_str(), "unverified");
        assert_eq!(
            serde_json::to_string(&Status::Conflict).unwrap(),
            "\"conflict\""
        );
        assert_eq!(Status::parse("archived"), Some(Status::Archived));
        assert_eq!(Status::parse("nope"), None);
        assert_eq!(Status::ALL.len(), 5);
    }

    #[test]
    fn source_variants_serialize_with_type_tag() {
        let added = at("2026-12-01T00:00:00Z");

        let client = Source::Client {
            device: "laptop".into(),
            added_at: added,
        };
        assert_eq!(
            serde_json::to_string(&client).unwrap(),
            "{\"type\":\"client\",\"device\":\"laptop\",\"added_at\":\"2026-12-01T00:00:00Z\"}"
        );

        let owner = Source::Owner {
            note: None,
            added_at: added,
        };
        assert_eq!(
            serde_json::to_string(&owner).unwrap(),
            "{\"type\":\"owner\",\"note\":null,\"added_at\":\"2026-12-01T00:00:00Z\"}"
        );

        let session = Source::Session {
            harness: "claude".into(),
            session: "s1".into(),
            quotes: vec![Quote {
                author: Author::User,
                at: Some(added),
                text: "hi".into(),
            }],
            added_at: added,
        };
        assert_eq!(
            serde_json::to_string(&session).unwrap(),
            "{\"type\":\"session\",\"harness\":\"claude\",\"session\":\"s1\",\"quotes\":[{\"author\":\"user\",\"at\":\"2026-12-01T00:00:00Z\",\"text\":\"hi\"}],\"added_at\":\"2026-12-01T00:00:00Z\"}"
        );

        let repo_check = Source::RepoCheck {
            repo: "github.com/a/b".into(),
            commit: "abc".into(),
            paths: vec!["src".into()],
            result: "pass".into(),
            added_at: added,
        };
        assert_eq!(
            serde_json::to_string(&repo_check).unwrap(),
            "{\"type\":\"repo_check\",\"repo\":\"github.com/a/b\",\"commit\":\"abc\",\"paths\":[\"src\"],\"result\":\"pass\",\"added_at\":\"2026-12-01T00:00:00Z\"}"
        );
    }

    #[test]
    fn normalize_trims_and_dedupes_aliases() {
        let mut c = content("fact", " Title ", "body  ");
        c.aliases = vec![" A ".into(), "a".into(), "".into(), "b".into()];

        let normalized = c.normalize().unwrap();

        assert_eq!(normalized.aliases, vec!["A", "b"]);
        assert_eq!(normalized.title, "Title");
        assert_eq!(normalized.body, "body");
    }

    #[test]
    fn normalize_rejects_bad_fields() {
        let empty_title = content("fact", "", "body");
        assert!(empty_title.normalize().unwrap_err().contains("title"));

        let newline_title = content("fact", "a\nb", "body");
        assert!(newline_title.normalize().unwrap_err().contains("title"));

        let long_title = content("fact", &"a".repeat(301), "body");
        assert!(long_title.normalize().unwrap_err().contains("title"));

        let mut bad_scope = content("fact", "title", "body");
        bad_scope.scope = "https://github.com/x".into();
        assert!(bad_scope.normalize().unwrap_err().contains("scope"));

        let mut bad_window = content("fact", "title", "body");
        bad_window.valid_from = Some(at("2026-12-02T00:00:00Z"));
        bad_window.valid_until = Some(at("2026-12-01T00:00:00Z"));
        assert!(bad_window.normalize().unwrap_err().contains("valid_until"));
    }

    #[test]
    fn parse_time_input_accepts_date_and_rfc3339() {
        assert_eq!(
            parse_time_input("2026-12-20").unwrap().to_string(),
            "2026-12-20T00:00:00Z"
        );
        assert_eq!(
            parse_time_input("2026-12-20T10:00:00+02:00")
                .unwrap()
                .to_string(),
            "2026-12-20T08:00:00Z"
        );

        let error = parse_time_input("20-12-2026").unwrap_err();
        assert!(error.contains("20-12-2026"));
    }

    #[test]
    fn client_edit_of_claim_sets_unverified() {
        let now = at("2026-12-01T00:00:00Z");
        let state = RecordState::new_from_client(content("fact", "Title", "one"), "dev", now)
            .owner_confirm(Some("ok".into()), now);

        let edited = state.client_edit(content("fact", "Title", "two"), "dev", now);

        assert_eq!(edited.status, Status::Unverified);
    }

    #[test]
    fn client_edit_of_aliases_only_keeps_status() {
        let now = at("2026-12-01T00:00:00Z");
        let state = RecordState::new_from_client(content("fact", "Title", "one"), "dev", now)
            .owner_confirm(None, now);

        let mut changed = content("fact", "Title", "one");
        changed.aliases = vec!["alias".into()];

        let edited = state.client_edit(changed, "dev", now);

        assert_eq!(edited.status, Status::Confirmed);
    }

    #[test]
    fn client_edit_adds_client_source_once_per_device() {
        let now = at("2026-12-01T00:00:00Z");
        let state = RecordState {
            content: content("fact", "Title", "one"),
            status: Status::Unverified,
            sources: Vec::new(),
            links: Vec::new(),
        };

        let once = state.client_edit(content("fact", "Title", "two"), "dev", now);
        let twice = once.client_edit(content("fact", "Title", "three"), "dev", now);

        assert_eq!(once.sources.len(), 1);
        assert_eq!(twice.sources.len(), 1);
        assert_eq!(
            twice.sources[0],
            Source::Client {
                device: "dev".into(),
                added_at: now
            }
        );
    }

    #[test]
    fn owner_confirm_sets_confirmed_and_appends_owner_source() {
        let now = at("2026-12-01T00:00:00Z");
        let state = RecordState::new_from_client(content("fact", "Title", "one"), "dev", now);

        let confirmed = state.owner_confirm(Some("checked".into()), now);

        assert_eq!(confirmed.status, Status::Confirmed);
        assert_eq!(
            confirmed.sources.last().unwrap(),
            &Source::Owner {
                note: Some("checked".into()),
                added_at: now
            }
        );
    }

    #[test]
    fn owner_edit_confirms_and_adds_an_owner_source() {
        let now = at("2026-12-01T00:00:00Z");
        let link = Link {
            link_type: "consumes".into(),
            target: "0123456789".into(),
        };
        let state = RecordState::new_from_client(content("fact", "Title", "one"), "dev", now)
            .with_link(link.clone());

        let edited = state.owner_edit(content("fact", "Title", "two"), now);

        assert_eq!(edited.status, Status::Confirmed);
        assert_eq!(edited.content.body, "two");
        assert_eq!(
            edited.sources.last().unwrap(),
            &Source::Owner {
                note: None,
                added_at: now
            }
        );
        assert_eq!(edited.sources.len(), state.sources.len() + 1);
        assert_eq!(edited.links, vec![link]);
    }

    #[test]
    fn with_link_is_idempotent() {
        let now = at("2026-12-01T00:00:00Z");
        let state = RecordState::new_from_client(content("fact", "Title", "one"), "dev", now);
        let link = Link {
            link_type: "consumes".into(),
            target: "0123456789".into(),
        };

        let once = state.with_link(link.clone());
        let twice = once.with_link(link);

        assert_eq!(twice.links.len(), 1);
    }

    #[test]
    fn validate_link_type_rejects_whitespace_and_empty() {
        assert!(validate_link_type("  ").is_err());
        assert!(validate_link_type("two words").is_err());
        assert_eq!(validate_link_type(" consumes ").unwrap(), "consumes");
        assert!(validate_link_type(&"a".repeat(65)).is_err());
    }
}
