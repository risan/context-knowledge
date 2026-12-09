use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use jiff::Timestamp;

use super::SessionHeader;
use crate::config::{CollectConfig, LocalPaths};
use crate::model::Harness;

pub const MAX_WALK_DIRS: usize = 200_000;

pub fn is_under(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathForms {
    pub written: PathBuf,
    pub resolved: PathBuf,
}

impl PathForms {
    pub fn of(path: &Path) -> PathForms {
        PathForms {
            written: path.to_path_buf(),
            resolved: resolve_existing_ancestor(path),
        }
    }
}

fn resolve_existing_ancestor(path: &Path) -> PathBuf {
    let mut remainder: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(&current) {
            let mut resolved = canonical;
            for part in remainder.iter().rev() {
                resolved.push(part);
            }

            return resolved;
        }
        let Some(name) = current.file_name().map(|name| name.to_os_string()) else {
            return path.to_path_buf();
        };
        remainder.push(name);
        if !current.pop() {
            return path.to_path_buf();
        }
    }
}

pub fn forms_under(path: &PathForms, root: &PathForms) -> bool {
    is_under(&path.written, &root.written)
        || is_under(&path.written, &root.resolved)
        || is_under(&path.resolved, &root.written)
        || is_under(&path.resolved, &root.resolved)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    OwnJob,
    Excluded,
    OutsideInclude,
    BeforeSetup,
    UnresolvedParent,
}

#[derive(Clone, Debug)]
pub struct ScopeRules {
    pub job_dir: PathForms,
    pub exclude_paths: Vec<PathForms>,
    pub exclude_repos: Vec<String>,
    pub exclude_owners: Vec<String>,
    pub include: Vec<PathForms>,
    pub include_repos: Vec<String>,
    pub include_owners: Vec<String>,
}

impl ScopeRules {
    pub fn new(paths: &LocalPaths, config: &CollectConfig) -> ScopeRules {
        let mut exclude_paths = vec![
            PathForms::of(&paths.home.join(".cache")),
            PathForms::of(Path::new("/tmp")),
        ];
        exclude_paths.extend(config.exclude_paths.iter().map(|path| PathForms::of(path)));

        ScopeRules {
            job_dir: PathForms::of(&paths.job_dir),
            exclude_paths,
            exclude_repos: config.exclude_repos.clone(),
            exclude_owners: config.exclude_owners.clone(),
            include: config
                .include
                .iter()
                .map(|path| PathForms::of(path))
                .collect(),
            include_repos: config.include_repos.clone(),
            include_owners: config.include_owners.clone(),
        }
    }

    /// Whether one canonical identity is excluded, by exact entry or owner
    /// pattern (exclude wins over every include).
    pub fn excludes_identity(&self, identity: &str) -> bool {
        self.exclude_repos.iter().any(|repo| repo == identity)
            || self
                .exclude_owners
                .iter()
                .any(|prefix| crate::repo::matches_owner(identity, prefix))
    }

    /// A canonical string of every effective exclusion, so persisted counts can
    /// be reset when the rules changed (D6).
    pub fn exclusion_key(&self) -> String {
        let mut lines = Vec::new();
        for root in &self.exclude_paths {
            lines.push(format!(
                "path\t{}\t{}",
                root.written.display(),
                root.resolved.display()
            ));
        }
        for repo in &self.exclude_repos {
            lines.push(format!("repo\t{repo}"));
        }
        for owner in &self.exclude_owners {
            lines.push(format!("owner\t{owner}"));
        }
        lines.sort();
        lines.join("\n")
    }

    /// The key persisted beside each session's touched counts: the touched-path
    /// detection version and every effective exclusion. A change of either
    /// counts the session again.
    pub fn rules_key(&self) -> String {
        let version = format!("touched-detection\t{}", super::touched::DETECTION_VERSION);
        let exclusions = self.exclusion_key();
        if exclusions.is_empty() {
            return version;
        }

        format!("{version}\n{exclusions}")
    }

    // The collection run passes each decision input explicitly (C7); bundling
    // them would only rename the same arguments.
    #[allow(clippy::too_many_arguments)]
    pub fn decide(
        &self,
        session: &SessionHeader,
        chain: &[&SessionHeader],
        identity_of: &dyn Fn(&SessionHeader) -> Option<String>,
        repos_under_includes: &BTreeSet<String>,
        tracked: bool,
        history: bool,
        setup_at: Option<Timestamp>,
    ) -> Result<(), SkipReason> {
        let all: Vec<&SessionHeader> = std::iter::once(session)
            .chain(chain.iter().copied())
            .collect();

        for header in &all {
            if forms_under(&PathForms::of(Path::new(&header.cwd)), &self.job_dir) {
                return Err(SkipReason::OwnJob);
            }
        }

        for header in &all {
            let cwd = PathForms::of(Path::new(&header.cwd));
            if self
                .exclude_paths
                .iter()
                .any(|root| forms_under(&cwd, root))
            {
                return Err(SkipReason::Excluded);
            }
            if let Some(identity) = identity_of(header)
                && self.excludes_identity(&identity)
            {
                return Err(SkipReason::Excluded);
            }
        }

        let root = chain.last().copied().unwrap_or(session);
        if !self.include.is_empty()
            || !self.include_repos.is_empty()
            || !self.include_owners.is_empty()
        {
            let cwd = PathForms::of(Path::new(&root.cwd));
            let under = self
                .include
                .iter()
                .any(|include| forms_under(&cwd, include));
            let identity = identity_of(root);
            let known_repo = identity
                .as_ref()
                .is_some_and(|identity| repos_under_includes.contains(identity));
            let listed = identity
                .as_ref()
                .is_some_and(|identity| self.include_repos.contains(identity));
            let matches_owner = identity.as_ref().is_some_and(|identity| {
                self.include_owners
                    .iter()
                    .any(|prefix| crate::repo::matches_owner(identity, prefix))
            });
            if !under && !known_repo && !listed && !matches_owner {
                return Err(SkipReason::OutsideInclude);
            }
        }

        if !history
            && !tracked
            && let Some(setup_at) = setup_at
            && root.started_at < setup_at
        {
            return Err(SkipReason::BeforeSetup);
        }

        Ok(())
    }
}

