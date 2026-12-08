use std::path::Path;

fn split_canonical(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.len() > 300
        || trimmed.contains(char::is_whitespace)
        || trimmed.contains("://")
    {
        return None;
    }

    let (host_part, path_part) = trimmed.split_once('/')?;
    if host_part.is_empty() || host_part.contains(':') || host_part.contains('@') {
        return None;
    }

    let host = host_part.to_ascii_lowercase();
    let path = path_part
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    // These hosts only allow ASCII owner and repo names and match them without
    // case. ASCII folding keeps the byte length and has no context rules (unlike
    // Unicode lowercasing, e.g. the final sigma), so a second pass changes nothing.
    let path = if matches!(host.as_str(), "github.com" | "gitlab.com" | "bitbucket.org") {
        path.to_ascii_lowercase()
    } else {
        path
    };

    Some((host, path))
}

pub fn canonical_identity(host_path: &str) -> Option<String> {
    let (host, mut path) = split_canonical(host_path)?;
    // Strip every trailing ".git", after case folding: the client, the route and
    // the store each canonicalize a scope, so a second pass must change nothing.
    while let Some(stripped) = path.strip_suffix(".git") {
        path = stripped.trim_end_matches('/').to_string();
    }
    if path.is_empty() {
        return None;
    }

    Some(format!("{host}/{path}"))
}

/// An owner pattern `host/owner/*` reduced to its normalised `host/owner`
/// prefix. Unlike an identity, a `.git` suffix is kept on the prefix.
pub fn owner_prefix(entry: &str) -> Option<String> {
    if entry.starts_with('~') || entry.starts_with('/') || entry.contains(char::is_whitespace) {
        return None;
    }
    let prefix = entry.strip_suffix("/*")?;
    if prefix.contains('*') {
        return None;
    }
    let (host, path) = split_canonical(prefix)?;
    if !host.contains('.') || path.is_empty() {
        return None;
    }

    Some(format!("{host}/{path}"))
}

/// Whether one canonical identity sits under an owner prefix. Canonical
/// identities have no trailing slash and no empty segments, so the next byte
/// decides a whole segment.
pub fn matches_owner(identity: &str, prefix: &str) -> bool {
    identity.starts_with(prefix) && identity.as_bytes().get(prefix.len()) == Some(&b'/')
}

pub fn is_repo_identity(value: &str) -> bool {
    canonical_identity(value).as_deref() == Some(value)
}

