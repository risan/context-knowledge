use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

pub const INSTRUCTION_BLOCK: &str = "<!-- ck:begin -->
## Context Knowledge (`ck`)

Use `ck` only when you lack context: your own memory, this repo and its docs come first.

- `ck search <words>` lists the 5 best records for this repo and global ones.
- `ck get <id>` prints one record with its sources; `ck related <id>` follows its links.
- Exit code 1 means nothing was found. Exit code 2 means `ck` failed (for example, the server is unreachable): report its error message instead of guessing.
<!-- ck:end -->
";

const BEGIN_MARKER: &str = "<!-- ck:begin -->";
const END_MARKER: &str = "<!-- ck:end -->";

pub fn upsert_block(original: &str) -> Result<Option<String>, String> {
    let mut begins = 0;
    let mut ends = 0;
    let mut begin_span = None;
    let mut end_span = None;
    let mut offset = 0;
    for line in original.split_inclusive('\n') {
        let marker = line.trim_end_matches('\n').trim_end_matches('\r');
        if marker == BEGIN_MARKER {
            begins += 1;
            begin_span = Some((offset, offset + line.len()));
        }
        if marker == END_MARKER {
            ends += 1;
            end_span = Some((offset, offset + line.len()));
        }
        offset += line.len();
    }

    if begins == 0 && ends == 0 {
        let separator = if original.is_empty() {
            ""
        } else if original.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };

        return Ok(Some(format!("{original}{separator}{INSTRUCTION_BLOCK}")));
    }
    let (Some((begin_start, _)), Some((end_start, end_end))) = (begin_span, end_span) else {
        return Err(marker_error(begins, ends));
    };
    if begins != 1 || ends != 1 || end_start < begin_start {
        return Err(marker_error(begins, ends));
    }
    if &original[begin_start..end_end] == INSTRUCTION_BLOCK {
        return Ok(None);
    }

    Ok(Some(format!(
        "{}{}{}",
        &original[..begin_start],
        INSTRUCTION_BLOCK,
        &original[end_end..]
    )))
}

fn marker_error(begins: u32, ends: u32) -> String {
    format!("{begins} begin and {ends} end ck markers; fix them by hand")
}

fn random_suffix() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("random bytes");
    let mut value = u32::from_be_bytes(bytes);
    let mut suffix = String::new();
    for _ in 0..6 {
        suffix.push(ALPHABET[(value & 0x1f) as usize] as char);
        value >>= 5;
    }

    suffix
}

pub fn write_file(path: &Path, text: &str, mode: Option<u32>) -> std::io::Result<()> {
    let target = match std::fs::canonicalize(path) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // A symlink whose target is gone is the user's file: renaming over
            // it would replace the link with a regular file.
            if std::fs::symlink_metadata(path).is_ok() {
                return Err(std::io::Error::other(format!(
                    "{} is a symlink to a missing file; fix the link by hand",
                    path.display()
                )));
            }

            path.to_path_buf()
        }
        Err(error) => return Err(error),
    };
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let temp = target.with_file_name(format!(".{name}.ck-{}", random_suffix()));
    let existing_mode = std::fs::metadata(&target)
        .ok()
        .map(|metadata| std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o777);
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(text.as_bytes())?;
        let final_mode = mode.or(existing_mode).unwrap_or(0o644);
        file.set_permissions(std::fs::Permissions::from_mode(final_mode))?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, &target)?;

        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }

    result
}

fn check_value(value: &str) -> Result<(), String> {
    if value
        .chars()
        .any(|character| character.is_whitespace() || matches!(character, '"' | '\\' | '%' | '$'))
    {
        return Err(format!(
            "{value:?} contains a character systemd would expand or split"
        ));
    }

    Ok(())
}