pub fn ancestors<'a>(
    session: &'a SessionHeader,
    map: &HashMap<(Harness, String), &'a SessionHeader>,
) -> Result<Vec<&'a SessionHeader>, SkipReason> {
    let mut chain = Vec::new();
    let mut visited: HashSet<(Harness, String)> = HashSet::new();
    let mut current = session;
    loop {
        if current.child && current.parent.is_none() {
            return Err(SkipReason::UnresolvedParent);
        }
        let Some(parent) = current.parent.as_deref() else {
            break;
        };
        let key = (current.harness, parent.to_string());
        let Some(parent_header) = map.get(&key).copied() else {
            return Err(SkipReason::UnresolvedParent);
        };
        if !visited.insert(key) {
            return Err(SkipReason::UnresolvedParent);
        }
        chain.push(parent_header);
        current = parent_header;
    }

    Ok(chain)
}

#[derive(Debug, Default)]
pub struct Identities {
    // Only what the file system says about a cwd is cached. The `repo_hint`
    // belongs to one session, so it is applied per header and never cached.
    detected: HashMap<String, Option<String>>,
}

impl Identities {
    pub fn new() -> Identities {
        Identities::default()
    }

    pub fn identity(&mut self, header: &SessionHeader, include: &[PathForms]) -> Option<String> {
        let detected = match self.detected.get(&header.cwd) {
            Some(cached) => cached.clone(),
            None => {
                let detected = detect(&header.cwd, include);
                self.detected.insert(header.cwd.clone(), detected.clone());

                detected
            }
        };

        detected.or_else(|| header.repo_hint.clone())
    }
}

fn detect(cwd: &str, include: &[PathForms]) -> Option<String> {
    let cwd = Path::new(cwd);
    if cwd.is_dir() {
        return crate::repo::detect(cwd).identity;
    }
    let ancestor = nearest_existing_ancestor(cwd)?;
    let ancestor_forms = PathForms::of(&ancestor);
    let root = include.iter().find(|root| {
        forms_under(&ancestor_forms, root) && !is_under(&root.written, &ancestor_forms.written)
    })?;
    let toplevel = git_toplevel(&ancestor)?;
    if !forms_under(&PathForms::of(&toplevel), root) {
        return None;
    }

    crate::repo::detect(&ancestor).identity
}

/// Maps a candidate path to a repository identity the way `Identities::detect`
/// maps a cwd: exclusions first, then git's own discovery and today's remote
/// rule. Caches live for one collection run.
pub struct RepoFinder {
    exclude_paths: Vec<PathForms>,
    toplevels: HashMap<PathBuf, Option<PathBuf>>,
    identities: HashMap<PathBuf, Option<String>>,
}

impl RepoFinder {
    pub fn new(rules: &ScopeRules) -> RepoFinder {
        RepoFinder {
            exclude_paths: rules.exclude_paths.clone(),
            toplevels: HashMap::new(),
            identities: HashMap::new(),
        }
    }

    pub fn identity(&mut self, path: &Path) -> Option<String> {
        if self.excluded(path) {
            return None;
        }

        let ancestor = nearest_existing_ancestor(path)?;
        // The kernel may reach an existing directory the written and lexical
        // forms hid (a symlink followed by a missing component and `..`).
        if self.excluded(&ancestor) {
            return None;
        }
        let toplevel = match self.toplevels.get(&ancestor) {
            Some(cached) => cached.clone(),
            None => {
                let toplevel = git_toplevel(&ancestor);
                self.toplevels.insert(ancestor, toplevel.clone());

                toplevel
            }
        }?;
        if self.excluded(&toplevel) {
            return None;
        }
        if let Some(identity) = self.identities.get(&toplevel) {
            return identity.clone();
        }
        let identity = crate::repo::detect(&toplevel).identity;
        self.identities.insert(toplevel, identity.clone());

        identity
    }

    fn excluded(&self, path: &Path) -> bool {
        let forms = PathForms::of(path);
        let lexical_forms = PathForms::of(&super::touched::lexical(path));

        self.exclude_paths
            .iter()
            .any(|root| forms_under(&forms, root) || forms_under(&lexical_forms, root))
    }
}

fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut current = path;
    loop {
        if current.is_dir() {
            return Some(current.to_path_buf());
        }
        current = current.parent()?;
    }
}

fn git_toplevel(dir: &Path) -> Option<PathBuf> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    Some(PathBuf::from(trimmed))
}

pub fn repos_under(roots: &[PathBuf], max_dirs: usize) -> (BTreeSet<String>, Option<String>) {
    let mut repos = BTreeSet::new();
    let mut error = None;
    let mut stack: Vec<PathBuf> = roots.iter().rev().cloned().collect();
    let mut visited = 0;

    while let Some(dir) = stack.pop() {
        visited += 1;
        if visited > max_dirs {
            error = Some(format!(
                "include-root walk stopped after {max_dirs} directories"
            ));

            break;
        }
        let Ok(metadata) = std::fs::symlink_metadata(&dir) else {
            continue;
        };
        if !metadata.is_dir() {
            continue;
        }
        if std::fs::symlink_metadata(dir.join(".git")).is_ok()
            && let Some(identity) = crate::repo::detect(&dir).identity
        {
            repos.insert(identity);
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if matches!(
                name.to_string_lossy().as_ref(),
                ".git" | "node_modules" | "vendor" | "target"
            ) {
                continue;
            }
            stack.push(path);
        }
    }

    (repos, error)
}

/// The include-root walk runs at most once per collection run and only when
/// there are path roots to walk.
#[derive(Debug, Default)]
pub struct IncludeWalk {
    repos: Option<BTreeSet<String>>,
}

impl IncludeWalk {
    pub fn repos(
        &mut self,
        roots: &[PathBuf],
        walk: impl FnOnce(&[PathBuf]) -> (BTreeSet<String>, Option<String>),
        refused: &mut Vec<String>,
    ) -> Option<&BTreeSet<String>> {
        if roots.is_empty() {
            return None;
        }
        if self.repos.is_none() {
            let (repos, error) = walk(roots);
            if let Some(error) = error {
                refused.push(error);
            }
            self.repos = Some(repos);
        }

        self.repos.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeSet, HashMap};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::*;
    use crate::model::Harness;

    fn ts(text: &str) -> jiff::Timestamp {
        text.parse().unwrap()
    }

