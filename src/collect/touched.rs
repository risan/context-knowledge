use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::collect::state::Position;
use crate::model::Harness;

/// The version of the touched-path detection rules. It is part of the persisted
/// rules key, so a change that finds more paths bumps it and every session is
/// counted again once.
pub const DETECTION_VERSION: u32 = 2;

/// Per-session touched-repository counts, kept in client state (D3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Touched {
    pub position: Position,
    pub delivered: bool,
    pub rules_key: String,
    pub repos: Vec<TouchedRepo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TouchedRepo {
    pub identity: String,
    pub refs: i64,
    pub first_seen: i64,
}

impl Touched {
    pub fn start(harness: Harness, rules_key: &str) -> Touched {
        Touched {
            position: Position::start(harness),
            delivered: false,
            rules_key: rules_key.to_string(),
            repos: Vec::new(),
        }
    }

    /// Adds one tool call's identities: one reference per repository per call.
    /// Returns whether anything changed.
    pub fn add_call(&mut self, identities: &[String]) -> bool {
        let mut seen: Vec<&str> = Vec::new();
        let mut changed = false;
        for identity in identities {
            if seen.contains(&identity.as_str()) {
                continue;
            }
            seen.push(identity.as_str());
            changed = true;
            match self
                .repos
                .iter_mut()
                .find(|repo| &repo.identity == identity)
            {
                Some(repo) => repo.refs += 1,
                None => self.repos.push(TouchedRepo {
                    identity: identity.clone(),
                    refs: 1,
                    first_seen: self.repos.len() as i64,
                }),
            }
        }
        if changed {
            self.delivered = false;
        }

        changed
    }

    /// The session's own repository first, then by references (descending) and
    /// first appearance, at most [`crate::api::MAX_TOUCHED_REPOS`] entries.
    pub fn ranked(&self, own: Option<&str>, excluded: impl Fn(&str) -> bool) -> Vec<String> {
        let mut list = Vec::new();
        if let Some(own) = own {
            list.push(own.to_string());
        }
        let mut ordered: Vec<&TouchedRepo> = self.repos.iter().collect();
        ordered.sort_by(|left, right| {
            right
                .refs
                .cmp(&left.refs)
                .then_with(|| left.first_seen.cmp(&right.first_seen))
        });
        for repo in ordered {
            if list.len() >= crate::api::MAX_TOUCHED_REPOS {
                break;
            }
            if Some(repo.identity.as_str()) == own || excluded(&repo.identity) {
                continue;
            }
            list.push(repo.identity.clone());
        }

        list
    }
}

/// Raw path candidates from one tool call's input, in order of appearance and
/// unresolved (R1).
pub fn input_candidates(input: &Value) -> Vec<String> {
    value_candidates(input, false)
}

/// Codex `function_call.arguments`: a JSON-encoded string is decoded first;
/// only the Codex `command` array is joined into one shell command.
pub fn encoded_candidates(arguments: &Value) -> Vec<String> {
    match arguments {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(decoded) => value_candidates(&decoded, true),
            Err(_) => Vec::new(),
        },
        other => value_candidates(other, true),
    }
}

/// Codex `custom_tool_call` input: an `apply_patch` string uses the patch
/// header grammar; any other input follows the value rule.
pub fn custom_candidates(name: Option<&str>, input: &Value) -> Vec<String> {
    match (name, input) {
        (Some("apply_patch"), Value::String(text)) => patch_candidates(text),
        _ => input_candidates(input),
    }
}

/// Expands `~`, joins a relative candidate to the session cwd, and does
/// nothing else: `..` stays as written.
pub fn resolve(candidate: &str, cwd: &Path, home: &Path) -> PathBuf {
    if candidate == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = candidate.strip_prefix("~/") {
        return home.join(rest);
    }
    let path = Path::new(candidate);
    if path.is_absolute() {
        return path.to_path_buf();
    }

    cwd.join(path)
}

/// Collapses `.` and `..` components without touching the file system.
pub fn lexical(path: &Path) -> PathBuf {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => parts.push(component),
            },
            other => parts.push(other),
        }
    }

    let mut result = PathBuf::new();
    for part in parts {
        result.push(part.as_os_str());
    }

    result
}

fn forbidden(text: &str) -> bool {
    text.contains(['$', '`', '*', '?', '{'])
}

fn whole_value_candidate(text: &str) -> bool {
    (text.starts_with('/') || text.starts_with("~/")) && !forbidden(text)
}

fn value_candidates(value: &Value, join_command_arrays: bool) -> Vec<String> {
    let mut candidates = Vec::new();
    walk(value, None, join_command_arrays, &mut candidates);

    candidates
}

