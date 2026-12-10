use std::sync::LazyLock;

use regex::Regex;

use crate::model::{Author, Turn};

/// A turn longer than this many bytes is split into consecutive turns.
pub const MAX_TURN_BYTES: usize = 65_536;

const PRIVATE_KEY_MARKER: &str = "[redacted private-key]";

static SCAN: LazyLock<Regex> = LazyLock::new(|| {
    // `( BLOCK)?` also takes armored PGP private keys.
    Regex::new(r"(?i:</?private>)|-----(?:BEGIN|END) [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----")
        .expect("the private-block pattern compiles")
});

static SECRETS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    let table = [
        (
            r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
            "[redacted aws-access-key]",
        ),
        (
            r"\b(?:gh[pousr]_[A-Za-z0-9]{36,255}|github_pat_[A-Za-z0-9_]{22,255})\b",
            "[redacted github-token]",
        ),
        (r"\bsk-[A-Za-z0-9_-]{20,}", "[redacted api-key]"),
        (r"\bxox[abposr]-[A-Za-z0-9-]{10,}", "[redacted slack-token]"),
        (r"\bAIza[0-9A-Za-z_-]{35}", "[redacted google-api-key]"),
        (
            r"\b[rs]k_(?:live|test)_[A-Za-z0-9]{16,}",
            "[redacted stripe-key]",
        ),
        (r"\bck_[0-9a-z]{52}\b", "[redacted ck-token]"),
        (
            r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
            "[redacted jwt]",
        ),
        (
            r#"(?i)\b(authorization(?:\\?")?\s*[:=]\s*(?:\\?")?\s*(?:bearer|basic|token)\s+)[A-Za-z0-9._~+/=-]{8,}"#,
            "${1}[redacted token]",
        ),
        (
            // Everything between the user-info's `:` and the last `@` of the
            // authority, so a password holding `@` or `:` is redacted whole. A
            // `@` in a query is outside the authority and not matched.
            r"\b([a-zA-Z][a-zA-Z0-9+.-]*://[^\s/?#:]*:)[^\s/?#]*@",
            "${1}[redacted password]@",
        ),
        (
            // Whitespace around the separator excludes a newline: `password:`
            // ending a line is a nested value (a Kubernetes `secretKeyRef`,
            // say), not the secret itself.
            r#"(?i)\b([A-Za-z0-9_.-]*(?:password|passwd)|pwd)([ \t]*\\?"?[ \t]*[:=][ \t]*)(\\"(?:[^\\]|\\[^"]|\\"\\")*\\"|"(?:[^"]|"")*"|'(?:[^']|'')*'|\{(?:[^}]|\}\})*\}|[^;\s"'\[{][^;\s"']*)"#,
            "${1}${2}[redacted password]",
        ),
        (
            r#"(?i)\b([A-Za-z0-9_.-]*(?:secret|token|api[_-]?key|access[_-]?key|private[_-]?key|password)[A-Za-z0-9_.-]*)((?:\\?")?\s*[:=]\s*)(\\"|["']?)([^\s"',;\[\\](?:[^\s"',;\\]|\\[^\s"',;]){7,})"#,
            "${1}${2}${3}[redacted secret]",
        ),
    ];

    table
        .into_iter()
        .map(|(pattern, replacement)| {
            (
                Regex::new(pattern).expect("a secret pattern compiles"),
                replacement,
            )
        })
        .collect()
});

/// Tracks an open `<private>` block or private key across the turns of one
/// source message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrivateScan {
    pub depth: u32,
    pub in_key: bool,
}

impl PrivateScan {
    pub fn strip(&mut self, text: &str) -> String {
        let mut kept = String::new();
        let mut last = 0;
        for found in SCAN.find_iter(text) {
            if self.depth == 0 && !self.in_key {
                kept.push_str(&text[last..found.start()]);
            }
            let marker = found.as_str();
            let lower = marker.to_ascii_lowercase();
            if lower.starts_with("</private>") {
                if !self.in_key {
                    self.depth = self.depth.saturating_sub(1);
                }
            } else if lower.starts_with("<private>") {
                if !self.in_key {
                    self.depth += 1;
                }
            } else if lower.starts_with("-----end") {
                if self.in_key {
                    self.in_key = false;
                } else if self.depth == 0 {
                    kept.push_str(marker);
                }
            } else if self.in_key {
                // Inside a key only an END marker is acted on.
            } else if self.depth == 0 {
                kept.push_str(PRIVATE_KEY_MARKER);
                self.in_key = true;
            }
            last = found.end();
        }
        if self.depth == 0 && !self.in_key {
            kept.push_str(&text[last..]);
        }

        kept
    }
}