    fn header(native_id: &str, cwd: &str) -> SessionHeader {
        SessionHeader {
            harness: Harness::Claude,
            native_id: native_id.to_string(),
            parent: None,
            cwd: cwd.to_string(),
            started_at: ts("2026-12-01T12:00:00Z"),
            version: None,
            repo_hint: None,
            child: false,
        }
    }

    fn child(native_id: &str, parent: &str, cwd: &str) -> SessionHeader {
        let mut header = header(native_id, cwd);
        header.parent = Some(parent.to_string());
        header.child = true;

        header
    }

    fn forms(path: &str) -> PathForms {
        PathForms::of(Path::new(path))
    }

    fn rules(job_dir: &str) -> ScopeRules {
        ScopeRules {
            job_dir: forms(job_dir),
            exclude_paths: vec![
                forms("/home/u/.cache"),
                forms("/tmp"),
                forms("/srv/scratch"),
            ],
            exclude_repos: vec!["github.com/acme/secret".to_string()],
            exclude_owners: Vec::new(),
            include: Vec::new(),
            include_repos: Vec::new(),
            include_owners: Vec::new(),
        }
    }

    fn identities(pairs: &[(&str, &str)]) -> HashMap<String, Option<String>> {
        pairs
            .iter()
            .map(|(cwd, identity)| (cwd.to_string(), Some(identity.to_string())))
            .collect()
    }

