use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::api::{EditRequest, RecordView};
use crate::cli::output;
use crate::cli::{Failure, client_failure};
use crate::client::{Client, ClientError};
use crate::ids;
use crate::model::{RecordContent, parse_time_input};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditHeader {
    kind: String,
    title: String,
    #[serde(default)]
    aliases: Vec<String>,
    scope: String,
    valid_from: Option<String>,
    valid_until: Option<String>,
}

pub fn render_document(view: &RecordView) -> String {
    let header = EditHeader {
        kind: view.kind.clone(),
        title: view.title.clone(),
        aliases: view.aliases.clone(),
        scope: view.scope.clone(),
        valid_from: view.valid_from.map(output::bound_text),
        valid_until: view.valid_until.map(output::bound_text),
    };
    let mut text = String::from("+++\n");
    text.push_str(&format!(
        "# ck record {}, version {}, status {}.\n",
        view.id,
        view.version,
        view.status.as_str()
    ));
    text.push_str("# Edit the fields and the body, then save and close the editor.\n");
    text.push_str(
        "# valid_from and valid_until: RFC 3339 or YYYY-MM-DD; delete the line for none.\n",
    );
    text.push_str("# scope: \"global\" or a repo identity such as \"github.com/owner/repo\".\n");
    text.push_str(&toml::to_string(&header).expect("a TOML header"));
    text.push_str("+++\n");
    text.push_str(&view.body);
    text.push('\n');

    text
}

pub fn parse_document(text: &str) -> Result<RecordContent, String> {
    let mut lines = text.split('\n');
    if lines.next() != Some("+++") {
        return Err("the document must start with +++".to_string());
    }

    let mut header = String::new();
    let mut body = Vec::new();
    let mut closed = false;
    for line in lines {
        if closed {
            body.push(line);
        } else if line == "+++" {
            closed = true;
        } else {
            header.push_str(line);
            header.push('\n');
        }
    }
    if !closed {
        return Err("the document is missing the closing +++ line".to_string());
    }

    let header: EditHeader =
        toml::from_str(&header).map_err(|error| format!("invalid front matter: {error}"))?;
    let body = body.join("\n");
    let body = body.strip_suffix('\n').unwrap_or(&body).to_string();
    let valid_from = header.valid_from.map(|text| parse_time_input(&text));
    let valid_until = header.valid_until.map(|text| parse_time_input(&text));
    let content = RecordContent {
        kind: header.kind,
        title: header.title,
        body,
        aliases: header.aliases,
        scope: header.scope,
        valid_from: valid_from.transpose()?,
        valid_until: valid_until.transpose()?,
    };

    content.normalize()
}

fn content_of(view: &RecordView) -> RecordContent {
    RecordContent {
        kind: view.kind.clone(),
        title: view.title.clone(),
        body: view.body.clone(),
        aliases: view.aliases.clone(),
        scope: view.scope.clone(),
        valid_from: view.valid_from,
        valid_until: view.valid_until,
    }
}

fn create_edit_file(view: &RecordView) -> Result<PathBuf, Failure> {
    let dir = std::env::temp_dir();
    let document = render_document(view);
    for _ in 0..5 {
        let suffix: String = ids::new_id().chars().take(6).collect();
        let path = dir.join(format!("ck-edit-{}-v{}-{suffix}.md", view.id, view.version));
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(Failure::error(format!(
                    "cannot create an edit file in {}: {error}",
                    dir.display()
                )));
            }
        };
        file.write_all(document.as_bytes())
            .map_err(|error| Failure::error(format!("cannot write {}: {error}", path.display())))?;

        return Ok(path);
    }

    Err(Failure::error("cannot create a unique edit file"))
}

fn editor_command() -> String {
    std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_string())
}

fn kept(path: &Path, message: String) -> Failure {
    Failure::error(format!(
        "{message}; your edit is kept at {}",
        path.display()
    ))
}

