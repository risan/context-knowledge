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
/// Matching lines taken from one file, so one file cannot fill the evidence.
pub const FILE_MATCHES: usize = 5;
/// Checkouts one worker may read. A check for a repository not listed waits, and
/// every listed checkout is walked for each gathering step, so this is far below
/// what a filesystem can hold.
pub const MAX_CHECK_REPOS: usize = 64;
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

/// Parses `git grep -l -z` output: `<sha>:<path>\0` per matching file.
pub fn parse_grep_files(output: &[u8]) -> Vec<String> {
    output
        .split(|byte| *byte == 0)
        .filter_map(|entry| std::str::from_utf8(entry).ok())
        .filter_map(|entry| entry.split_once(':'))
        .map(|(_, path)| path.to_string())
        .collect()
}

/// The 1-based numbers and text of the first `limit` cleaned lines holding a
/// term, ignoring case. `terms` are lowercase. Lines emptied by cleaning or
/// holding only base64 never match.
fn matching_lines(cleaned: &[String], terms: &[String], limit: usize) -> Vec<(u32, String)> {
    cleaned
        .iter()
        .enumerate()
        .filter(|(_, text)| !text.is_empty() && !base64_only(text))
        .filter(|(_, text)| {
            let lower = text.to_lowercase();
            terms.iter().any(|term| lower.contains(term.as_str()))
        })
        .take(limit)
        .map(|(index, text)| (index as u32 + 1, cut_line(text)))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckRepo {
    pub identity: String,
    pub dir: std::path::PathBuf,
}

/// The only way this module runs git. It never inherits a `GIT_*` variable, so
/// a `GIT_DIR` in the worker cannot point the gather at another repository, and
/// it reads one commit's objects, never the working tree or another branch.
fn git(
    dir: &std::path::Path,
    args: &[&str],
    deadline: std::time::Instant,
) -> Result<(i32, Vec<u8>), String> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero() {
        return Err("the repo check ran out of time".to_string());
    }
    let mut command = Command::new("git");
    command
        .args([
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "log.showSignature=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-C",
        ])
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(key);
        }
    }
    crate::providers::cli::isolate(&mut command);
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .process_group(0);
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                return Err(std::io::Error::last_os_error());
            }

            Ok(())
        });
    }
    let child = command
        .spawn()
        .map_err(|error| format!("cannot run git: {error}"))?;
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
    let finished = crate::providers::cli::supervise(child, "", seconds.max(1))?;
    if finished.overflow {
        return Err("git output is larger than the limit".to_string());
    }

    Ok((finished.status.code().unwrap_or(-1), finished.stdout))
}

fn stdout_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

fn check_identity(dir: &std::path::Path, deadline: std::time::Instant) -> Result<String, String> {
    let (code, stdout) = git(dir, &["remote", "get-url", "origin"], deadline)?;
    if code != 0 {
        return Err(format!(
            "check repo {} has no origin remote identity",
            dir.display()
        ));
    }
    repo::normalize_remote(&stdout_text(&stdout))
        .ok_or_else(|| format!("check repo {} has no origin remote identity", dir.display()))
}

pub fn resolve_check_repos(dirs: &[std::path::PathBuf]) -> Result<Vec<CheckRepo>, String> {
    if dirs.len() > MAX_CHECK_REPOS {
        return Err(format!(
            "at most {MAX_CHECK_REPOS} check repositories are supported"
        ));
    }
    let mut repos: Vec<CheckRepo> = Vec::new();
    for dir in dirs {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let identity = check_identity(dir, deadline)?;
        if repos.iter().any(|repo| repo.identity == identity) {
            return Err(format!(
                "check repo {} is listed twice as {identity}",
                dir.display()
            ));
        }
        repos.push(CheckRepo {
            identity,
            dir: dir.clone(),
        });
    }

    Ok(repos)
}

fn git_failure(code: i32, stderr: &[u8]) -> String {
    format!(
        "git exited {code}: {}",
        String::from_utf8_lossy(stderr).trim()
    )
}