    fn identity_of<'a>(
        map: &'a HashMap<String, Option<String>>,
    ) -> impl Fn(&SessionHeader) -> Option<String> + 'a {
        move |session| map.get(&session.cwd).cloned().flatten()
    }

    fn no_walk() -> BTreeSet<String> {
        BTreeSet::new()
    }

    /// The production code runs `git` with the inherited environment, which
    /// would read the developer's git configuration. A test that reaches it
    /// runs again as a child test process whose environment holds only PATH, a
    /// temporary HOME and `GIT_CONFIG_NOSYSTEM`. Returns true in that child.
    fn in_clean_environment(test: &str) -> bool {
        if std::env::var_os("CK_CLEAN_TEST").is_some() {
            return true;
        }

        let home = tempfile::tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                format!("collect::scope::tests::{test}").as_str(),
                "--exact",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("CK_CLEAN_TEST", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{test} in a clean environment:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );

        false
    }

    #[test]
    fn is_under_matches_whole_components() {
        assert!(is_under(Path::new("/tmp/x"), Path::new("/tmp")));
        assert!(!is_under(Path::new("/tmpfoo"), Path::new("/tmp")));
        assert!(!is_under(
            Path::new("/home/u/code2"),
            Path::new("/home/u/code")
        ));
        assert!(is_under(
            Path::new("/home/u/code"),
            Path::new("/home/u/code")
        ));
        assert!(is_under(
            Path::new("/home/u/code/x"),
            Path::new("/home/u/code/")
        ));
    }

    #[test]
    fn symlinked_roots_match_both_forms() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let job_dir = home.join("data/ck/jobs");
        std::fs::create_dir_all(&job_dir).unwrap();
        let link = home.join("jobs-link");
        std::os::unix::fs::symlink(&job_dir, &link).unwrap();
        let excluded_real = home.join("scratch");
        std::fs::create_dir_all(&excluded_real).unwrap();
        let excluded_link = home.join("scratch-link");
        std::os::unix::fs::symlink(&excluded_real, &excluded_link).unwrap();

        let specs = ScopeRules {
            job_dir: PathForms::of(&job_dir),
            exclude_paths: vec![PathForms::of(&excluded_real)],
            exclude_repos: Vec::new(),
            exclude_owners: Vec::new(),
            include: Vec::new(),
            include_repos: Vec::new(),
            include_owners: Vec::new(),
        };
        let map = HashMap::new();

        for cwd in [link.join("run1"), job_dir.join("run2"), link.join("run9")] {
            let session = header("s1", cwd.to_str().unwrap());
            assert_eq!(
                specs.decide(
                    &session,
                    &[],
                    &identity_of(&map),
                    &no_walk(),
                    false,
                    true,
                    None
                ),
                Err(SkipReason::OwnJob),
                "{cwd:?}"
            );
        }
        for cwd in [excluded_link.join("a"), excluded_real.join("b")] {
            let session = header("s1", cwd.to_str().unwrap());
            assert_eq!(
                specs.decide(
                    &session,
                    &[],
                    &identity_of(&map),
                    &no_walk(),
                    false,
                    true,
                    None
                ),
                Err(SkipReason::Excluded),
                "{cwd:?}"
            );
        }
    }

    #[test]
    fn decision_table() {
        let setup = Some(ts("2026-12-01T12:00:00Z"));
        let job_root = header("job", "/work/jobs/run1");
        let ordinary = header("s1", "/work/widgets");

        // Job directory and a child of a job-directory session.
        assert_eq!(
            rules("/work/jobs").decide(
                &header("s1", "/work/jobs/run1"),
                &[],
                &identity_of(&HashMap::new()),
                &no_walk(),
                false,
                true,
                setup
            ),
            Err(SkipReason::OwnJob)
        );
        assert_eq!(
            rules("/work/jobs").decide(
                &header("s1", "/work/elsewhere"),
                &[&job_root],
                &identity_of(&HashMap::new()),
                &no_walk(),
                false,
                true,
                setup
            ),
            Err(SkipReason::OwnJob)
        );

        // Excluded paths.
        for cwd in ["/home/u/.cache/x", "/tmp/x", "/srv/scratch/y"] {
            assert_eq!(
                rules("/work/jobs").decide(
                    &header("s1", cwd),
                    &[],
                    &identity_of(&HashMap::new()),
                    &no_walk(),
                    false,
                    true,
                    setup
                ),
                Err(SkipReason::Excluded),
                "{cwd}"
            );
        }

        // Excluded repo identities, own and an ancestor's.
        let map = identities(&[("/work/widgets", "github.com/acme/secret")]);
        assert_eq!(
            rules("/work/jobs").decide(
                &ordinary,
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                setup
            ),
            Err(SkipReason::Excluded)
        );
        let excluded_root = header("root", "/work/secret-repo");
        let map = identities(&[("/work/secret-repo", "github.com/acme/secret")]);
        assert_eq!(
            rules("/work/jobs").decide(
                &child("s1", "root", "/work/widgets"),
                &[&excluded_root],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                setup
            ),
            Err(SkipReason::Excluded)
        );

        // Include roots.
        let include = ScopeRules {
            job_dir: forms("/work/jobs"),
            exclude_paths: vec![forms("/tmp")],
            exclude_repos: Vec::new(),
            exclude_owners: Vec::new(),
            include: vec![forms("/home/u/code")],
            include_repos: Vec::new(),
            include_owners: Vec::new(),
        };
        let map = HashMap::new();
        assert_eq!(
            include.decide(
                &header("s1", "/home/u/code/widgets"),
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                setup
            ),
            Ok(())
        );
        let mut found = BTreeSet::new();
        found.insert("github.com/acme/widgets".to_string());
        let map = identities(&[("/elsewhere/widgets-wt", "github.com/acme/widgets")]);
        assert_eq!(
            include.decide(
                &header("s1", "/elsewhere/widgets-wt"),
                &[],
                &identity_of(&map),
                &found,
                false,
                true,
                setup
            ),
            Ok(())
        );
        assert_eq!(
            include.decide(
                &header("s1", "/elsewhere/other"),
                &[],
                &identity_of(&HashMap::new()),
                &no_walk(),
                false,
                true,
                setup
            ),
            Err(SkipReason::OutsideInclude)
        );

        // Time scope.
        let mut older = header("s1", "/work/widgets");
        older.started_at = ts("2026-12-01T11:59:59Z");
        let mut equal = header("s2", "/work/widgets");
        equal.started_at = ts("2026-12-01T12:00:00Z");
        let history_rules = rules("/work/jobs");
        let map = HashMap::new();
        assert_eq!(
            history_rules.decide(
                &older,
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                false,
                setup
            ),
            Err(SkipReason::BeforeSetup)
        );
        assert_eq!(
            history_rules.decide(
                &older,
                &[],
                &identity_of(&map),
                &no_walk(),
                true,
                false,
                setup
            ),
            Ok(())
        );
        assert_eq!(
            history_rules.decide(
                &older,
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                setup
            ),
            Ok(())
        );
        assert_eq!(
            history_rules.decide(
                &equal,
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                false,
                setup
            ),
            Ok(())
        );
        let mut late_child = child("s3", "root", "/work/widgets");
        late_child.started_at = ts("2026-12-02T12:00:00Z");
        assert_eq!(
            history_rules.decide(
                &late_child,
                &[&older],
                &identity_of(&map),
                &no_walk(),
                false,
                false,
                setup
            ),
            Err(SkipReason::BeforeSetup)
        );
    }

    #[test]
    fn exclude_owner_wins_over_every_include() {
        let setup = Some(ts("2026-12-01T12:00:00Z"));
        let rules = ScopeRules {
            job_dir: forms("/work/jobs"),
            exclude_paths: vec![forms("/tmp")],
            exclude_repos: Vec::new(),
            exclude_owners: vec!["github.com/acme".to_string()],
            include: vec![forms("/home/u/code")],
            include_repos: vec!["github.com/acme/widgets".to_string()],
            include_owners: vec!["github.com/acme".to_string()],
        };

        // Matches the include root, an include identity and an include pattern.
        let map = identities(&[("/home/u/code/widgets", "github.com/acme/widgets")]);
        assert_eq!(
            rules.decide(
                &header("s1", "/home/u/code/widgets"),
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                setup
            ),
            Err(SkipReason::Excluded)
        );

        // A parent that matches the exclude pattern.
        let map = identities(&[
            ("/w/x", "github.com/other/x"),
            ("/w/widgets", "github.com/acme/widgets"),
        ]);
        let parent = header("parent", "/w/widgets");
        assert_eq!(
            rules.decide(
                &child("s1", "parent", "/w/x"),
                &[&parent],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                setup
            ),
            Err(SkipReason::Excluded)
        );

        // An intermediate ancestor that matches the exclude pattern.
        let map = identities(&[
            ("/w/x", "github.com/other/x"),
            ("/w/team", "github.com/acme/team/tool"),
            ("/w/y", "github.com/other/y"),
        ]);
        let parent = header("parent", "/w/team");
        let root = header("root", "/w/y");
        assert_eq!(
            rules.decide(
                &child("s1", "parent", "/w/x"),
                &[&parent, &root],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                setup
            ),
            Err(SkipReason::Excluded)
        );

        // An exclude identity beats an include pattern.
        let rules = ScopeRules {
            job_dir: forms("/work/jobs"),
            exclude_paths: Vec::new(),
            exclude_repos: vec!["github.com/acme/widgets".to_string()],
            exclude_owners: Vec::new(),
            include: Vec::new(),
            include_repos: Vec::new(),
            include_owners: vec!["github.com/acme".to_string()],
        };
        let map = identities(&[("/w/widgets", "github.com/acme/widgets")]);
        assert_eq!(
            rules.decide(
                &header("s1", "/w/widgets"),
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                setup
            ),
            Err(SkipReason::Excluded)
        );
    }

    #[test]
    fn include_owner_judges_the_chain_root() {
        let rules = ScopeRules {
            job_dir: forms("/work/jobs"),
            exclude_paths: Vec::new(),
            exclude_repos: Vec::new(),
            exclude_owners: Vec::new(),
            include: Vec::new(),
            include_repos: Vec::new(),
            include_owners: vec!["github.com/acme".to_string()],
        };

        let map = identities(&[("/w/widgets", "github.com/acme/widgets")]);
        assert_eq!(
            rules.decide(
                &header("s1", "/w/widgets"),
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                None
            ),
            Ok(())
        );
        let map = identities(&[("/w/x", "github.com/other/x")]);
        assert_eq!(
            rules.decide(
                &header("s1", "/w/x"),
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                None
            ),
            Err(SkipReason::OutsideInclude)
        );
        assert_eq!(
            rules.decide(
                &header("s1", "/w/no-repo"),
                &[],
                &identity_of(&HashMap::new()),
                &no_walk(),
                false,
                true,
                None
            ),
            Err(SkipReason::OutsideInclude)
        );

        // The chain root decides, not the session.
        let map = identities(&[
            ("/w/x", "github.com/other/x"),
            ("/w/widgets", "github.com/acme/widgets"),
        ]);
        let root = header("root", "/w/widgets");
        assert_eq!(
            rules.decide(
                &child("s1", "root", "/w/x"),
                &[&root],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                None
            ),
            Ok(())
        );
        let map = identities(&[
            ("/w/x", "github.com/acme/widgets"),
            ("/w/y", "github.com/other/x"),
        ]);
        let root = header("root", "/w/y");
        assert_eq!(
            rules.decide(
                &child("s1", "root", "/w/x"),
                &[&root],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                None
            ),
            Err(SkipReason::OutsideInclude)
        );

        // An included exact identity.
        let rules = ScopeRules {
            job_dir: forms("/work/jobs"),
            exclude_paths: Vec::new(),
            exclude_repos: Vec::new(),
            exclude_owners: Vec::new(),
            include: Vec::new(),
            include_repos: vec!["github.com/acme/widgets".to_string()],
            include_owners: Vec::new(),
        };
        let map = identities(&[("/w/widgets", "github.com/acme/widgets")]);
        assert_eq!(
            rules.decide(
                &header("s1", "/w/widgets"),
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                None
            ),
            Ok(())
        );
        let map = identities(&[("/w/other", "github.com/acme/other")]);
        assert_eq!(
            rules.decide(
                &header("s1", "/w/other"),
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                None
            ),
            Err(SkipReason::OutsideInclude)
        );
    }

    #[test]
    fn mixed_include_admits_through_any_alternative() {
        let rules = ScopeRules {
            job_dir: forms("/work/jobs"),
            exclude_paths: Vec::new(),
            exclude_repos: Vec::new(),
            exclude_owners: Vec::new(),
            include: vec![forms("/home/u/code")],
            include_repos: vec!["github.com/beta/one".to_string()],
            include_owners: vec!["github.com/acme".to_string()],
        };

        assert_eq!(
            rules.decide(
                &header("s1", "/home/u/code/x"),
                &[],
                &identity_of(&HashMap::new()),
                &no_walk(),
                false,
                true,
                None
            ),
            Ok(())
        );
        let map = identities(&[("/elsewhere/one", "github.com/beta/one")]);
        assert_eq!(
            rules.decide(
                &header("s1", "/elsewhere/one"),
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                None
            ),
            Ok(())
        );
        let map = identities(&[("/elsewhere/w", "github.com/acme/w")]);
        assert_eq!(
            rules.decide(
                &header("s1", "/elsewhere/w"),
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                None
            ),
            Ok(())
        );

        let map = identities(&[("/elsewhere/wt", "github.com/gamma/wt")]);
        let mut found = BTreeSet::new();
        found.insert("github.com/gamma/wt".to_string());
        assert_eq!(
            rules.decide(
                &header("s1", "/elsewhere/wt"),
                &[],
                &identity_of(&map),
                &found,
                false,
                true,
                None
            ),
            Ok(())
        );
        assert_eq!(
            rules.decide(
                &header("s1", "/elsewhere/wt"),
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                None
            ),
            Err(SkipReason::OutsideInclude)
        );

        let map = identities(&[("/elsewhere/z", "github.com/zeta/z")]);
        assert_eq!(
            rules.decide(
                &header("s1", "/elsewhere/z"),
                &[],
                &identity_of(&map),
                &no_walk(),
                false,
                true,
                None
            ),
            Err(SkipReason::OutsideInclude)
        );
    }

    #[test]
    fn codex_hint_meets_owner_patterns() {
        if !in_clean_environment("codex_hint_meets_owner_patterns") {
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();

        let include_rules = ScopeRules {
            job_dir: forms("/work/jobs"),
            exclude_paths: Vec::new(),
            exclude_repos: Vec::new(),
            exclude_owners: Vec::new(),
            include: Vec::new(),
            include_repos: Vec::new(),
            include_owners: vec!["github.com/acme".to_string()],
        };
        let exclude_rules = ScopeRules {
            job_dir: forms("/work/jobs"),
            exclude_paths: Vec::new(),
            exclude_repos: Vec::new(),
            exclude_owners: vec!["github.com/acme".to_string()],
            include: Vec::new(),
            include_repos: Vec::new(),
            include_owners: Vec::new(),
        };

        // (1) A non-git cwd judged by its hint.
        let plain = home.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let mut session = header("s1", plain.to_str().unwrap());
        session.repo_hint = Some("github.com/acme/x".to_string());
        let identities = RefCell::new(Identities::new());
        let identity_of = |header: &SessionHeader| {
            identities
                .borrow_mut()
                .identity(header, &include_rules.include)
        };
        assert_eq!(
            include_rules.decide(&session, &[], &identity_of, &no_walk(), false, true, None),
            Ok(())
        );
        assert_eq!(
            exclude_rules.decide(&session, &[], &identity_of, &no_walk(), false, true, None),
            Err(SkipReason::Excluded)
        );

        // (2) Git detection wins over the hint.
        let repo = repo(home, "other-y", "git@github.com:other/y.git");
        let mut session = header("s1", repo.to_str().unwrap());
        session.repo_hint = Some("github.com/acme/x".to_string());
        let identities = RefCell::new(Identities::new());
        let identity_of = |header: &SessionHeader| {
            identities
                .borrow_mut()
                .identity(header, &include_rules.include)
        };
        assert_eq!(
            include_rules.decide(&session, &[], &identity_of, &no_walk(), false, true, None),
            Err(SkipReason::OutsideInclude)
        );
        assert_eq!(
            exclude_rules.decide(&session, &[], &identity_of, &no_walk(), false, true, None),
            Ok(())
        );

        // (3) One cwd, two hints, one identity cache.
        let plain = home.join("plain");
        let mut hinted_acme = header("codex-1", plain.to_str().unwrap());
        hinted_acme.repo_hint = Some("github.com/acme/x".to_string());
        let mut hinted_other = header("codex-2", plain.to_str().unwrap());
        hinted_other.repo_hint = Some("github.com/other/y".to_string());
        let identities = RefCell::new(Identities::new());
        let identity_of = |header: &SessionHeader| {
            identities
                .borrow_mut()
                .identity(header, &include_rules.include)
        };
        assert_eq!(
            include_rules.decide(
                &hinted_acme,
                &[],
                &identity_of,
                &no_walk(),
                false,
                true,
                None
            ),
            Ok(())
        );
        assert_eq!(
            include_rules.decide(
                &hinted_other,
                &[],
                &identity_of,
                &no_walk(),
                false,
                true,
                None
            ),
            Err(SkipReason::OutsideInclude)
        );
        assert_eq!(
            include_rules.decide(
                &hinted_acme,
                &[],
                &identity_of,
                &no_walk(),
                false,
                true,
                None
            ),
            Ok(())
        );

        // (4) A deleted cwd without include path roots still uses the hint.
        let mut session = header("s1", home.join("deleted/x").to_str().unwrap());
        session.repo_hint = Some("github.com/acme/x".to_string());
        let identities = RefCell::new(Identities::new());
        let identity_of = |header: &SessionHeader| {
            identities
                .borrow_mut()
                .identity(header, &include_rules.include)
        };
        assert_eq!(
            include_rules.decide(&session, &[], &identity_of, &no_walk(), false, true, None),
            Ok(())
        );
        assert_eq!(
            exclude_rules.decide(&session, &[], &identity_of, &no_walk(), false, true, None),
            Err(SkipReason::Excluded)
        );
    }

    #[test]
    fn include_walk_never_starts_without_path_roots() {
        let mut include_walk = IncludeWalk::default();
        let mut refused = Vec::new();
        let mut calls = 0;
        let mut walker = |_: &[PathBuf]| {
            calls += 1;

            (BTreeSet::new(), None)
        };

        assert_eq!(include_walk.repos(&[], &mut walker, &mut refused), None);
        assert_eq!(include_walk.repos(&[], &mut walker, &mut refused), None);
        assert_eq!(calls, 0);
        assert!(refused.is_empty());
    }

    #[test]
    fn include_walk_starts_once_and_reports_its_error_once() {
        let roots = vec![PathBuf::from("/x")];
        let mut include_walk = IncludeWalk::default();
        let mut refused = Vec::new();
        let mut calls = 0;
        let mut walker = |walked: &[PathBuf]| {
            calls += 1;
            assert_eq!(walked, roots.as_slice());
            let mut repos = BTreeSet::new();
            repos.insert("github.com/acme/a".to_string());

            (
                repos,
                Some("include-root walk stopped after 3 directories".to_string()),
            )
        };

        for _ in 0..3 {
            let repos = include_walk
                .repos(&roots, &mut walker, &mut refused)
                .unwrap();
            assert!(repos.contains("github.com/acme/a"));
        }

        assert_eq!(calls, 1);
        assert_eq!(
            refused,
            vec!["include-root walk stopped after 3 directories"]
        );
    }

    // ---- git-backed tests ----

    fn git(dir: &Path, home: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git_text(dir: &Path, home: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?} failed");

        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn repo(parent: &Path, name: &str, remote: &str) -> PathBuf {
        let path = parent.join(name);
        std::fs::create_dir_all(&path).unwrap();
        git(&path, parent, &["init", "-q"]);
        git(&path, parent, &["remote", "add", "origin", remote]);
        std::fs::write(path.join("file.txt"), "x").unwrap();
        git(&path, parent, &["add", "."]);
        git(
            &path,
            parent,
            &[
                "-c",
                "user.name=ck",
                "-c",
                "user.email=ck@example.com",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        );

        path
    }

    #[test]
    fn repos_under_finds_every_repo_and_skips_dependency_trees() {
        if !in_clean_environment("repos_under_finds_every_repo_and_skips_dependency_trees") {
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let root = home.join("root");
        std::fs::create_dir_all(&root).unwrap();

        let shallow = repo(&root, "shallow", "git@github.com:acme/shallow.git");
        let deep_dir = root.join("a/b/c/d/e");
        std::fs::create_dir_all(&deep_dir).unwrap();
        repo(&deep_dir, "deep", "git@github.com:acme/deep.git");
        repo(
            &root.join(".hidden"),
            "hidden",
            "git@github.com:acme/hidden.git",
        );
        let outer = repo(&root, "outer", "git@github.com:acme/outer.git");
        repo(
            &outer.join("nested"),
            "nested",
            "git@github.com:acme/nested.git",
        );
        for tree in ["node_modules", "vendor", "target"] {
            repo(
                &root.join(tree),
                "dep",
                &format!("git@github.com:acme/{tree}-dep.git"),
            );
        }
        let outside = tempfile::tempdir().unwrap();
        repo(outside.path(), "linked", "git@github.com:acme/linked.git");
        std::os::unix::fs::symlink(outside.path(), root.join("link")).unwrap();

        let (repos, error) = repos_under(std::slice::from_ref(&root), MAX_WALK_DIRS);

        assert_eq!(error, None);
        let expected: BTreeSet<String> = [
            "github.com/acme/shallow",
            "github.com/acme/deep",
            "github.com/acme/hidden",
            "github.com/acme/outer",
            "github.com/acme/nested",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        assert_eq!(repos, expected, "shallow at {shallow:?}");
    }

    #[test]
    fn walk_stops_at_the_limit_with_an_error() {
        if !in_clean_environment("walk_stops_at_the_limit_with_an_error") {
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::create_dir_all(root.join("c")).unwrap();

        let (_, error) = repos_under(std::slice::from_ref(&root), 3);

        assert!(
            error
                .as_deref()
                .unwrap_or_default()
                .contains("3 directories"),
            "{error:?}"
        );
    }

    #[test]
    fn ancestry_has_no_depth_limit() {
        let mut headers = Vec::new();
        let mut root = header("h0", "/work/jobs/run1");
        root.child = false;
        headers.push(root);
        for index in 1..=12 {
            let parent = headers
                .last()
                .map(|header: &SessionHeader| header.native_id.clone())
                .unwrap();
            headers.push(child(&format!("h{index}"), &parent, "/work/elsewhere"));
        }
        let map: HashMap<(Harness, String), &SessionHeader> = headers
            .iter()
            .map(|header| ((header.harness, header.native_id.clone()), header))
            .collect();
        let leaf = headers.last().unwrap();

        let chain = ancestors(leaf, &map).unwrap();

        assert_eq!(chain.len(), 12);
        assert_eq!(chain.last().unwrap().native_id, "h0");
        assert_eq!(
            rules("/work/jobs").decide(
                leaf,
                &chain,
                &identity_of(&HashMap::new()),
                &no_walk(),
                false,
                true,
                None
            ),
            Err(SkipReason::OwnJob)
        );
    }

    #[test]
    fn unknown_format_parent_still_excludes_its_child() {
        let mut parent = header("root", "/srv/scratch/repo");
        parent.child = false;
        let session = child("s1", "root", "/work/widgets");
        let map = HashMap::from([((parent.harness, parent.native_id.clone()), &parent)]);

        let chain = ancestors(&session, &map).unwrap();
        let result = rules("/work/jobs").decide(
            &session,
            &chain,
            &identity_of(&HashMap::new()),
            &no_walk(),
            false,
            true,
            None,
        );

        assert_eq!(result, Err(SkipReason::Excluded));
    }

    #[test]
    fn missing_parent_or_cycle_is_unresolved() {
        let orphan = child("s1", "missing", "/work/widgets");
        assert_eq!(
            ancestors(&orphan, &HashMap::new()),
            Err(SkipReason::UnresolvedParent)
        );

        let mut a = child("a", "b", "/work/a");
        a.child = true;
        let mut b = child("b", "a", "/work/b");
        b.child = true;
        let map = HashMap::from([
            ((a.harness, "a".to_string()), &a),
            ((b.harness, "b".to_string()), &b),
        ]);
        assert_eq!(ancestors(&a, &map), Err(SkipReason::UnresolvedParent));

        let mut parentless = child("s1", "ignored", "/work/widgets");
        parentless.parent = None;
        assert_eq!(
            ancestors(&parentless, &HashMap::new()),
            Err(SkipReason::UnresolvedParent)
        );

        let grandchild = child("g", "middle", "/work/widgets");
        let mut middle = child("middle", "gone", "/work/widgets");
        middle.parent = None;
        let map = HashMap::from([((middle.harness, "middle".to_string()), &middle)]);
        assert_eq!(
            ancestors(&grandchild, &map),
            Err(SkipReason::UnresolvedParent)
        );
    }

    fn include(root: &Path) -> Vec<PathForms> {
        vec![PathForms::of(root)]
    }

    #[test]
    fn worktree_outside_include_root_has_the_repo_identity() {
        if !in_clean_environment("worktree_outside_include_root_has_the_repo_identity") {
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let code = home.join("code");
        std::fs::create_dir_all(&code).unwrap();
        let repo = repo(&code, "widgets", "git@github.com:acme/widgets.git");
        let worktree = home.join("elsewhere/widgets-wt");
        std::fs::create_dir_all(worktree.parent().unwrap()).unwrap();
        git(
            &repo,
            home,
            &["worktree", "add", "-q", worktree.to_str().unwrap()],
        );
        let session = header("s1", worktree.to_str().unwrap());

        let mut identities = Identities::new();
        let identity = identities.identity(&session, &include(&code));

        assert_eq!(identity.as_deref(), Some("github.com/acme/widgets"));
    }

    #[test]
    fn deleted_worktree_uses_existing_ancestor_under_include_root() {
        if !in_clean_environment("deleted_worktree_uses_existing_ancestor_under_include_root") {
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let code = home.join("code");
        std::fs::create_dir_all(&code).unwrap();
        let repo = repo(&code, "widgets", "git@github.com:acme/widgets.git");
        let worktree = code.join("widgets-wt");
        git(
            &repo,
            home,
            &["worktree", "add", "-q", worktree.to_str().unwrap()],
        );
        let cwd = worktree.join("src");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::remove_dir_all(&cwd).unwrap();
        let session = header("s1", cwd.to_str().unwrap());

        let mut identities = Identities::new();
        let identity = identities.identity(&session, &include(&code));

        assert_eq!(identity.as_deref(), Some("github.com/acme/widgets"));
    }

    #[test]
    fn deleted_dir_outside_include_roots_gets_no_identity_even_inside_a_home_repo() {
        if !in_clean_environment(
            "deleted_dir_outside_include_roots_gets_no_identity_even_inside_a_home_repo",
        ) {
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        repo(home, ".", "git@github.com:acme/home.git");
        let code = home.join("code");
        std::fs::create_dir_all(&code).unwrap();
        let other = home.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let session = header("s1", other.join("missing").to_str().unwrap());

        let mut identities = Identities::new();
        let identity = identities.identity(&session, &include(&code));

        assert_eq!(identity, None);
    }

    #[test]
    fn deleted_dir_under_an_include_root_ignores_a_repo_above_it() {
        if !in_clean_environment("deleted_dir_under_an_include_root_ignores_a_repo_above_it") {
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        repo(home, ".", "git@github.com:acme/home.git");
        let code = home.join("code");
        let group = code.join("group");
        std::fs::create_dir_all(&group).unwrap();
        let session = header("s1", group.join("removed-repo/src").to_str().unwrap());

        let mut identities = Identities::new();
        let identity = identities.identity(&session, &include(&code));

        assert_eq!(identity, None);
    }

    #[test]
    fn identity_falls_back_to_repo_hint() {
        if !in_clean_environment("identity_falls_back_to_repo_hint") {
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let plain = temp.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let mut session = header("s1", plain.to_str().unwrap());
        session.repo_hint = Some("github.com/acme/hinted".to_string());

        let mut identities = Identities::new();
        let identity = identities.identity(&session, &[]);

        assert_eq!(identity.as_deref(), Some("github.com/acme/hinted"));
    }

    #[test]
    fn repo_hint_is_never_shared_between_sessions_of_one_cwd() {
        if !in_clean_environment("repo_hint_is_never_shared_between_sessions_of_one_cwd") {
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let deleted = temp.path().join("deleted-worktree");
        let cwd = deleted.to_str().unwrap();
        let unhinted = header("claude-1", cwd);
        let mut secret = header("codex-1", cwd);
        secret.repo_hint = Some("github.com/acme/secret".to_string());
        let mut widgets = header("codex-2", cwd);
        widgets.repo_hint = Some("github.com/acme/widgets".to_string());

        let mut identities = Identities::new();
        assert_eq!(identities.identity(&unhinted, &[]), None);
        assert_eq!(
            identities.identity(&secret, &[]).as_deref(),
            Some("github.com/acme/secret")
        );
        assert_eq!(
            identities.identity(&widgets, &[]).as_deref(),
            Some("github.com/acme/widgets")
        );

        let mut identities = Identities::new();
        assert_eq!(
            identities.identity(&secret, &[]).as_deref(),
            Some("github.com/acme/secret")
        );
        assert_eq!(identities.identity(&unhinted, &[]), None);
    }

    #[test]
    fn rev_parse_toplevel_works_in_the_test_environment() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let repo = repo(home, "widgets", "git@github.com:acme/widgets.git");

        assert_eq!(
            git_text(&repo, home, &["rev-parse", "--show-toplevel"]),
            repo.to_str().unwrap()
        );
    }

    fn keyed(
        exclude_paths: &[&str],
        exclude_repos: &[&str],
        exclude_owners: &[&str],
        include_owner: Option<&str>,
    ) -> String {
        ScopeRules {
            job_dir: forms("/work/jobs"),
            exclude_paths: exclude_paths.iter().map(|path| forms(path)).collect(),
            exclude_repos: exclude_repos.iter().map(|repo| repo.to_string()).collect(),
            exclude_owners: exclude_owners
                .iter()
                .map(|owner| owner.to_string())
                .collect(),
            include: Vec::new(),
            include_repos: Vec::new(),
            include_owners: include_owner
                .map(|owner| vec![owner.to_string()])
                .unwrap_or_default(),
        }
        .exclusion_key()
    }

    #[test]
    fn excludes_identity_matches_repos_and_owner_patterns() {
        let rules = ScopeRules {
            job_dir: forms("/work/jobs"),
            exclude_paths: Vec::new(),
            exclude_repos: vec!["github.com/acme/secret".to_string()],
            exclude_owners: vec!["github.com/other".to_string()],
            include: Vec::new(),
            include_repos: Vec::new(),
            include_owners: Vec::new(),
        };

        assert!(rules.excludes_identity("github.com/acme/secret"));
        assert!(rules.excludes_identity("github.com/other/x"));
        assert!(!rules.excludes_identity("github.com/acme/a"));
        assert!(!rules.excludes_identity("github.com/otherx/y"));
    }

    #[test]
    fn rules_key_carries_the_detection_version_beside_the_exclusions() {
        let rules = |exclude_repos: &[&str]| ScopeRules {
            job_dir: forms("/work/jobs"),
            exclude_paths: Vec::new(),
            exclude_repos: exclude_repos.iter().map(|repo| repo.to_string()).collect(),
            exclude_owners: Vec::new(),
            include: Vec::new(),
            include_repos: Vec::new(),
            include_owners: Vec::new(),
        };
        let version = format!(
            "touched-detection\t{}",
            crate::collect::touched::DETECTION_VERSION
        );

        assert_eq!(rules(&[]).rules_key(), version);
        assert_eq!(
            rules(&["github.com/x/y"]).rules_key(),
            format!("{version}\nrepo\tgithub.com/x/y")
        );
        assert_ne!(rules(&[]).rules_key(), rules(&[]).exclusion_key());
    }

    #[test]
    fn exclusion_key_changes_with_any_exclusion() {
        let base = keyed(&["/work/a", "/work/b"], &["github.com/x/y"], &[], None);
        assert_eq!(
            base,
            keyed(&["/work/a", "/work/b"], &["github.com/x/y"], &[], None)
        );
        assert_eq!(
            base,
            keyed(&["/work/b", "/work/a"], &["github.com/x/y"], &[], None)
        );

        assert_ne!(
            base,
            keyed(
                &["/work/a", "/work/b", "/work/c"],
                &["github.com/x/y"],
                &[],
                None
            )
        );
        assert_ne!(
            base,
            keyed(
                &["/work/a", "/work/b"],
                &["github.com/x/y", "github.com/x/z"],
                &[],
                None
            )
        );
        assert_ne!(
            base,
            keyed(
                &["/work/a", "/work/b"],
                &["github.com/x/y"],
                &["github.com/x"],
                None
            )
        );

        assert_eq!(
            base,
            keyed(
                &["/work/a", "/work/b"],
                &["github.com/x/y"],
                &[],
                Some("github.com/acme")
            )
        );
    }

    #[test]
    fn repo_finder_maps_paths_to_repo_identities() {
        if !in_clean_environment("repo_finder_maps_paths_to_repo_identities") {
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let code = home.join("code");
        std::fs::create_dir_all(&code).unwrap();
        let a = repo(&code, "a", "git@github.com:acme/a.git");
        let n = code.join("n");
        std::fs::create_dir_all(&n).unwrap();
        git(&n, home, &["init", "-q"]);
        let scratch = home.join("scratch");
        let s = repo(&scratch, "s", "git@github.com:acme/s.git");
        let plain = home.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(s.join("nested")).unwrap();
        std::os::unix::fs::symlink(&s, a.join("link")).unwrap();
        std::os::unix::fs::symlink(s.join("nested"), a.join("deep")).unwrap();

        let rules = ScopeRules {
            job_dir: forms("/nonexistent-ck-job-dir"),
            exclude_paths: vec![PathForms::of(&scratch)],
            exclude_repos: Vec::new(),
            exclude_owners: Vec::new(),
            include: Vec::new(),
            include_repos: Vec::new(),
            include_owners: Vec::new(),
        };
        let mut finder = RepoFinder::new(&rules);

        assert_eq!(
            finder.identity(&a.join("src/missing.rs")).as_deref(),
            Some("github.com/acme/a")
        );
        assert_eq!(finder.identity(&a).as_deref(), Some("github.com/acme/a"));
        assert_eq!(finder.identity(&n.join("f")), None);
        assert_eq!(finder.identity(&plain.join("f")), None);
        assert_eq!(finder.identity(&s.join("f")), None);
        assert_eq!(finder.identity(&a.join("link/f")), None);
        assert_eq!(finder.identity(&a.join("deep/../f")), None);
        assert_eq!(finder.identity(&a.join("../scratch/s/f")), None);
        assert_eq!(finder.identity(&a.join("link/missing/../f")), None);
        assert_eq!(finder.identity(&a.join("deep/missing/../../f")), None);
        assert_eq!(finder.identity(Path::new("/nonexistent-ck/x")), None);
    }
}