fn walk(value: &Value, key: Option<&str>, join_command_arrays: bool, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            // `CommandLine` is the shell command of agy's `run_command`.
            if matches!(key, Some("command" | "cmd" | "CommandLine")) {
                out.extend(shell_value_candidates(text));
            } else if whole_value_candidate(text) {
                out.push(text.clone());
            } else {
                out.extend(quoted_path_candidates(text));
            }
        }
        Value::Array(items) => {
            let joined = join_command_arrays
                && key == Some("command")
                && !items.is_empty()
                && items.iter().all(Value::is_string);
            if joined {
                let command: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
                out.extend(shell_value_candidates(&command.join(" ")));
            } else {
                for item in items {
                    walk(item, None, join_command_arrays, out);
                }
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                walk(item, Some(key), join_command_arrays, out);
            }
        }
        _ => {}
    }
}

/// A shell command's own candidates, then the quoted paths its lexer did not
/// already find (a script passed as an argument, for example).
fn shell_value_candidates(command: &str) -> Vec<String> {
    let mut candidates = command_candidates(command);
    for literal in quoted_path_candidates(command) {
        if !candidates.contains(&literal) {
            candidates.push(literal);
        }
    }

    candidates
}

/// Quoted string literals ('...' or "...") that are an absolute path, in order
/// of appearance. A backslash keeps the next character inside the literal, so
/// an escaped delimiter does not end it; the escape stays in the text as
/// written. A literal never spans a line, and an unterminated one adds
/// nothing. This is a heuristic: a quoted search pattern that looks like a
/// path counts too.
fn quoted_path_candidates(text: &str) -> Vec<String> {
    let text = without_patch_bodies(text);
    let mut candidates = Vec::new();
    let mut open: Option<(char, String)> = None;
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        let Some((delimiter, mut content)) = open.take() else {
            if character == '"' || character == '\'' {
                open = Some((character, String::new()));
            }

            continue;
        };
        if character == delimiter {
            if whole_value_candidate(&content) {
                candidates.push(content);
            }
        } else if character == '\n' {
            // The literal is unterminated.
        } else if character == '\\' {
            content.push(character);
            match characters.next() {
                Some('\n') | None => {}
                Some(escaped) => {
                    content.push(escaped);
                    open = Some((delimiter, content));
                }
            }
        } else {
            content.push(character);
            open = Some((delimiter, content));
        }
    }

    candidates
}

/// The text with every embedded `*** Begin Patch` ... `*** End Patch` body cut
/// out (an unclosed patch runs to the end), each cut leaving a line break: the
/// code a patch writes is not a place the session touched.
fn without_patch_bodies(text: &str) -> std::borrow::Cow<'_, str> {
    const BEGIN: &str = "*** Begin Patch";
    const END: &str = "*** End Patch";
    if !text.contains(BEGIN) {
        return std::borrow::Cow::Borrowed(text);
    }

    let mut kept = String::new();
    let mut rest = text;
    while let Some(begin) = rest.find(BEGIN) {
        kept.push_str(&rest[..begin]);
        kept.push('\n');
        let body = &rest[begin + BEGIN.len()..];
        match body.find(END) {
            Some(end) => rest = &body[end + END.len()..],
            None => {
                rest = "";
            }
        }
    }
    kept.push_str(rest);

    std::borrow::Cow::Owned(kept)
}

/// Splits a shell command with a conservative lexer: whitespace separation,
/// single and double quotes honored, no expansion. Tokens with an expansion or
/// glob character are ignored; a token after `cd` is a candidate too.
fn command_candidates(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;
    for character in command.chars() {
        match quote {
            Some(open) => {
                if character == open {
                    quote = None;
                } else {
                    current.push(character);
                }
            }
            None => {
                if character == '\'' || character == '"' {
                    quote = Some(character);
                    in_token = true;
                } else if character.is_whitespace() {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                } else {
                    current.push(character);
                    in_token = true;
                }
            }
        }
    }
    // An unterminated quote drops the token it opened.
    if in_token && quote.is_none() {
        tokens.push(current);
    }

    let mut candidates = Vec::new();
    let mut after_cd = false;
    for token in tokens {
        let is_cd = token == "cd";
        let candidate = token.starts_with('/') || token.starts_with("~/");
        if !forbidden(&token) && (candidate || (after_cd && !token.starts_with('-'))) {
            candidates.push(token.clone());
        }
        after_cd = is_cd;
    }

    candidates
}