fn commit_time(
    dir: &std::path::Path,
    sha: &str,
    deadline: std::time::Instant,
) -> Result<Timestamp, String> {
    let (code, stdout) = git(dir, &["cat-file", "commit", sha], deadline)?;
    if code != 0 {
        return Err(format!("cannot read commit {sha}"));
    }
    let text = String::from_utf8_lossy(&stdout).to_string();
    let line = text
        .lines()
        .find(|line| line.starts_with("committer "))
        .ok_or_else(|| format!("commit {sha} has no committer line"))?;
    let rest = &line["committer ".len()..];
    let (before_offset, _offset) = rest
        .rsplit_once(' ')
        .ok_or_else(|| "the committer line is malformed".to_string())?;
    let (_, epoch) = before_offset
        .rsplit_once(' ')
        .ok_or_else(|| "the committer line is malformed".to_string())?;
    let seconds: i64 = epoch
        .parse()
        .map_err(|_| "the committer time is not an epoch".to_string())?;
    Timestamp::from_second(seconds).map_err(|error| error.to_string())
}

fn cut_line(text: &str) -> String {
    text.chars().take(LINE_CUT).collect()
}

fn file_evidence(
    dir: &std::path::Path,
    sha: &str,
    path: &str,
    deadline: std::time::Instant,
) -> Result<(EvidenceFile, Option<Vec<String>>), String> {
    let object = format!("{sha}:{path}");
    let (code, stdout) = git(dir, &["cat-file", "-t", &object], deadline)?;
    if code != 0 {
        return Ok((
            EvidenceFile {
                path: path.to_string(),
                kind: "missing".to_string(),
                lines: Vec::new(),
                entries: Vec::new(),
            },
            None,
        ));
    }
    let kind = stdout_text(&stdout);
    if kind == "tree" {
        let (code, stdout) = git(dir, &["ls-tree", "--name-only", "-z", &object], deadline)?;
        if code != 0 {
            return Ok((
                EvidenceFile {
                    path: path.to_string(),
                    kind: "missing".to_string(),
                    lines: Vec::new(),
                    entries: Vec::new(),
                },
                None,
            ));
        }
        let entries: Vec<String> = stdout
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .take(DIR_ENTRIES)
            .map(|entry| cut_line(&String::from_utf8_lossy(entry)))
            .collect();

        return Ok((
            EvidenceFile {
                path: path.to_string(),
                kind: "dir".to_string(),
                lines: Vec::new(),
                entries,
            },
            None,
        ));
    }

    // A file too large to scan whole gives no excerpt and no matches; reading
    // it would only hit the output limit and fail the whole gather.
    let (code, stdout) = git(dir, &["cat-file", "-s", &object], deadline)?;
    let size: Option<usize> = stdout_text(&stdout).parse().ok();
    if code == 0 && size.is_some_and(|size| size > SCAN_BYTES) {
        return Ok((
            EvidenceFile {
                path: path.to_string(),
                kind: "binary".to_string(),
                lines: Vec::new(),
                entries: Vec::new(),
            },
            None,
        ));
    }
    let (code, stdout) = git(dir, &["cat-file", "blob", &object], deadline)?;
    if code != 0 {
        return Ok((
            EvidenceFile {
                path: path.to_string(),
                kind: "missing".to_string(),
                lines: Vec::new(),
                entries: Vec::new(),
            },
            None,
        ));
    }
    let Some(cleaned) = clean_lines(&stdout) else {
        return Ok((
            EvidenceFile {
                path: path.to_string(),
                kind: "binary".to_string(),
                lines: Vec::new(),
                entries: Vec::new(),
            },
            None,
        ));
    };
    let lines: Vec<(u32, String)> = cleaned
        .iter()
        .take(FILE_LINES)
        .enumerate()
        .filter(|(_, line)| !line.is_empty())
        .map(|(index, line)| (index as u32 + 1, cut_line(line)))
        .collect();

    Ok((
        EvidenceFile {
            path: path.to_string(),
            kind: "file".to_string(),
            lines,
            entries: Vec::new(),
        },
        Some(cleaned),
    ))
}

