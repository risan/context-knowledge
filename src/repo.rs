pub fn canonical_identity(host_path: &str) -> Option<String> {
    let trimmed = host_path.trim();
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
    let mut path = path_part
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if let Some(stripped) = path.strip_suffix(".git") {
        path = stripped.to_string();
    }
    if path.is_empty() {
        return None;
    }

    let path = if matches!(host.as_str(), "github.com" | "gitlab.com" | "bitbucket.org") {
        path.to_lowercase()
    } else {
        path
    };

    Some(format!("{host}/{path}"))
}

pub fn is_repo_identity(value: &str) -> bool {
    canonical_identity(value).as_deref() == Some(value)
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
    fn is_repo_identity_means_already_canonical() {
        assert!(is_repo_identity("github.com/acme/widgets"));
        assert!(is_repo_identity("git.example.com/Team/Repo"));
        assert!(!is_repo_identity("github.com/Acme/Widgets"));
        assert!(!is_repo_identity("github.com/acme/widgets.git"));
    }
}
