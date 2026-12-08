use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::collect::privacy::{PrivateScan, redact_secrets};
use crate::repo;

pub const GATHER_PROVIDER: &str = "@repo";
pub const EVIDENCE_CHARS: usize = 20_000;
pub const MAX_TERMS: usize = 8;
pub const MAX_PATHS: usize = 8;
pub const FILE_LINES: usize = 200;
pub const LINE_CUT: usize = 300;
pub const MAX_MATCHES: usize = 50;
pub const DIR_ENTRIES: usize = 50;
pub const SCAN_BYTES: usize = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoCheckSpec {
    pub repo: String,
    pub terms: Vec<String>,
    pub paths: Vec<String>,
}

pub fn valid_path(path: &str) -> bool {
    let length = path.chars().count();
    if length == 0 || length > 300 || path.starts_with('/') || path.starts_with('-') {
        return false;
    }
    if path.contains('\\') || path.chars().any(char::is_control) {
        return false;
    }
    if path.split('/').any(|part| part.is_empty() || part == "..") {
        return false;
    }

    true
}

fn valid_term(term: &str) -> bool {
    let length = term.chars().count();
    (2..=100).contains(&length) && !term.chars().any(char::is_control)
}

impl RepoCheckSpec {
    pub fn validate(&self) -> Result<(), String> {
        if !repo::is_repo_identity(&self.repo) {
            return Err(format!("{:?} is not a repo identity", self.repo));
        }
        if self.terms.is_empty() || self.terms.len() > MAX_TERMS {
            return Err(format!("terms must be 1 to {MAX_TERMS}"));
        }
        for term in &self.terms {
            let term = term.trim();
            if !valid_term(term) {
                return Err(format!(
                    "term {term:?} must be 2 to 100 characters without control characters"
                ));
            }
        }
        if self.paths.len() > MAX_PATHS {
            return Err(format!("paths must be at most {MAX_PATHS}"));
        }
        for path in &self.paths {
            if !valid_path(path) {
                return Err(format!("{path:?} is not a relative repository path"));
            }
        }

        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceFile {
    pub path: String,
    /// One of `file`, `dir`, `missing` or `binary`.
    pub kind: String,
    pub lines: Vec<(u32, String)>,
    pub entries: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceMatch {
    pub path: String,
    pub line: u32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    pub repo: String,
    /// The default branch's commit, 40 hex characters.
    pub commit: String,
    pub committed_at: Timestamp,
    pub files: Vec<EvidenceFile>,
    pub matches: Vec<EvidenceMatch>,
    pub truncated: bool,
}

fn evidence_chars(evidence: &Evidence) -> usize {
    serde_json::to_string(evidence)
        .map(|text| text.chars().count())
        .unwrap_or(usize::MAX)
}

impl Evidence {
    pub fn validate(&self, spec: &RepoCheckSpec) -> Result<(), String> {
        if self.repo != spec.repo {
            return Err(format!(
                "evidence is for {:?}, not {:?}",
                self.repo, spec.repo
            ));
        }
        if self.commit.len() != 40 || !self.commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("commit must be 40 hex characters".to_string());
        }
        for file in &self.files {
            if !valid_path(&file.path) {
                return Err(format!("{:?} is not a relative repository path", file.path));
            }
        }
        for entry in &self.matches {
            if !valid_path(&entry.path) {
                return Err(format!(
                    "{:?} is not a relative repository path",
                    entry.path
                ));
            }
        }
        if evidence_chars(self) > EVIDENCE_CHARS {
            return Err(format!("evidence is larger than {EVIDENCE_CHARS} chars"));
        }

        Ok(())
    }
}

/// Removes the last element of the largest collection until the serialized
/// evidence fits the cap. Every pass shrinks it, so the loop ends.
pub fn trim_evidence(evidence: &mut Evidence) -> Result<(), String> {
    while evidence_chars(evidence) > EVIDENCE_CHARS {
        evidence.truncated = true;
        if evidence.matches.pop().is_some() {
            continue;
        }
        let line = evidence
            .files
            .iter_mut()
            .rev()
            .find(|file| !file.lines.is_empty());
        if let Some(file) = line {
            file.lines.pop();
            continue;
        }
        let entry = evidence
            .files
            .iter_mut()
            .rev()
            .find(|file| !file.entries.is_empty());
        if let Some(file) = entry {
            file.entries.pop();
            continue;
        }
        if evidence.files.pop().is_some() {
            continue;
        }

        return Err(format!("evidence cannot fit {EVIDENCE_CHARS} chars"));
    }

    Ok(())
}

/// Scans a whole file with one private scanner, line by line, so line numbers
/// stay aligned with the file and a `<private>` block spanning many lines is
/// removed as a whole. A removed line becomes `""`.
pub fn clean_lines(blob: &[u8]) -> Option<Vec<String>> {
    if blob.len() > SCAN_BYTES || blob.contains(&0) {
        return None;
    }

    let text = String::from_utf8_lossy(blob);
    let replacements = text
        .chars()
        .filter(|character| *character == '\u{fffd}')
        .count();
    if replacements * 100 > text.chars().count() {
        return None;
    }

    let mut scan = PrivateScan::default();
    let mut lines = Vec::new();
    for line in text.lines() {
        lines.push(redact_secrets(&scan.strip(line)));
    }

    Some(lines)
}

pub fn base64_only(text: &str) -> bool {
    let text = text.trim();

    text.chars().count() >= 40
        && text.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '/' | '=')
        })
}