pub fn gather(
    repo: &CheckRepo,
    spec: &RepoCheckSpec,
    timeout_secs: u64,
) -> Result<Evidence, String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs.max(1));
    spec.validate()?;
    if check_identity(&repo.dir, deadline)? != spec.repo {
        return Err(format!(
            "check repo {} is no longer {}",
            repo.dir.display(),
            spec.repo
        ));
    }
    let (code, stdout) = git(&repo.dir, &["rev-parse", "--show-toplevel"], deadline)?;
    if code != 0 {
        return Err(format!("{} is not a git checkout", repo.dir.display()));
    }
    let top = std::path::PathBuf::from(stdout_text(&stdout));

    let (code, stdout) = git(
        &top,
        &[
            "config",
            "--get-regexp",
            "^(extensions\\.partialclone|remote\\..*\\.promisor)$",
        ],
        deadline,
    )?;
    if code == 0 && !stdout.is_empty() {
        return Err(format!(
            "{} is a partial clone; repo checks need a full clone, because reading a missing object would fetch it",
            top.display()
        ));
    }
    if code != 0 && code != 1 {
        return Err(format!("cannot read the git config of {}", top.display()));
    }

    let (code, stdout) = git(
        &top,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "refs/remotes/origin/HEAD^{commit}",
        ],
        deadline,
    )?;
    if code != 0 {
        return Err(format!(
            "{}: origin/HEAD is not set; run git -C {} remote set-head origin --auto",
            top.display(),
            top.display()
        ));
    }
    let sha = stdout_text(&stdout);
    let committed_at = commit_time(&top, &sha, deadline)?;

    let mut files = Vec::new();
    let mut cleaned_files: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for path in &spec.paths {
        let (file, cleaned) = file_evidence(&top, &sha, path, deadline)?;
        if let Some(cleaned) = cleaned {
            cleaned_files.insert(path.clone(), cleaned);
        }
        files.push(file);
    }

    // Git only names the matching files: printing the matching lines would
    // copy whole lines, and one minified or single-line data file can hold
    // tens of megabytes on one line. The lines come from the cleaned file,
    // which also skips files too large to scan.
    let mut grep_args: Vec<&str> = vec!["grep", "-l", "-z", "-I", "-F", "-i", "--full-name"];
    for term in &spec.terms {
        grep_args.push("-e");
        grep_args.push(term);
    }
    grep_args.push(&sha);
    grep_args.push("--");
    let (code, stdout) = git(&top, &grep_args, deadline)?;
    if code != 0 && code != 1 {
        return Err(git_failure(code, &[]));
    }
    let terms: Vec<String> = spec.terms.iter().map(|term| term.to_lowercase()).collect();
    let mut matches = Vec::new();
    for path in parse_grep_files(&stdout) {
        if matches.len() >= MAX_MATCHES {
            break;
        }
        if !cleaned_files.contains_key(&path) {
            let (_, cleaned) = file_evidence(&top, &sha, &path, deadline)?;
            let Some(cleaned) = cleaned else {
                continue;
            };
            cleaned_files.insert(path.clone(), cleaned);
        }
        let limit = FILE_MATCHES.min(MAX_MATCHES - matches.len());
        for (line, text) in matching_lines(&cleaned_files[&path], &terms, limit) {
            matches.push(EvidenceMatch {
                path: path.clone(),
                line,
                text,
            });
        }
    }

    let mut evidence = Evidence {
        repo: spec.repo.clone(),
        commit: sha,
        committed_at,
        files,
        matches,
        truncated: false,
    };
    trim_evidence(&mut evidence)?;

    Ok(evidence)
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
        let output = b"0123456789abcdef0123456789abcdef01234567:a:b/config.toml\x00\
                       0123456789abcdef0123456789abcdef01234567:src/main.rs\x00";

        assert_eq!(
            parse_grep_files(output),
            vec!["a:b/config.toml".to_string(), "src/main.rs".to_string()]
        );
        assert!(parse_grep_files(b"").is_empty());
    }

    #[test]
    fn matching_lines_ignore_case_skip_cleaned_lines_and_stop_at_the_limit() {
        let cleaned: Vec<String> = [
            "PORT = 7878",
            "",
            "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVowMTIzNDU2Nzg5port",
            "other",
            "port again",
            "port third",
        ]
        .map(String::from)
        .to_vec();
        let terms = vec!["port".to_string()];

        assert_eq!(
            matching_lines(&cleaned, &terms, 2),
            vec![
                (1, "PORT = 7878".to_string()),
                (5, "port again".to_string())
            ]
        );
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