pub fn normalize_remote(url: &str) -> Option<String> {
    let trimmed = url.trim();

    let (host, path) = if let Some((scheme, rest)) = trimmed.split_once("://") {
        if !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "ssh" | "git" | "http" | "https" | "git+ssh" | "ssh+git"
        ) {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let host = host.split(':').next()?;
        (host, path)
    } else {
        let (head, path) = trimmed.split_once(':')?;
        if head.contains('/') {
            return None;
        }
        let host = head.rsplit_once('@').map_or(head, |(_, host)| host);
        (host, path)
    };

    canonical_identity(&format!("{host}/{path}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoContext {
    pub identity: Option<String>,
    pub note: Option<String>,
}

impl RepoContext {
    fn with_note(note: &str) -> RepoContext {
        RepoContext {
            identity: None,
            note: Some(note.to_string()),
        }
    }
}

pub fn detect(dir: &Path) -> RepoContext {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .arg("remote")
        .arg("-v")
        .output();

    let output = match output {
        Ok(output) => output,
        Err(_) => return RepoContext::with_note("git not found"),
    };
    if !output.status.success() {
        return RepoContext::with_note("not a git repository");
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let mut origin: Option<&str> = None;
    let mut others: Vec<&str> = Vec::new();
    for line in text.lines() {
        let mut fields = line.split('\t');
        let Some(name) = fields.next() else {
            continue;
        };
        let Some(rest) = fields.next() else {
            continue;
        };
        if !rest.trim_end().ends_with("(fetch)") {
            continue;
        }
        let url = rest.trim_end().trim_end_matches("(fetch)").trim_end();

        if name == "origin" {
            origin = Some(url);
        } else {
            others.push(url);
        }
    }

    let chosen = if let Some(url) = origin {
        Some(url)
    } else if others.len() == 1 {
        Some(others[0])
    } else if others.is_empty() {
        return RepoContext::with_note("no git remote");
    } else {
        return RepoContext::with_note("several git remotes and none is origin");
    };

    match chosen.and_then(normalize_remote) {
        Some(identity) => RepoContext {
            identity: Some(identity),
            note: None,
        },
        None => RepoContext::with_note("git remote is a local path or unsupported URL"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_identity_table() {
        let table = [
            ("github.com/Acme/Widgets", Some("github.com/acme/widgets")),
            (
                "github.com/acme/widgets.git",
                Some("github.com/acme/widgets"),
            ),
            (
                "GitHub.com//acme//widgets/",
                Some("github.com/acme/widgets"),
            ),
            (
                "Git.Example.com/Team/Repo.git",
                Some("git.example.com/Team/Repo"),
            ),
            ("global", None),
            ("github.com", None),
            ("github.com/", None),
            ("github.com:22/a/b", None),
            ("https://github.com/a/b", None),
            ("github.com/a b/c", None),
        ];

        for (input, expected) in table {
            assert_eq!(
                canonical_identity(input).as_deref(),
                expected,
                "input {input:?}"
            );
        }

        let long = format!("github.com/{}/x", "a".repeat(300));
        assert_eq!(canonical_identity(&long), None);
    }

    #[test]
    fn canonical_identity_is_idempotent() {
        for input in [
            "github.com/Acme/X.git.git",
            "github.com/acme/X.GIT",
            "gitlab.com/Acme/X.Git.GIT",
            "git.example.com/Team/Repo.GIT",
            "git.example.com/Team/Repo.git.git.git",
            "git.example.com/Team/Repo.git/.git",
            "github.com/acme/widgets",
            "github.com/AΣ.git",
            "github.com/AΣ",
        ] {
            let once = canonical_identity(input).unwrap();

            assert_eq!(
                canonical_identity(&once).as_deref(),
                Some(once.as_str()),
                "{input}"
            );
            assert!(is_repo_identity(&once), "{input}");
        }
        assert_eq!(
            canonical_identity("github.com/acme/x.git.git").as_deref(),
            Some("github.com/acme/x")
        );
        assert_eq!(
            normalize_remote("git@github.com:acme/x.git.git.git").as_deref(),
            Some("github.com/acme/x")
        );
        assert_eq!(
            canonical_identity("github.com/acme/X.GIT").as_deref(),
            Some("github.com/acme/x")
        );
        assert_eq!(canonical_identity("github.com/.git"), None);
        assert_eq!(
            canonical_identity("github.com/AΣ.git"),
            canonical_identity("github.com/AΣ")
        );

        let long_unicode = format!("github.com/{}", "İ".repeat(100));
        let once = canonical_identity(&long_unicode).unwrap();
        assert_eq!(once.len(), long_unicode.len());
        assert_eq!(canonical_identity(&once), Some(once.clone()));
    }

    #[test]
    fn owner_prefix_table() {
        let table = [
            (
                "github.com/JBandAssociates/*",
                Some("github.com/jbandassociates"),
            ),
            ("GitHub.com/Acme/*", Some("github.com/acme")),
            ("gitlab.com/Group//Sub/*", Some("gitlab.com/group/sub")),
            ("git.example.com/Team/*", Some("git.example.com/Team")),
            (
                "git.example.com/Team.git/*",
                Some("git.example.com/Team.git"),
            ),
            ("github.com/*", None),
            ("github.com//*", None),
            ("github.com/a*/x", None),
            ("github.com/acme/**", None),
            ("github.com/acme*/*", None),
            ("*/acme/*", None),
            ("https://github.com/acme/*", None),
            ("localhost/acme/*", None),
            ("git@github.com/acme/*", None),
            ("github.com:22/acme/*", None),
            ("github.com/a b/*", None),
            ("github.com/acme /*", None),
            ("github.com/acme\t/*", None),
            (" github.com/acme/*", None),
            ("~/code/*", None),
            ("/srv/*", None),
            ("github.com/acme/widgets", None),
        ];

        for (input, expected) in table {
            assert_eq!(owner_prefix(input).as_deref(), expected, "input {input:?}");
        }
    }

    #[test]
    fn matches_owner_needs_a_whole_segment() {
        assert!(matches_owner("github.com/acme/widgets", "github.com/acme"));
        assert!(matches_owner(
            "github.com/acme/team/widgets",
            "github.com/acme"
        ));
        assert!(!matches_owner(
            "github.com/acmeco/widgets",
            "github.com/acme"
        ));
        assert!(!matches_owner("github.com/acme", "github.com/acme"));
        assert!(!matches_owner("gitlab.com/acme/widgets", "github.com/acme"));
        assert!(matches_owner(
            "git.example.com/Team.git/Repo",
            "git.example.com/Team.git"
        ));
    }

    #[test]
    fn is_repo_identity_means_already_canonical() {
        assert!(is_repo_identity("github.com/acme/widgets"));
        assert!(is_repo_identity("git.example.com/Team/Repo"));
        assert!(!is_repo_identity("github.com/Acme/Widgets"));
        assert!(!is_repo_identity("github.com/acme/widgets.git"));
    }

    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn git(dir: &Path, home: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();

        assert!(status.success(), "git {args:?} failed");
    }

    fn repository(parent: &Path, name: &str) -> PathBuf {
        let dir = parent.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, parent, &["init", "-q"]);

        dir
    }

    fn add_remote(dir: &Path, home: &Path, name: &str, url: &str) {
        git(dir, home, &["remote", "add", name, url]);
    }

    #[test]
    fn normalize_remote_table() {
        let table = [
            (
                "git@github.com:Acme/Widgets.git",
                Some("github.com/acme/widgets"),
            ),
            (
                "git@GitHub.com:acme/widgets",
                Some("github.com/acme/widgets"),
            ),
            (
                "https://github.com/acme/widgets",
                Some("github.com/acme/widgets"),
            ),
            (
                "https://user:tok@github.com/acme/widgets.git/",
                Some("github.com/acme/widgets"),
            ),
            (
                "ssh://git@github.com:22/acme/widgets.git",
                Some("github.com/acme/widgets"),
            ),
            (
                "git://github.com/acme/widgets.git",
                Some("github.com/acme/widgets"),
            ),
            (
                "ssh://git@github.com/acme/widgets",
                Some("github.com/acme/widgets"),
            ),
            (
                "ssh://git@Git.Example.com:2222/Team/Repo.git",
                Some("git.example.com/Team/Repo"),
            ),
            (
                "https://git.example.com/Team/Repo",
                Some("git.example.com/Team/Repo"),
            ),
            (
                "https://git.example.com/team/repo",
                Some("git.example.com/team/repo"),
            ),
            ("/srv/git/x.git", None),
            ("file:///srv/git/x.git", None),
            ("", None),
            ("https://github.com/", None),
        ];

        for (input, expected) in table {
            let normalized = normalize_remote(input);

            assert_eq!(normalized.as_deref(), expected, "input {input:?}");
            if let Some(identity) = normalized {
                assert!(is_repo_identity(&identity), "not canonical: {identity}");
            }
        }
    }

    #[test]
    fn detect_uses_origin() {
        let temp = tempdir();
        let dir = repository(temp.path(), "repo");
        add_remote(
            &dir,
            temp.path(),
            "upstream",
            "git@github.com:other/upstream.git",
        );
        add_remote(
            &dir,
            temp.path(),
            "origin",
            "git@github.com:Acme/Widgets.git",
        );

        let context = detect(&dir);

        assert_eq!(context.identity.as_deref(), Some("github.com/acme/widgets"));
        assert_eq!(context.note, None);
    }

    #[test]
    fn detect_uses_single_non_origin_remote() {
        let temp = tempdir();
        let dir = repository(temp.path(), "repo");
        add_remote(&dir, temp.path(), "fork", "git@github.com:acme/widgets.git");

        let context = detect(&dir);

        assert_eq!(context.identity.as_deref(), Some("github.com/acme/widgets"));
        assert_eq!(context.note, None);
    }

    #[test]
    fn detect_from_subdirectory() {
        let temp = tempdir();
        let dir = repository(temp.path(), "repo");
        add_remote(
            &dir,
            temp.path(),
            "origin",
            "git@github.com:acme/widgets.git",
        );
        let subdir = dir.join("src/deep");
        std::fs::create_dir_all(&subdir).unwrap();

        let context = detect(&subdir);

        assert_eq!(context.identity.as_deref(), Some("github.com/acme/widgets"));
    }

    #[test]
    fn detect_without_remote_notes_it() {
        let temp = tempdir();
        let dir = repository(temp.path(), "repo");

        let context = detect(&dir);

        assert_eq!(context.identity, None);
        assert_eq!(context.note.as_deref(), Some("no git remote"));
    }

    #[test]
    fn detect_several_remotes_without_origin() {
        let temp = tempdir();
        let dir = repository(temp.path(), "repo");
        add_remote(&dir, temp.path(), "one", "git@github.com:acme/one.git");
        add_remote(&dir, temp.path(), "two", "git@github.com:acme/two.git");

        let context = detect(&dir);

        assert_eq!(context.identity, None);
        assert_eq!(
            context.note.as_deref(),
            Some("several git remotes and none is origin")
        );
    }

    #[test]
    fn detect_outside_repo() {
        let temp = tempdir();

        let context = detect(temp.path());

        assert_eq!(context.identity, None);
        assert_eq!(context.note.as_deref(), Some("not a git repository"));
    }

    #[test]
    fn detect_local_path_remote() {
        let temp = tempdir();
        let dir = repository(temp.path(), "repo");
        add_remote(&dir, temp.path(), "origin", "/srv/git/x.git");

        let context = detect(&dir);

        assert_eq!(context.identity, None);
        assert_eq!(
            context.note.as_deref(),
            Some("git remote is a local path or unsupported URL")
        );
    }
}