pub fn edit(client: &Client, id: &str) -> Result<(), Failure> {
    if !ids::is_valid_id(id) {
        return Err(Failure::not_found(format!("no record {id}")));
    }
    let view = client
        .get_record(id, None)
        .map_err(|error| client_failure(error, client.base_url()))?;
    let path = create_edit_file(&view)?;

    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{} \"$1\"", editor_command()))
        .arg("sh")
        .arg(&path)
        .status();
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => {
            return Err(kept(&path, format!("editor exited with {status}")));
        }
        Err(error) => {
            return Err(kept(&path, format!("cannot start the editor: {error}")));
        }
    }

    let text = std::fs::read_to_string(&path)
        .map_err(|error| Failure::error(format!("cannot read {}: {error}", path.display())))?;
    let content = match parse_document(&text) {
        Ok(content) => content,
        Err(error) => return Err(kept(&path, error)),
    };
    if content == content_of(&view) {
        let _ = std::fs::remove_file(&path);
        println!("no change");

        return Ok(());
    }

    let request = EditRequest {
        base_version: view.version,
        content,
    };
    match client.edit(id, &request) {
        Ok(response) => {
            let _ = std::fs::remove_file(&path);
            println!(
                "{}",
                output::record_line(&response.record, response.changed)
            );

            Ok(())
        }
        Err(ClientError::Conflict {
            current_version, ..
        }) => {
            let current = current_version
                .map(|version| version.to_string())
                .unwrap_or_else(|| "?".to_string());

            Err(Failure::error(format!(
                "version conflict: {id} is now at version {current} (you edited version {}); your edit is kept at {} (server {})",
                view.version,
                path.display(),
                client.base_url()
            )))
        }
        Err(error) => {
            let failure = client_failure(error, client.base_url());

            Err(kept(&path, failure.message))
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::*;
    use crate::api::{RecordView, UpdatedBy};
    use crate::model::{RecordContent, Status};

    fn ts(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn view() -> RecordView {
        RecordView {
            id: "abcdefghjk".to_string(),
            version: 2,
            current_version: 2,
            kind: "fact".to_string(),
            title: "Deploy policy".to_string(),
            body: "line one\nline two".to_string(),
            aliases: vec!["deploy".to_string(), "policy".to_string()],
            scope: "global".to_string(),
            status: Status::Confirmed,
            valid_from: Some(ts("2026-12-01T00:00:00Z")),
            valid_until: Some(ts("2026-12-20T10:30:00Z")),
            sources: Vec::new(),
            links: Vec::new(),
            conflict_with: Vec::new(),
            created_at: ts("2026-12-01T08:00:00Z"),
            updated_at: ts("2026-12-02T10:00:00Z"),
            updated_by: UpdatedBy {
                device: Some("laptop".to_string()),
                action: "edit".to_string(),
                restored_from: None,
            },
        }
    }

    #[test]
    fn render_then_parse_round_trips() {
        let view = view();
        let text = render_document(&view);

        let content = parse_document(&text).unwrap();

        assert_eq!(
            content,
            RecordContent {
                kind: view.kind,
                title: view.title,
                body: view.body,
                aliases: view.aliases,
                scope: view.scope,
                valid_from: view.valid_from,
                valid_until: view.valid_until,
            }
        );
    }

    #[test]
    fn parse_accepts_date_only_window() {
        let text = "+++\nkind = \"fact\"\ntitle = \"T\"\nscope = \"global\"\nvalid_from = \"2026-12-20\"\n+++\nbody\n";

        let content = parse_document(text).unwrap();

        assert_eq!(content.valid_from, Some(ts("2026-12-20T00:00:00Z")));
    }

    #[test]
    fn parse_rejects_unknown_key() {
        let text =
            "+++\nkind = \"fact\"\ntitle = \"T\"\nscope = \"global\"\nbogus = 1\n+++\nbody\n";

        let error = parse_document(text).unwrap_err();

        assert!(error.contains("bogus"), "{error}");
    }

    #[test]
    fn parse_requires_front_matter_fences() {
        assert!(parse_document("no front matter").is_err());
        assert!(
            parse_document("+++\nkind = \"fact\"\ntitle = \"T\"\nscope = \"global\"\n").is_err()
        );
    }

    #[test]
    fn render_lists_id_version_and_status_in_comments() {
        let text = render_document(&view());

        assert!(
            text.contains("# ck record abcdefghjk, version 2, status confirmed."),
            "{text}"
        );
        assert!(text.starts_with("+++\n"), "{text}");
        assert!(text.contains("\n+++\n"), "{text}");
    }
}
