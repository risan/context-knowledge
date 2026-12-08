use std::path::{Component, Path, PathBuf};

use serde_json::Value;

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
            if matches!(key, Some("command" | "cmd")) {
                out.extend(command_candidates(text));
            } else if whole_value_candidate(text) {
                out.push(text.clone());
            }
        }
        Value::Array(items) => {
            let joined = join_command_arrays
                && key == Some("command")
                && !items.is_empty()
                && items.iter().all(Value::is_string);
            if joined {
                let command: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
                out.extend(command_candidates(&command.join(" ")));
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
        if !forbidden(&token) {
            if candidate {
                candidates.push(token.clone());
            } else if after_cd && !token.starts_with('-') {
                candidates.push(token.clone());
            }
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
        assert_eq!(
            custom_candidates(Some("exec"), &json!("{\"a\":\"/x\"}")),
            Vec::<String>::new()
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
        assert_eq!(
            lexical(Path::new("/abs/./x/../y")),
            PathBuf::from("/abs/y")
        );
        assert_eq!(lexical(Path::new("/../x")), PathBuf::from("/x"));
    }
}