/// Parses `git grep -z` output: `<sha>:<path>\0<line>\0<text>\n` per match.
pub fn parse_grep_output(output: &[u8]) -> Vec<(String, u32, String)> {
    let mut matches = Vec::new();
    for record in output.split(|byte| *byte == b'\n') {
        if record.is_empty() {
            continue;
        }
        let mut fields = record.splitn(3, |byte| *byte == 0);
        let (Some(head), Some(line), Some(text)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Ok(head) = std::str::from_utf8(head) else {
            continue;
        };
        let Some((_, path)) = head.split_once(':') else {
            continue;
        };
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        let Ok(line) = line.parse::<u32>() else {
            continue;
        };
        let text = String::from_utf8_lossy(text).to_string();
        matches.push((path.to_string(), line, text));
    }

    matches
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn spec() -> RepoCheckSpec {
        RepoCheckSpec {
            repo: "github.com/acme/api".to_string(),
            terms: vec!["port".to_string()],
            paths: vec!["config.toml".to_string()],
        }
    }

    fn evidence(lines: Vec<(u32, String)>, matches: Vec<EvidenceMatch>) -> Evidence {
        Evidence {
            repo: "github.com/acme/api".to_string(),
            commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
            committed_at: at("2026-12-01T00:00:00Z"),
            files: vec![EvidenceFile {
                path: "config.toml".to_string(),
                kind: "file".to_string(),
                lines,
                entries: Vec::new(),
            }],
            matches,
            truncated: false,
        }
    }

    #[test]
    fn spec_validation_refuses_unsafe_terms_and_paths() {
        assert!(spec().validate().is_ok());

        let mut bad_repo = spec();
        bad_repo.repo = "https://github.com/acme/api".to_string();
        assert!(bad_repo.validate().is_err());

        let mut no_terms = spec();
        no_terms.terms.clear();
        assert!(no_terms.validate().is_err());

        let mut short = spec();
        short.terms = vec!["x".to_string()];
        assert!(short.validate().is_err());

        let mut nine = spec();
        nine.terms = vec!["port".to_string(); 9];
        assert!(nine.validate().is_err());

        for path in ["../x", "/etc/passwd", "-x", "a\\b", "a//b", "x/", ""] {
            let mut bad = spec();
            bad.paths = vec![path.to_string()];
            assert!(bad.validate().is_err(), "{path:?} was accepted");
        }

        let mut nine = spec();
        nine.paths = vec!["a".to_string(); 9];
        assert!(nine.validate().is_err());
    }

    #[test]
    fn evidence_validation_enforces_repo_commit_and_size() {
        let mut good = evidence(vec![(1, "port = 7878".to_string())], Vec::new());
        assert_eq!(good.validate(&spec()), Ok(()));

        good.repo = "github.com/acme/other".to_string();
        assert!(good.validate(&spec()).is_err());

        let mut short = evidence(Vec::new(), Vec::new());
        short.commit = "abc".to_string();
        assert!(short.validate(&spec()).is_err());

        let mut bad_path = evidence(Vec::new(), Vec::new());
        bad_path.files[0].path = "../x".to_string();
        assert!(bad_path.validate(&spec()).is_err());

        let too_big = evidence(vec![(1, "x".repeat(EVIDENCE_CHARS + 100))], Vec::new());
        assert!(too_big.validate(&spec()).is_err());
    }

    #[test]
    fn grep_output_parses_paths_with_colons() {
        let output =
            b"0123456789abcdef0123456789abcdef01234567:a:b/config.toml\x001\x00port = 7878\n";

        let parsed = parse_grep_output(output);

        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0, "a:b/config.toml");
        assert_eq!(parsed[0].1, 1);
        assert_eq!(parsed[0].2, "port = 7878");
        assert!(parse_grep_output(b"").is_empty());
    }

    #[test]
    fn clean_lines_scans_the_whole_file() {
        let mut lines = vec!["start", "before", "a <private>"];
        lines.extend(std::iter::repeat_n("secret", 256));
        lines.push("end</private> after");
        let text = format!("{}\n", lines.join("\n"));

        let cleaned = clean_lines(text.as_bytes()).unwrap();

        assert_eq!(cleaned.len(), lines.len());
        assert_eq!(cleaned[0], "start");
        assert_eq!(cleaned[2], "a ");
        for (index, line) in cleaned.iter().enumerate().take(259).skip(3) {
            assert_eq!(line, "", "line {}", index + 1);
        }
        assert_eq!(cleaned[259], " after");

        assert!(clean_lines(&vec![b'x'; SCAN_BYTES + 1]).is_none());
        assert!(clean_lines(b"abc\0def").is_none());
        assert!(clean_lines(&[0xff, 0xfe, 0xfd, 0xfc]).is_none());
    }

    #[test]
    fn matches_come_from_cleaned_lines() {
        let mut lines = vec!["start".to_string()];
        lines.push("a <private>".to_string());
        lines.extend(std::iter::repeat_n("secret".to_string(), 256));
        lines.push("end</private> after".to_string());
        lines.push("key = sk-abcdefghijklmnopqrstuvwx".to_string());
        let text = format!("{}\n", lines.join("\n"));
        let cleaned = clean_lines(text.as_bytes()).unwrap();

        assert_eq!(cleaned[249], "", "a match inside the block was kept");
        assert!(cleaned[259].contains("[redacted api-key]"));
        assert!(!cleaned[259].contains("sk-"));
    }

    #[test]
    fn evidence_is_redacted_and_trimmed() {
        let text = "key = sk-abcdefghijklmnopqrstuvwx\n-----BEGIN PRIVATE KEY-----\nMIIEvQ\n-----END PRIVATE KEY-----\nlast\n";
        let cleaned = clean_lines(text.as_bytes()).unwrap();

        assert!(cleaned[0].contains("[redacted api-key]"));
        assert!(!cleaned.iter().any(|line| line.contains("MIIEvQ")));
        assert!(cleaned[1].contains("[redacted private-key]"));

        assert!(base64_only(&"A".repeat(50)));
        assert!(!base64_only("port = 7878"));
        assert!(!base64_only(&"A".repeat(10)));

        let matches: Vec<EvidenceMatch> = (0..100)
            .map(|index| EvidenceMatch {
                path: "config.toml".to_string(),
                line: index as u32,
                text: "y".repeat(LINE_CUT),
            })
            .collect();
        let mut big = evidence(Vec::new(), matches);
        trim_evidence(&mut big).unwrap();
        assert!(big.truncated);
        assert!(evidence_chars(&big) <= EVIDENCE_CHARS);
    }

    #[test]
    fn oversized_directory_evidence_is_trimmed() {
        let entries: Vec<String> = (0..50).map(|_| "d".repeat(LINE_CUT)).collect();
        let mut big = Evidence {
            repo: "github.com/acme/api".to_string(),
            commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
            committed_at: at("2026-12-01T00:00:00Z"),
            files: vec![
                EvidenceFile {
                    path: "a".to_string(),
                    kind: "dir".to_string(),
                    lines: Vec::new(),
                    entries: entries.clone(),
                },
                EvidenceFile {
                    path: "b".to_string(),
                    kind: "dir".to_string(),
                    lines: Vec::new(),
                    entries,
                },
            ],
            matches: Vec::new(),
            truncated: false,
        };

        trim_evidence(&mut big).unwrap();

        assert!(big.truncated);
        assert!(evidence_chars(&big) <= EVIDENCE_CHARS);
    }
}