fn patch_candidates(input: &str) -> Vec<String> {
    const HEADERS: &[&str] = &[
        "*** Add File: ",
        "*** Update File: ",
        "*** Delete File: ",
        "*** Move to: ",
    ];
    let mut candidates = Vec::new();
    for line in input.lines() {
        let Some(header) = HEADERS.iter().find(|header| line.starts_with(**header)) else {
            continue;
        };
        let path = line[header.len()..].trim();
        if path.is_empty() || forbidden(path) {
            continue;
        }
        candidates.push(path.to_string());
    }

    candidates
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::Harness;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn string_values_starting_with_a_root_are_candidates() {
        let input = json!({
            "file_path": "/abs/a/x.rs",
            "nested": {"path": "~/code/b/y.rs", "deep": [{"at": "/abs/c/z.rs"}]},
            "rel/x": "rel/x",
            "home": "$HOME/x",
            "glob": "/a/*.rs",
            "subshell": "/a/$(whoami)",
            "backtick": "/a/`id`",
            "braces": "/a/{b,c}",
            "question": "/a/?",
            "/abs/key": "value"
        });

        assert_eq!(
            input_candidates(&input),
            strings(&["/abs/a/x.rs", "/abs/c/z.rs", "~/code/b/y.rs"])
        );
    }

    #[test]
    fn command_values_are_lexed_only() {
        let command = |text: &str| input_candidates(&json!({"command": text}));

        assert_eq!(command("cd ../c && make"), strings(&["../c"]));
        assert_eq!(command("cat \"/x/my dir/f\""), strings(&["/x/my dir/f"]));
        assert_eq!(command("cat /x/\"my repo\"/f"), strings(&["/x/my repo/f"]));
        assert_eq!(
            command("cd ../d/sub && cd ../g"),
            strings(&["../d/sub", "../g"])
        );
        assert_eq!(command("ls /code/b/*.rs"), Vec::<String>::new());
        assert_eq!(command("echo $HOME/x"), Vec::<String>::new());
        assert_eq!(command("cd -"), Vec::<String>::new());
        assert_eq!(command("cd"), Vec::<String>::new());
        assert_eq!(command("cat '/x/unterminated"), Vec::<String>::new());
        assert_eq!(command("/abs/run.sh"), strings(&["/abs/run.sh"]));
    }

    #[test]
    fn codex_command_arrays_are_joined() {
        let decoded = json!({"command": ["bash", "-lc", "cd ../c && make"], "workdir": "/w"});
        let encoded = Value::String(decoded.to_string());

        assert_eq!(encoded_candidates(&encoded), strings(&["../c", "/w"]));
        assert_eq!(encoded_candidates(&decoded), strings(&["../c", "/w"]));
    }

    #[test]
    fn other_arrays_are_not_joined() {
        assert_eq!(
            input_candidates(&json!({"cmd": ["cd", "../b"]})),
            Vec::<String>::new()
        );
        assert_eq!(
            input_candidates(&json!({"command": ["cd", "../b"]})),
            Vec::<String>::new()
        );
        assert_eq!(
            encoded_candidates(&json!({"cmd": ["cd", "../b"]})),
            Vec::<String>::new()
        );
        assert_eq!(
            input_candidates(&json!({"command": ["cat", "/abs/x"]})),
            strings(&["/abs/x"])
        );
    }

    #[test]
    fn encoded_arguments_are_decoded_first() {
        assert_eq!(
            encoded_candidates(&Value::String("{\"path\":\"/abs/x\"}".to_string())),
            strings(&["/abs/x"])
        );
        assert_eq!(
            encoded_candidates(&Value::String("{\"path\":\"/abs/x\"".to_string())),
            Vec::<String>::new()
        );
        assert_eq!(
            encoded_candidates(&Value::String("/abs/x".to_string())),
            Vec::<String>::new()
        );
        assert_eq!(
            encoded_candidates(&json!({"path": "/abs/x"})),
            strings(&["/abs/x"])
        );
    }

    #[test]
    fn apply_patch_uses_headers_only() {
        let patch = "*** Begin Patch\n*** Add File: a.rs\n+*** Update File: evil.rs\n*** Update File: src/x.rs\n *** Add File: e.rs\n*** Delete File: /abs/d.rs\n-*** Delete File: f.rs\n*** Move to: ../m/y.rs\n*** End of File\n*** End Patch\n";

        assert_eq!(
            custom_candidates(Some("apply_patch"), &json!(patch)),
            strings(&["a.rs", "src/x.rs", "/abs/d.rs", "../m/y.rs"])
        );
        assert_eq!(
            custom_candidates(
                Some("apply_patch"),
                &json!("*** Add File: /a/*.rs\n*** Move to: $HOME/x\n*** Update File: /a/$(id)\n")
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn custom_tool_input_follows_the_value_rule() {
        assert_eq!(
            custom_candidates(Some("exec"), &json!("/abs/x")),
            strings(&["/abs/x"])
        );
        // A JSON-looking string is not decoded; its quoted literal is scanned.
        assert_eq!(
            custom_candidates(Some("exec"), &json!("{\"a\":\"/x\"}")),
            strings(&["/x"])
        );
    }

    #[test]
    fn quoted_absolute_paths_in_a_root_script_string_are_candidates() {
        let script = "const r = await tools.exec_command({cmd:\"nl -ba app/Services/PaginatedList.php\", workdir:\"/home/risan/code/jb-admin-api\"});\ntools.exec_command({cmd:'ls', workdir:'~/code/other'});";

        assert_eq!(
            custom_candidates(Some("exec"), &json!(script)),
            strings(&["/home/risan/code/jb-admin-api", "~/code/other"])
        );
        assert_eq!(
            custom_candidates(Some("exec"), &json!("probe(\"/home/risan/AGENTS.md\")")),
            strings(&["/home/risan/AGENTS.md"])
        );
    }

    #[test]
    fn quoted_paths_are_found_under_any_key_and_in_decoded_arguments() {
        assert_eq!(
            input_candidates(&json!({"script": "run('/a/b')", "nested": [{"code": "x(\"~/c\")"}]})),
            strings(&["~/c", "/a/b"])
        );
        let decoded = json!({"source": "open(\"/a/b\")"});

        assert_eq!(
            encoded_candidates(&Value::String(decoded.to_string())),
            strings(&["/a/b"])
        );
        assert_eq!(
            encoded_candidates(&Value::String("open(\"/a/b\")".to_string())),
            Vec::<String>::new()
        );
        assert_eq!(
            encoded_candidates(&Value::String(
                "{\"source\":\"open(\\\"/a/b\\\")\"".to_string()
            )),
            Vec::<String>::new()
        );
    }

    #[test]
    fn quoted_literals_with_expansion_characters_or_a_relative_start_are_ignored() {
        let script = "f(\"/a/*.rs\", '/a/$HOME', \"/a/{b,c}\", '/a/`id`', \"/a/?\", \"rel/x\", \"./y\", \"\", '~', \"~x/y\")";

        assert_eq!(
            input_candidates(&json!({"script": script})),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_whole_path_value_is_not_scanned_for_literals() {
        assert_eq!(
            input_candidates(&json!({"path": "/abs/x \"/abs/y\""})),
            strings(&["/abs/x \"/abs/y\""])
        );
        assert_eq!(input_candidates(&json!("/abs/x")), strings(&["/abs/x"]));
    }

    #[test]
    fn an_escaped_delimiter_does_not_end_a_literal() {
        assert_eq!(
            input_candidates(&json!("f(\"/a/b\\\" + \\\"/c/d\")")),
            strings(&["/a/b\\\" + \\\"/c/d"])
        );
        assert_eq!(
            input_candidates(&json!("f('/a/b\\' + \"/c/d\"', '/e')")),
            strings(&["/a/b\\' + \"/c/d\"", "/e"])
        );
        // The other quote kind does not end a literal either.
        assert_eq!(
            input_candidates(&json!("f(\"/a/it's\", '/b')")),
            strings(&["/a/it's", "/b"])
        );
    }

    #[test]
    fn an_unterminated_literal_adds_nothing() {
        assert_eq!(input_candidates(&json!("f(\"/a/b")), Vec::<String>::new());
        assert_eq!(
            input_candidates(&json!("f(\"/a/ok\", \"/a/open")),
            strings(&["/a/ok"])
        );
        // A literal never spans a line, so an apostrophe in a comment is harmless.
        assert_eq!(
            input_candidates(&json!("x();\n// don't\nrun(\"/a/b\")")),
            strings(&["/a/b"])
        );
        assert_eq!(
            input_candidates(&json!("f(\"/a/b\ng('/d')")),
            strings(&["/d"])
        );
    }

    #[test]
    fn command_values_keep_their_candidates_and_gain_quoted_ones_once() {
        let command = |text: &str| input_candidates(&json!({"command": text}));

        assert_eq!(command("cat \"/x/my dir/f\""), strings(&["/x/my dir/f"]));
        assert_eq!(command("echo '/x/y'"), strings(&["/x/y"]));
        assert_eq!(
            command("node run.js --opts={cwd:\"/n/m\"} /abs/run.sh"),
            strings(&["/abs/run.sh", "/n/m"])
        );
        assert_eq!(command("cd ../c && cat '/x/y'"), strings(&["../c", "/x/y"]));
    }

    #[test]
    fn apply_patch_bodies_ignore_quoted_literals() {
        let patch =
            "*** Begin Patch\n*** Update File: src/x.rs\n+let p = \"/abs/evil\";\n*** End Patch\n";

        assert_eq!(
            custom_candidates(Some("apply_patch"), &json!(patch)),
            strings(&["src/x.rs"])
        );
    }

    #[test]
    fn embedded_patch_bodies_are_not_scanned_for_literals() {
        let script = "tools.apply_patch(`*** Begin Patch\n*** Update File: src/config.rs\n+const P: &str = \"/abs/evil\";\n*** End Patch`);\nread('/abs/kept');";

        assert_eq!(
            input_candidates(&json!({"script": script})),
            strings(&["/abs/kept"])
        );
        // The shell lexer keeps its own behavior; only the literal scan skips the body.
        assert_eq!(
            quoted_path_candidates(&format!("apply_patch <<'EOF'\n{script}\nEOF")),
            strings(&["/abs/kept"])
        );
        // An unclosed patch runs to the end; text before it still counts.
        assert_eq!(
            input_candidates(
                &json!({"script": "read('/abs/kept'); p(\"*** Begin Patch\n+x(\\\"/abs/evil\\\")\""})
            ),
            strings(&["/abs/kept"])
        );
    }

    #[test]
    fn resolve_expands_home_and_joins_cwd() {
        let cwd = Path::new("/h/code/a");
        let home = Path::new("/h");

        assert_eq!(
            resolve("~/code/b/y.rs", cwd, home),
            PathBuf::from("/h/code/b/y.rs")
        );
        assert_eq!(resolve("~", cwd, home), PathBuf::from("/h"));
        assert_eq!(resolve("../c", cwd, home), PathBuf::from("/h/code/a/../c"));
        assert_eq!(resolve("/abs/x", cwd, home), PathBuf::from("/abs/x"));
    }

    #[test]
    fn lexical_form_collapses_dots() {
        assert_eq!(
            lexical(Path::new("/h/code/a/../c")),
            PathBuf::from("/h/code/c")
        );
        assert_eq!(lexical(Path::new("/abs/./x/../y")), PathBuf::from("/abs/y"));
        assert_eq!(lexical(Path::new("/../x")), PathBuf::from("/x"));
    }

    fn call(touched: &mut Touched, identities: &[&str]) {
        let identities: Vec<String> = identities
            .iter()
            .map(|identity| identity.to_string())
            .collect();
        touched.add_call(&identities);
    }

    #[test]
    fn ranking_puts_own_repo_first_then_refs_then_first_seen() {
        let mut touched = Touched::start(Harness::Claude, "k");
        call(&mut touched, &["b"]);
        call(&mut touched, &["c"]);
        call(&mut touched, &["c"]);
        call(&mut touched, &["d"]);
        call(&mut touched, &["b", "c"]);

        assert_eq!(
            touched.ranked(Some("a"), |_| false),
            strings(&["a", "c", "b", "d"])
        );
    }

    #[test]
    fn one_reference_per_repo_per_call() {
        let mut touched = Touched::start(Harness::Claude, "k");
        call(&mut touched, &["x", "x", "x"]);

        assert_eq!(touched.repos.len(), 1);
        assert_eq!(touched.repos[0].refs, 1);
    }

    #[test]
    fn ranking_skips_excluded_and_caps_at_twenty() {
        let mut touched = Touched::start(Harness::Claude, "k");
        let identities: Vec<String> = (0..25)
            .map(|index| format!("github.com/acme/r{index:02}"))
            .collect();
        touched.add_call(&identities);

        let ranked = touched.ranked(Some("github.com/acme/own"), |identity| {
            identity == "github.com/acme/r03"
        });

        assert_eq!(ranked.len(), 20);
        assert_eq!(ranked[0], "github.com/acme/own");
        assert!(
            !ranked
                .iter()
                .any(|identity| identity == "github.com/acme/r03")
        );
    }

    #[test]
    fn add_call_reports_change() {
        let mut touched = Touched::start(Harness::Claude, "k");
        assert!(!touched.add_call(&[]));
        assert!(touched.add_call(&["a".to_string()]));
        assert!(touched.add_call(&["a".to_string()]));
        assert!(!touched.delivered);
    }
}