pub fn redact_secrets(text: &str) -> String {
    let mut redacted = text.to_string();
    for (pattern, replacement) in SECRETS.iter() {
        redacted = pattern.replace_all(&redacted, *replacement).into_owned();
    }

    redacted
}

pub fn clean_turn(scan: &mut PrivateScan, turn: Turn) -> Vec<Turn> {
    let text = redact_secrets(&scan.strip(&turn.text));
    if text.trim().is_empty() {
        return Vec::new();
    }

    split_turn(&text, turn.author, turn.at)
}

fn split_turn(text: &str, author: Author, at: Option<jiff::Timestamp>) -> Vec<Turn> {
    if text.len() <= MAX_TURN_BYTES {
        return vec![Turn {
            author,
            at,
            text: text.to_string(),
        }];
    }

    let mut turns = Vec::new();
    let mut start = 0;
    let mut length = 0;
    for (index, character) in text.char_indices() {
        let width = character.len_utf8();
        if length + width > MAX_TURN_BYTES {
            turns.push(Turn {
                author,
                at,
                text: text[start..index].to_string(),
            });
            start = index;
            length = 0;
        }
        length += width;
    }
    turns.push(Turn {
        author,
        at,
        text: text[start..].to_string(),
    });

    turns
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Author;

    fn ts() -> jiff::Timestamp {
        "2026-12-01T10:00:00Z".parse().unwrap()
    }

    fn turn(text: &str) -> Turn {
        Turn {
            author: Author::Tool,
            at: Some(ts()),
            text: text.to_string(),
        }
    }

    fn fresh() -> PrivateScan {
        PrivateScan {
            depth: 0,
            in_key: false,
        }
    }

    #[test]
    fn private_block_is_removed() {
        let mut scan = fresh();

        let text = scan.strip("a <private>b</private> c");

        assert_eq!(text, "a  c");
        assert_eq!(scan.depth, 0);
        assert!(!scan.in_key);
    }

    #[test]
    fn nested_private_blocks_are_removed_whole() {
        let mut scan = fresh();

        assert_eq!(
            scan.strip("x<private>a<private>b</private>c</private>y"),
            "xy"
        );
        assert_eq!(scan.depth, 0);
    }

    #[test]
    fn unclosed_private_removes_to_end() {
        let mut scan = fresh();

        assert_eq!(scan.strip("before <private>secret"), "before ");
        assert_eq!(scan.depth, 1);
        assert_eq!(scan.strip(" more secret</private> after"), " after");
        assert_eq!(scan.depth, 0);
    }

    #[test]
    fn private_tags_ignore_ascii_case() {
        let mut scan = fresh();

        assert_eq!(scan.strip("a <PRIVATE>b</Private> c"), "a  c");
        assert_eq!(scan.depth, 0);
    }

    #[test]
    fn stray_closing_tag_is_dropped() {
        let mut scan = fresh();

        assert_eq!(scan.strip("a </private> b"), "a  b");
        assert_eq!(scan.depth, 0);
    }

    #[test]
    fn private_key_is_redacted_within_one_turn() {
        let mut scan = fresh();

        assert_eq!(
            scan.strip(
                "before -----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBg\n-----END PRIVATE KEY----- after"
            ),
            "before [redacted private-key] after"
        );
        assert!(!scan.in_key);

        let mut scan = fresh();
        assert_eq!(
            scan.strip(
                "x -----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNza\n-----END OPENSSH PRIVATE KEY----- y"
            ),
            "x [redacted private-key] y"
        );
        assert!(!scan.in_key);
    }

    #[test]
    fn private_key_carries_between_calls() {
        let mut scan = fresh();

        assert_eq!(
            scan.strip("x -----BEGIN PRIVATE KEY-----"),
            "x [redacted private-key]"
        );
        assert!(scan.in_key);
        assert_eq!(scan.strip("MIIEvQIBADANBg"), "");
        assert!(scan.in_key);
        assert_eq!(scan.strip("abc\n-----END PRIVATE KEY----- y"), " y");
        assert!(!scan.in_key);
    }

    #[test]
    fn private_depth_carries_between_calls() {
        let mut scan = fresh();

        assert_eq!(scan.strip("a<private>b"), "a");
        assert_eq!(scan.depth, 1);
        assert_eq!(scan.strip("tool output"), "");
        assert_eq!(scan.strip("c</private>d"), "d");
        assert_eq!(scan.depth, 0);
    }

    #[test]
    fn secret_table() {
        let table = [
            (
                "key AKIAIOSFODNN7EXAMPLE end",
                "key [redacted aws-access-key] end",
            ),
            (
                "postgres://app:hunter2@db:5432/x",
                "postgres://app:[redacted password]@db:5432/x",
            ),
            (
                "Server=x;Password=p@ss;",
                "Server=x;Password=[redacted password];",
            ),
            (
                "Driver={ODBC};Password={abc;DEFghi};Db=x",
                "Driver={ODBC};Password=[redacted password];Db=x",
            ),
            ("Password={a}}b;c};x", "Password=[redacted password];x"),
            ("pwd=\"a\"\"b;c\";next", "pwd=[redacted password];next"),
            ("PWD = 'x;y'", "PWD = [redacted password]"),
            (
                "export DB_PASSWORD=hunter2",
                "export DB_PASSWORD=[redacted password]",
            ),
            (
                "POSTGRES_PASSWORD: example",
                "POSTGRES_PASSWORD: [redacted password]",
            ),
            ("password: admin1", "password: [redacted password]"),
            (
                "postgres://app:p@ss@db/x",
                "postgres://app:[redacted password]@db/x",
            ),
            (
                "postgres://app:pa:ss@db/x",
                "postgres://app:[redacted password]@db/x",
            ),
            (
                "postgres://app:hunter2@db:5432/x",
                "postgres://app:[redacted password]@db:5432/x",
            ),
            (
                "\"api_key\": \"abcd1234efgh\"",
                "\"api_key\": \"[redacted secret]\"",
            ),
            (
                "Authorization: Bearer abcdefgh12345678",
                "Authorization: Bearer [redacted token]",
            ),
            (
                "{\"Authorization\":\"Bearer abcdefgh12345678\"}",
                "{\"Authorization\":\"Bearer [redacted token]\"}",
            ),
            (
                "Authorization: Basic dXNlcjpwYXNzd29yZA==",
                "Authorization: Basic [redacted token]",
            ),
            (
                "the authorization header carries a bearer token",
                "the authorization header carries a bearer token",
            ),
        ];

        for (input, expected) in table {
            assert_eq!(redact_secrets(input), expected, "input {input:?}");
        }

        let ck_token = format!("ck_{}", "a".repeat(52));
        assert_eq!(
            redact_secrets(&format!("token {ck_token} done")),
            "token [redacted ck-token] done"
        );
    }

    #[test]
    fn token_rows_are_redacted() {
        let table = [
            (
                "use ghp_abcdefghijklmnopqrstuvwxyz0123456789 now",
                "use [redacted github-token] now",
            ),
            (
                "pat github_pat_11ABCDEFG0123456789_abcdefghij end",
                "pat [redacted github-token] end",
            ),
            (
                "slack xoxb-1234567890-abcdefghij end",
                "slack [redacted slack-token] end",
            ),
            (
                "maps AIzaSyA0123456789abcdefghijklmnopqrstuv end",
                "maps [redacted google-api-key] end",
            ),
            (
                "stripe sk_live_abcdefghijklmnop1234 end",
                "stripe [redacted stripe-key] end",
            ),
            (
                "jwt eyJhbGciOiJIUzI1.eyJzdWIiOiIxMjM0.abcdefghijkl end",
                "jwt [redacted jwt] end",
            ),
        ];

        for (input, expected) in table {
            let once = redact_secrets(input);
            assert_eq!(once, expected, "input {input:?}");
            assert_eq!(redact_secrets(&once), once, "input {input:?}");
        }
    }

    #[test]
    fn pgp_private_key_block_is_redacted() {
        let mut scan = fresh();

        assert_eq!(
            scan.strip(
                "a -----BEGIN PGP PRIVATE KEY BLOCK-----\nlQOYBGX\n-----END PGP PRIVATE KEY BLOCK----- b"
            ),
            "a [redacted private-key] b"
        );
        assert!(!scan.in_key);
    }

    #[test]
    fn non_secrets_are_kept() {
        for input in [
            "task-1234567890123456789012345",
            "0123456789abcdef0123456789abcdef01234567",
            "max_tokens = 4096",
            "sk-short",
            "https://github.com/acme/widgets",
            "https://example.com:8080/path?u=a@b",
            "password_policy: strict",
        ] {
            assert_eq!(redact_secrets(input), input, "input {input:?}");
        }

        assert_eq!(
            redact_secrets("export OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwx"),
            "export OPENAI_API_KEY=[redacted api-key]"
        );
    }

    #[test]
    fn redaction_is_idempotent() {
        for input in [
            "key AKIAIOSFODNN7EXAMPLE end",
            "postgres://app:hunter2@db:5432/x",
            "Server=x;Password=p@ss;",
            "Driver={ODBC};Password={abc;DEFghi};Db=x",
            "Password={a}}b;c};x",
            "pwd=\"a\"\"b;c\";next",
            "PWD = 'x;y'",
            "\"api_key\": \"abcd1234efgh\"",
            "Authorization: Bearer abcdefgh12345678",
            "{\"Authorization\":\"Bearer abcdefgh12345678\"}",
            "export OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwx",
            "{\"connection\":\"Server=db;Password=\\\"quokka7;wombat9\\\"\",\"command\":\"export DB_PASSWORD=\\\"numbat42x\\\"\"}",
            "{\\\"api_key\\\":\\\"abcd1234efgh\\\"}",
            "Password=\"a\"\"b;c\";x",
            "token=abc\\def12345 x",
        ] {
            let once = redact_secrets(input);
            assert_eq!(redact_secrets(&once), once, "input {input:?}");
        }
    }

    #[test]
    fn escaped_quotes_are_redacted() {
        assert_eq!(
            redact_secrets(
                "{\"connection\":\"Server=db;Password=\\\"quokka7;wombat9\\\"\",\"command\":\"export DB_PASSWORD=\\\"numbat42x\\\"\"}"
            ),
            "{\"connection\":\"Server=db;Password=[redacted password]\",\"command\":\"export DB_PASSWORD=[redacted password]\"}"
        );
        assert_eq!(
            redact_secrets("{\\\"api_key\\\":\\\"abcd1234efgh\\\"}"),
            "{\\\"api_key\\\":\\\"[redacted secret]\\\"}"
        );
        assert_eq!(
            redact_secrets("{\\\"Authorization\\\":\\\"Bearer abcdefgh12345678\\\"}"),
            "{\\\"Authorization\\\":\\\"Bearer [redacted token]\\\"}"
        );
        assert_eq!(
            redact_secrets("Password=\"a\"\"b;c\";x"),
            "Password=[redacted password];x"
        );
        assert_eq!(
            redact_secrets("token=abc\\def12345 x"),
            "token=[redacted secret] x"
        );
    }

    #[test]
    fn private_tag_and_escaped_password_in_one_string() {
        let mut scan = fresh();
        let text = format!(
            "Bash {}",
            "{\"connection\":\"Server=db;Password=\\\"quokka7;wombat9\\\";Note=<private>hidden</private>\"}"
        );

        let turns = clean_turn(&mut scan, turn(&text));

        assert_eq!(turns.len(), 1);
        assert_eq!(
            turns[0].text,
            "Bash {\"connection\":\"Server=db;Password=[redacted password];Note=\"}"
        );
        for secret in ["quokka7", "wombat9", "hidden"] {
            assert!(!turns[0].text.contains(secret), "{secret}");
        }
        assert!(turns[0].text.contains("Server=db"));
    }

    #[test]
    fn unescaped_tool_input_is_redacted() {
        let mut scan = fresh();
        let text = "Bash {\"header\":\"Authorization:\tBearer\tabcdefgh12345678\",\
                    \"connection\":\"Server=db;Password=\"quokka7;wombat9\";\
                    Note=<private>hidden</private>\",\"note\":\"keep me\"}";

        let turns = clean_turn(&mut scan, turn(text));

        assert_eq!(turns.len(), 1);
        let cleaned = &turns[0].text;
        for secret in ["abcdefgh12345678", "quokka7", "wombat9", "hidden"] {
            assert!(!cleaned.contains(secret), "{secret}");
        }
        for kept in [
            "[redacted token]",
            "[redacted password]",
            "Server=db",
            "keep me",
        ] {
            assert!(cleaned.contains(kept), "{kept} in {cleaned}");
        }
    }

    #[test]
    fn long_turn_is_split_losslessly() {
        let mut scan = fresh();
        let at = ts();
        let text = "é".repeat(35_000);
        let turns = clean_turn(&mut scan, turn(&text));

        assert_eq!(turns.len(), 2);
        for turn in &turns {
            assert!(turn.text.len() <= MAX_TURN_BYTES);
            assert_eq!(turn.author, Author::Tool);
            assert_eq!(turn.at, Some(at));
            std::str::from_utf8(turn.text.as_bytes()).unwrap();
        }
        assert_eq!(turns.concat_text(), text);
    }

    #[test]
    fn redaction_runs_before_the_split() {
        let mut scan = fresh();
        let text = format!(
            "{} AKIAIOSFODNN7EXAMPLE {}",
            "a".repeat(65_529),
            "z".repeat(100)
        );

        let turns = clean_turn(&mut scan, turn(&text));
        let joined = turns.concat_text();

        for turn in &turns {
            assert!(!turn.text.contains("AKIA"), "a piece holds AKIA");
        }
        assert!(joined.contains("[redacted aws-access-key]"));
    }

    #[test]
    fn all_private_text_gives_no_turn() {
        let mut scan = fresh();

        assert!(clean_turn(&mut scan, turn("<private>all of it</private>")).is_empty());
    }

    trait ConcatText {
        fn concat_text(&self) -> String;
    }

    impl ConcatText for Vec<Turn> {
        fn concat_text(&self) -> String {
            self.iter().map(|turn| turn.text.as_str()).collect()
        }
    }
}