pub fn unit_files(
    ck: &Path,
    environment: &[(&str, String)],
) -> Result<[(&'static str, String); 2], String> {
    let executable = ck
        .to_str()
        .ok_or_else(|| format!("{} is not a UTF-8 path", ck.display()))?;
    check_value(executable)?;
    for (_, value) in environment {
        check_value(value)?;
    }

    let mut service = String::from(
        "[Unit]\n\
         Description=Context Knowledge: collect agent sessions\n\
         \n\
         [Service]\n\
         Type=oneshot\n\
         UnsetEnvironment=CK_SERVER CK_TOKEN\n",
    );
    for (name, value) in environment {
        service.push_str(&format!("Environment=\"{name}={value}\"\n"));
    }
    service.push_str(&format!("ExecStart=\"{executable}\" collect\n"));

    let timer = "[Unit]\n\
                 Description=Context Knowledge: collect agent sessions every 15 minutes\n\
                 \n\
                 [Timer]\n\
                 OnCalendar=*:0/15\n\
                 Persistent=true\n\
                 \n\
                 [Install]\n\
                 WantedBy=timers.target\n"
        .to_string();

    Ok([("ck-collect.service", service), ("ck-collect.timer", timer)])
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::*;

    #[test]
    fn upsert_appends_after_the_original_bytes() {
        assert_eq!(
            upsert_block("").unwrap(),
            Some(INSTRUCTION_BLOCK.to_string())
        );

        let with_newline = "# Notes\n";
        let result = upsert_block(with_newline).unwrap().unwrap();
        assert!(result.starts_with(with_newline));
        assert!(result.ends_with(INSTRUCTION_BLOCK));

        let without_newline = "# Notes";
        let result = upsert_block(without_newline).unwrap().unwrap();
        assert!(result.starts_with(without_newline));
        assert!(result.contains("\n\n<!-- ck:begin -->"));
    }

    #[test]
    fn upsert_is_unchanged_when_the_block_matches() {
        let text = format!("# Notes\n{}", INSTRUCTION_BLOCK);

        assert_eq!(upsert_block(&text).unwrap(), None);
    }

    #[test]
    fn upsert_replaces_an_outdated_block_in_place() {
        let text = "before\n<!-- ck:begin -->\nold\n<!-- ck:end -->\nafter\n";

        let updated = upsert_block(text).unwrap().unwrap();

        assert!(updated.starts_with("before\n"), "{updated}");
        assert!(updated.ends_with("after\n"), "{updated}");
        assert!(updated.contains(INSTRUCTION_BLOCK));
        assert!(!updated.contains("old"));
    }

    #[test]
    fn upsert_refuses_bad_marker_counts() {
        let cases = [
            "<!-- ck:begin -->\n<!-- ck:end -->\n<!-- ck:begin -->\n<!-- ck:end -->\n",
            "<!-- ck:begin -->\n",
            "<!-- ck:end -->\n",
            "<!-- ck:begin -->\n<!-- ck:end -->\n<!-- ck:end -->\n",
            "<!-- ck:end -->\n<!-- ck:begin -->\n",
        ];

        for case in cases {
            assert!(upsert_block(case).is_err(), "{case:?}");
        }
    }

    #[test]
    fn unit_files_have_the_exact_text() {
        let environment = [
            ("CK_CONFIG", "/home/u/.config/ck/config.toml".to_string()),
            ("XDG_CONFIG_HOME", "/home/u/.config".to_string()),
        ];

        let units = unit_files(Path::new("/usr/bin/ck"), &environment).unwrap();

        assert_eq!(units[0].0, "ck-collect.service");
        assert_eq!(
            units[0].1,
            "[Unit]\n\
             Description=Context Knowledge: collect agent sessions\n\
             \n\
             [Service]\n\
             Type=oneshot\n\
             UnsetEnvironment=CK_SERVER CK_TOKEN\n\
             Environment=\"CK_CONFIG=/home/u/.config/ck/config.toml\"\n\
             Environment=\"XDG_CONFIG_HOME=/home/u/.config\"\n\
             ExecStart=\"/usr/bin/ck\" collect\n"
        );
        assert_eq!(units[1].0, "ck-collect.timer");
        assert_eq!(
            units[1].1,
            "[Unit]\n\
             Description=Context Knowledge: collect agent sessions every 15 minutes\n\
             \n\
             [Timer]\n\
             OnCalendar=*:0/15\n\
             Persistent=true\n\
             \n\
             [Install]\n\
             WantedBy=timers.target\n"
        );
    }

    #[test]
    fn unit_values_systemd_would_expand_are_refused() {
        for value in [
            "/home/u/my code/ck",
            "/home/u/\"ck\"",
            "/home/u/\\ck",
            "/home/u/%h/ck",
            "/home/u/$HOME/ck",
        ] {
            assert!(unit_files(Path::new(value), &[]).is_err(), "{value}");
        }

        let environment = [("CK_CONFIG", "/home/u/a b/config.toml".to_string())];
        assert!(unit_files(Path::new("/usr/bin/ck"), &environment).is_err());
    }

    #[test]
    fn write_file_keeps_symlink_and_mode() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("real.md");
        std::fs::write(&target, "old").unwrap();
        let mut permissions = std::fs::metadata(&target).unwrap().permissions();
        permissions.set_mode(0o640);
        std::fs::set_permissions(&target, permissions).unwrap();
        let link = temp.path().join("link.md");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        write_file(&link, "new", None).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o640
        );

        write_file(&target, "secret", Some(0o600)).unwrap();
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn write_file_refuses_a_dangling_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("dotfiles/CLAUDE.md");
        let link = temp.path().join("CLAUDE.md");
        std::os::unix::fs::symlink(&missing, &link).unwrap();

        let error = write_file(&link, "block", None).unwrap_err();

        assert!(error.to_string().contains("symlink"), "{error}");
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_link(&link).unwrap(), missing);
        assert!(!missing.exists());
        let leftovers: Vec<_> = std::fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("CLAUDE.md")]);
    }
}
