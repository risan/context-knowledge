use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::model::Harness;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub listen: Vec<SocketAddr>,
    pub db: PathBuf,
    pub jobs: JobSettings,
    pub providers: Vec<ProviderConfig>,
    pub embedding: EmbeddingConfig,
    pub schedules: ScheduleSettings,
}

pub struct ServerConfigInput<'a> {
    pub config_path: Option<&'a Path>,
    pub listen: Vec<String>,
    pub db: Option<&'a Path>,
    pub xdg_config_home: Option<&'a str>,
    pub home: Option<&'a str>,
    pub xdg_data_home: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub server: String,
    pub token: String,
}

pub struct ClientConfigInput<'a> {
    pub config_path: Option<&'a Path>,
    pub xdg_config_home: Option<&'a str>,
    pub home: Option<&'a str>,
    pub ck_server: Option<&'a str>,
    pub ck_token: Option<&'a str>,
}

#[derive(Default, Deserialize)]
struct ClientFileConfig {
    server: Option<String>,
    token: Option<String>,
}

/// A TOML error without the source excerpt the default message carries: the
/// failing line can hold an API key or a device token.
fn toml_error(text: &str, error: &toml::de::Error) -> String {
    let line = error
        .span()
        .and_then(|span| text.get(..span.start))
        .map(|before| before.matches('\n').count() + 1);

    match line {
        Some(line) => format!("line {line}: {}", error.message()),
        None => error.message().to_string(),
    }
}

pub fn load_client_config(input: ClientConfigInput<'_>) -> Result<ClientConfig, String> {
    let path = client_config_path(input.config_path, input.xdg_config_home, input.home)?;
    let file = match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str::<ClientFileConfig>(&text).map_err(|error| {
            format!(
                "invalid client config {}: {}",
                path.display(),
                toml_error(&text, &error)
            )
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ClientFileConfig::default(),
        Err(error) => {
            return Err(format!(
                "cannot read client config {}: {error}",
                path.display()
            ));
        }
    };

    let server = match input.ck_server {
        Some(server) => server.to_string(),
        None => file.server.ok_or_else(|| {
            format!(
                "no server configured; set server in {} or CK_SERVER",
                path.display()
            )
        })?,
    };
    if !server.starts_with("http://") {
        return Err(format!("server URL must start with http:// (got {server})"));
    }
    let server = server.trim_end_matches('/').to_string();

    let token = match input.ck_token {
        Some(token) => token.to_string(),
        None => file.token.ok_or_else(|| {
            format!(
                "no device token configured; set token in {} or CK_TOKEN",
                path.display()
            )
        })?,
    };

    Ok(ClientConfig { server, token })
}

pub fn client_config_path(
    config_flag: Option<&Path>,
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(path) = config_flag {
        return Ok(path.to_path_buf());
    }
    if let Some(xdg) = xdg_config_home {
        return Ok(PathBuf::from(xdg).join("ck").join("config.toml"));
    }
    if let Some(home) = home {
        return Ok(PathBuf::from(home)
            .join(".config")
            .join("ck")
            .join("config.toml"));
    }

    Err("no home directory to find the client config; set CK_CONFIG".to_string())
}

pub struct LocalPathsInput<'a> {
    pub home: Option<&'a str>,
    pub xdg_config_home: Option<&'a str>,
    pub xdg_data_home: Option<&'a str>,
    pub xdg_state_home: Option<&'a str>,
    pub ck_config: Option<&'a str>,
    pub cwd: &'a Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalPaths {
    pub home: PathBuf,
    pub config_home: PathBuf,
    pub data_home: PathBuf,
    pub state_home: PathBuf,
    pub client_config: PathBuf,
    pub state_dir: PathBuf,
    pub job_dir: PathBuf,
    pub claude_projects: PathBuf,
    pub claude_instructions: PathBuf,
    pub codex_sessions: PathBuf,
    pub codex_instructions: PathBuf,
    pub omp_sessions: PathBuf,
    pub omp_instructions: PathBuf,
    pub opencode_db: PathBuf,
    pub opencode_instructions: PathBuf,
    pub agy_root: PathBuf,
    pub agy_instructions: PathBuf,
    pub unit_dir: PathBuf,
}

fn absolute_dir(value: Option<&str>, name: &str) -> Result<Option<PathBuf>, String> {
    match value {
        Some(text) => {
            if text.is_empty() || !Path::new(text).is_absolute() {
                return Err(format!("{name} must be an absolute path (got {text:?})"));
            }

            Ok(Some(PathBuf::from(text)))
        }
        None => Ok(None),
    }
}

impl LocalPaths {
    pub fn resolve(input: LocalPathsInput<'_>) -> Result<LocalPaths, String> {
        let home = input
            .home
            .ok_or_else(|| "no home directory; set HOME".to_string())?;
        if home.is_empty() || !Path::new(home).is_absolute() {
            return Err(format!("HOME must be an absolute path (got {home:?})"));
        }
        let home = PathBuf::from(home);

        let config_home = absolute_dir(input.xdg_config_home, "XDG_CONFIG_HOME")?
            .unwrap_or_else(|| home.join(".config"));
        let data_home = absolute_dir(input.xdg_data_home, "XDG_DATA_HOME")?
            .unwrap_or_else(|| home.join(".local").join("share"));
        let state_home = absolute_dir(input.xdg_state_home, "XDG_STATE_HOME")?
            .unwrap_or_else(|| home.join(".local").join("state"));

        let client_config = match input.ck_config {
            Some(text) => {
                let path = PathBuf::from(text);
                if path.is_absolute() {
                    path
                } else {
                    input.cwd.join(path)
                }
            }
            None => config_home.join("ck").join("config.toml"),
        };

        Ok(LocalPaths {
            client_config,
            state_dir: state_home.join("ck"),
            job_dir: data_home.join("ck").join("jobs"),
            claude_projects: home.join(".claude").join("projects"),
            claude_instructions: home.join(".claude").join("CLAUDE.md"),
            codex_sessions: home.join(".codex").join("sessions"),
            codex_instructions: home.join(".codex").join("AGENTS.md"),
            omp_sessions: home.join(".omp").join("agent").join("sessions"),
            omp_instructions: home.join(".omp").join("agent").join("AGENTS.md"),
            opencode_db: data_home.join("opencode").join("opencode.db"),
            opencode_instructions: config_home.join("opencode").join("AGENTS.md"),
            agy_root: home.join(".gemini").join("antigravity-cli"),
            agy_instructions: home.join(".gemini").join("config").join("AGENTS.md"),
            unit_dir: config_home.join("systemd").join("user"),
            home,
            config_home,
            data_home,
            state_home,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectConfig {
    pub include: Vec<PathBuf>,
    pub include_repos: Vec<String>,
    pub include_owners: Vec<String>,
    pub exclude_paths: Vec<PathBuf>,
    pub exclude_repos: Vec<String>,
    pub exclude_owners: Vec<String>,
    /// The harnesses a run collects; every harness unless the config lists some.
    pub harnesses: Vec<Harness>,
}

impl Default for CollectConfig {
    fn default() -> CollectConfig {
        CollectConfig {
            include: Vec::new(),
            include_repos: Vec::new(),
            include_owners: Vec::new(),
            exclude_paths: Vec::new(),
            exclude_repos: Vec::new(),
            exclude_owners: Vec::new(),
            harnesses: Harness::ALL.to_vec(),
        }
    }
}

#[derive(Default, Deserialize)]
struct CollectFileConfig {
    #[serde(default)]
    collect: Option<CollectSection>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CollectSection {
    #[serde(default)]
    include: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    harnesses: Option<Vec<String>>,
}

pub fn load_collect_config(path: &Path, home: &Path) -> Result<CollectConfig, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CollectConfig::default());
        }
        Err(error) => {
            return Err(format!(
                "cannot read client config {}: {error}",
                path.display()
            ));
        }
    };
    let file = toml::from_str::<CollectFileConfig>(&text).map_err(|error| {
        format!(
            "invalid collect config {}: {}",
            path.display(),
            toml_error(&text, &error)
        )
    })?;
    let section = file.collect.unwrap_or_default();

    let mut config = CollectConfig::default();
    for entry in section.include {
        if is_path_entry(&entry) {
            config.include.push(expand_entry(&entry, home, path)?);
        } else if entry.contains('*') {
            config
                .include_owners
                .push(owner_pattern(&entry, "include", path)?);
        } else {
            let identity = crate::repo::canonical_identity(&entry).ok_or_else(|| {
                format!(
                    "collect include entry {entry:?} in {} is not an absolute path, repo identity or owner pattern",
                    path.display()
                )
            })?;
            if !has_dotted_host(&identity) {
                return Err(format!(
                    "collect include entry {entry:?} in {} is not an absolute path, repo identity or owner pattern",
                    path.display()
                ));
            }
            config.include_repos.push(identity);
        }
    }
    for entry in section.exclude {
        if is_path_entry(&entry) {
            config.exclude_paths.push(expand_entry(&entry, home, path)?);
        } else if entry.contains('*') {
            config
                .exclude_owners
                .push(owner_pattern(&entry, "exclude", path)?);
        } else {
            let identity = crate::repo::canonical_identity(&entry).ok_or_else(|| {
                format!(
                    "collect exclude entry {entry:?} in {} is not a path or repo identity",
                    path.display()
                )
            })?;
            config.exclude_repos.push(identity);
        }
    }
    if let Some(entries) = section.harnesses {
        config.harnesses.clear();
        for entry in entries {
            let harness = Harness::parse(&entry).ok_or_else(|| {
                let names: Vec<&str> = Harness::ALL.iter().map(Harness::as_str).collect();
                format!(
                    "collect harnesses entry {entry:?} in {} is not a harness ({})",
                    path.display(),
                    names.join(", ")
                )
            })?;
            if !config.harnesses.contains(&harness) {
                config.harnesses.push(harness);
            }
        }
    }

    Ok(config)
}

fn is_path_entry(entry: &str) -> bool {
    entry == "~" || entry.starts_with("~/") || entry.starts_with('/')
}

fn owner_pattern(entry: &str, key: &str, config: &Path) -> Result<String, String> {
    crate::repo::owner_prefix(entry).ok_or_else(|| {
        format!(
            "collect {key} entry {entry:?} in {} is not an owner pattern like host/owner/*",
            config.display()
        )
    })
}

fn has_dotted_host(identity: &str) -> bool {
    identity
        .split_once('/')
        .is_some_and(|(host, _)| host.contains('.'))
}

fn expand_entry(entry: &str, home: &Path, config: &Path) -> Result<PathBuf, String> {
    let expanded = if entry == "~" {
        home.to_path_buf()
    } else if let Some(rest) = entry.strip_prefix("~/") {
        home.join(rest)
    } else if entry.starts_with('/') {
        PathBuf::from(entry)
    } else {
        return Err(format!(
            "collect entry {entry:?} in {} must be an absolute path",
            config.display()
        ));
    };

    let mut text = expanded.to_string_lossy().to_string();
    while text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    let path = PathBuf::from(&text);
    if text
        .split('/')
        .any(|segment| segment == "." || segment == "..")
    {
        return Err(format!(
            "collect entry {entry:?} in {} must not contain '.' or '..' components",
            config.display()
        ));
    }

    Ok(path)
}

#[derive(Default, Deserialize)]
struct FileConfig {
    #[serde(default)]
    listen: Vec<String>,
    db: Option<String>,
    #[serde(default)]
    providers: Option<toml::Table>,
    #[serde(default)]
    jobs: Option<toml::Table>,
    #[serde(default)]
    embedding: Option<toml::Table>,
    #[serde(default)]
    consolidation: Option<toml::Table>,
    #[serde(default)]
    export: Option<toml::Table>,
}

pub fn load_server_config(input: ServerConfigInput<'_>) -> Result<ServerConfig, String> {
    let config_path = server_config_path(input.config_path, input.xdg_config_home, input.home)?;
    let file = read_file(&config_path, input.config_path.is_some())?;

    let entries = if input.listen.is_empty() {
        file.listen
    } else {
        input.listen
    };
    let listen = parse_listen(&entries, &config_path)?;

    let db = if let Some(db) = input.db {
        db.to_path_buf()
    } else if let Some(db) = file.db {
        PathBuf::from(db)
    } else {
        default_db_path(input.xdg_data_home, input.home)?
    };

    let providers = parse_providers(file.providers.as_ref(), false, &config_path)?;
    let jobs = parse_jobs(file.jobs.as_ref(), &config_path)?;
    let embedding = parse_embedding(
        file.embedding.as_ref(),
        &config_path,
        input.xdg_data_home,
        input.home,
    )?;
    let schedules = parse_schedules(
        file.consolidation.as_ref(),
        file.export.as_ref(),
        &config_path,
        input.home,
    )?;

    Ok(ServerConfig {
        listen,
        db,
        jobs,
        providers,
        embedding,
        schedules,
    })
}

pub fn resolve_db_path(
    db_flag: Option<&Path>,
    config_path: Option<&Path>,
    xdg_config_home: Option<&str>,
    home: Option<&str>,
    xdg_data_home: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(db) = db_flag {
        // An explicit --config must still exist and parse, as it must for serve.
        if let Some(path) = config_path {
            read_file(path, true)?;
        }

        return Ok(db.to_path_buf());
    }

    let path = server_config_path(config_path, xdg_config_home, home)?;
    let file = read_file(&path, config_path.is_some())?;
    if let Some(db) = file.db {
        return Ok(PathBuf::from(db));
    }

    default_db_path(xdg_data_home, home)
}

pub fn server_config_path(
    config_flag: Option<&Path>,
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(path) = config_flag {
        return Ok(path.to_path_buf());
    }
    if let Some(xdg) = xdg_config_home {
        return Ok(PathBuf::from(xdg).join("ck").join("server.toml"));
    }
    if let Some(home) = home {
        return Ok(PathBuf::from(home)
            .join(".config")
            .join("ck")
            .join("server.toml"));
    }

    Err("no home directory to find the server config; pass --config".to_string())
}

pub fn default_db_path(xdg_data_home: Option<&str>, home: Option<&str>) -> Result<PathBuf, String> {
    if let Some(xdg) = xdg_data_home {
        return Ok(PathBuf::from(xdg).join("ck").join("ck.db"));
    }
    if let Some(home) = home {
        return Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("ck")
            .join("ck.db"));
    }

    Err(
        "no data directory to store the database; set db in the server config or pass --db"
            .to_string(),
    )
}

fn read_file(path: &Path, required: bool) -> Result<FileConfig, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(|error| {
            format!(
                "invalid server config {}: {}",
                path.display(),
                toml_error(&text, &error)
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !required => {
            Ok(FileConfig::default())
        }
        Err(error) => Err(format!(
            "cannot read server config {}: {error}",
            path.display()
        )),
    }
}

pub fn check_listen_address(address: &SocketAddr) -> Result<(), String> {
    if address.ip().to_canonical().is_unspecified() {
        return Err(format!(
            "refusing to listen on all interfaces ({address}); configure a LAN or Tailscale address"
        ));
    }

    Ok(())
}

fn parse_listen(entries: &[String], path: &Path) -> Result<Vec<SocketAddr>, String> {
    if entries.is_empty() {
        return Err(format!(
            "no listen address configured; set listen in {} or pass --listen",
            path.display()
        ));
    }

    let mut addresses = Vec::new();
    for entry in entries {
        let address: SocketAddr = entry
            .parse()
            .map_err(|_| format!("invalid listen address {entry:?}: expected ip:port"))?;
        check_listen_address(&address)?;
        addresses.push(address);
    }

    Ok(addresses)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(
        dir: &std::path::Path,
        listen: Vec<String>,
        config: Option<PathBuf>,
        db: Option<PathBuf>,
    ) -> Result<ServerConfig, String> {
        let xdg_config = dir.join("config");
        let home = dir.join("home");
        let xdg_data = dir.join("data");

        load_server_config(ServerConfigInput {
            config_path: config.as_deref(),
            listen,
            db: db.as_deref(),
            xdg_config_home: Some(xdg_config.to_str().unwrap()),
            home: Some(home.to_str().unwrap()),
            xdg_data_home: Some(xdg_data.to_str().unwrap()),
        })
    }

    fn values(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn listen_requires_an_address() {
        let temp = tempfile::tempdir().unwrap();

        let error = load(temp.path(), values(&[]), None, None).unwrap_err();

        assert!(error.contains("no listen address"), "{error}");
    }

    #[test]
    fn listen_rejects_unspecified_addresses() {
        let temp = tempfile::tempdir().unwrap();

        for listen in ["0.0.0.0:7878", "[::]:7878", "[::ffff:0.0.0.0]:7878"] {
            let error = load(temp.path(), values(&[listen]), None, None).unwrap_err();

            assert!(error.contains("all interfaces"), "{listen}: {error}");
        }
    }

    #[test]
    fn listen_accepts_mapped_specific_address() {
        let temp = tempfile::tempdir().unwrap();

        let config = load(
            temp.path(),
            values(&["[::ffff:127.0.0.1]:7878"]),
            None,
            None,
        )
        .unwrap();

        assert_eq!(config.listen[0].to_string(), "[::ffff:127.0.0.1]:7878");
    }

    #[test]
    fn listen_rejects_hostnames() {
        let temp = tempfile::tempdir().unwrap();

        let error = load(temp.path(), values(&["localhost:7878"]), None, None).unwrap_err();

        assert!(error.contains("localhost:7878"), "{error}");
    }

    fn write_config(dir: &std::path::Path, text: &str) -> PathBuf {
        let path = dir.join("server.toml");
        std::fs::write(&path, text).unwrap();

        path
    }

    #[test]
    fn listen_flags_replace_config_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = write_config(
            temp.path(),
            "listen = [\"127.0.0.1:1111\"]\ndb = \"from-file.db\"\n",
        );

        let config = load(temp.path(), values(&["127.0.0.1:2222"]), Some(path), None).unwrap();

        assert_eq!(config.listen.len(), 1);
        assert_eq!(config.listen[0].to_string(), "127.0.0.1:2222");
        assert_eq!(config.db, PathBuf::from("from-file.db"));
    }

    #[test]
    fn db_flag_replaces_config_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = write_config(
            temp.path(),
            "listen = [\"127.0.0.1:1111\"]\ndb = \"from-file.db\"\n",
        );

        let config = load(
            temp.path(),
            values(&[]),
            Some(path),
            Some(PathBuf::from("flag.db")),
        )
        .unwrap();

        assert_eq!(config.db, PathBuf::from("flag.db"));
    }

    #[test]
    fn admin_db_flag_still_requires_an_explicit_config() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing.toml");
        let db = PathBuf::from("flag.db");

        let error = resolve_db_path(Some(&db), Some(&missing), None, None, None).unwrap_err();
        assert!(error.contains("missing.toml"), "{error}");

        let path = write_config(temp.path(), "db = \"from-file.db\"\n");
        assert_eq!(
            resolve_db_path(Some(&db), Some(&path), None, None, None).unwrap(),
            db
        );
    }

    #[test]
    fn default_paths_follow_xdg_then_home() {
        assert_eq!(
            server_config_path(None, Some("/xdg"), Some("/home")).unwrap(),
            PathBuf::from("/xdg/ck/server.toml")
        );
        assert_eq!(
            server_config_path(None, None, Some("/home")).unwrap(),
            PathBuf::from("/home/.config/ck/server.toml")
        );
        assert_eq!(
            default_db_path(Some("/xdg"), Some("/home")).unwrap(),
            PathBuf::from("/xdg/ck/ck.db")
        );
        assert_eq!(
            default_db_path(None, Some("/home")).unwrap(),
            PathBuf::from("/home/.local/share/ck/ck.db")
        );
    }
}

#[cfg(test)]
mod local_tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn input<'a>(
        home: Option<&'a str>,
        config: Option<&'a str>,
        data: Option<&'a str>,
        state: Option<&'a str>,
        ck_config: Option<&'a str>,
        cwd: &'a Path,
    ) -> LocalPathsInput<'a> {
        LocalPathsInput {
            home,
            xdg_config_home: config,
            xdg_data_home: data,
            xdg_state_home: state,
            ck_config,
            cwd,
        }
    }

    #[test]
    fn local_paths_follow_xdg_then_home() {
        let cwd = Path::new("/w");

        let paths = LocalPaths::resolve(input(
            Some("/home/u"),
            Some("/x/config"),
            Some("/x/data"),
            Some("/x/state"),
            None,
            cwd,
        ))
        .unwrap();
        assert_eq!(paths.home, PathBuf::from("/home/u"));
        assert_eq!(paths.config_home, PathBuf::from("/x/config"));
        assert_eq!(paths.data_home, PathBuf::from("/x/data"));
        assert_eq!(paths.state_home, PathBuf::from("/x/state"));
        assert_eq!(
            paths.client_config,
            PathBuf::from("/x/config/ck/config.toml")
        );
        assert_eq!(paths.state_dir, PathBuf::from("/x/state/ck"));
        assert_eq!(paths.job_dir, PathBuf::from("/x/data/ck/jobs"));
        assert_eq!(
            paths.claude_projects,
            PathBuf::from("/home/u/.claude/projects")
        );
        assert_eq!(
            paths.claude_instructions,
            PathBuf::from("/home/u/.claude/CLAUDE.md")
        );
        assert_eq!(
            paths.codex_sessions,
            PathBuf::from("/home/u/.codex/sessions")
        );
        assert_eq!(
            paths.codex_instructions,
            PathBuf::from("/home/u/.codex/AGENTS.md")
        );
        assert_eq!(
            paths.omp_sessions,
            PathBuf::from("/home/u/.omp/agent/sessions")
        );
        assert_eq!(
            paths.omp_instructions,
            PathBuf::from("/home/u/.omp/agent/AGENTS.md")
        );
        assert_eq!(
            paths.opencode_db,
            PathBuf::from("/x/data/opencode/opencode.db")
        );
        assert_eq!(
            paths.opencode_instructions,
            PathBuf::from("/x/config/opencode/AGENTS.md")
        );
        assert_eq!(
            paths.agy_root,
            PathBuf::from("/home/u/.gemini/antigravity-cli")
        );
        assert_eq!(
            paths.agy_instructions,
            PathBuf::from("/home/u/.gemini/config/AGENTS.md")
        );
        assert_eq!(paths.unit_dir, PathBuf::from("/x/config/systemd/user"));

        let paths =
            LocalPaths::resolve(input(Some("/home/u"), None, None, None, None, cwd)).unwrap();
        assert_eq!(
            paths.client_config,
            PathBuf::from("/home/u/.config/ck/config.toml")
        );
        assert_eq!(paths.config_home, PathBuf::from("/home/u/.config"));
        assert_eq!(paths.data_home, PathBuf::from("/home/u/.local/share"));
        assert_eq!(paths.state_home, PathBuf::from("/home/u/.local/state"));
        assert_eq!(paths.state_dir, PathBuf::from("/home/u/.local/state/ck"));
        assert_eq!(paths.job_dir, PathBuf::from("/home/u/.local/share/ck/jobs"));
        assert_eq!(
            paths.opencode_db,
            PathBuf::from("/home/u/.local/share/opencode/opencode.db")
        );
        assert_eq!(
            paths.opencode_instructions,
            PathBuf::from("/home/u/.config/opencode/AGENTS.md")
        );
        assert_eq!(
            paths.unit_dir,
            PathBuf::from("/home/u/.config/systemd/user")
        );
    }

    #[test]
    fn local_paths_need_home() {
        let error =
            LocalPaths::resolve(input(None, None, None, None, None, Path::new("/w"))).unwrap_err();

        assert!(error.contains("HOME"), "{error}");
    }

    #[test]
    fn local_paths_make_ck_config_absolute() {
        let paths = LocalPaths::resolve(input(
            Some("/home/u"),
            None,
            None,
            None,
            Some("custom/ck.toml"),
            Path::new("/w"),
        ))
        .unwrap();

        assert_eq!(paths.client_config, PathBuf::from("/w/custom/ck.toml"));
    }

    #[test]
    fn local_paths_refuse_relative_xdg_or_home() {
        let error =
            LocalPaths::resolve(input(Some("home"), None, None, None, None, Path::new("/w")))
                .unwrap_err();
        assert!(error.contains("HOME"), "{error}");

        let cases = [
            (Some("rel"), None, None, "XDG_CONFIG_HOME"),
            (None, Some("rel"), None, "XDG_DATA_HOME"),
            (None, None, Some("rel"), "XDG_STATE_HOME"),
        ];
        for (config, data, state, name) in cases {
            let error = LocalPaths::resolve(input(
                Some("/home/u"),
                config,
                data,
                state,
                None,
                Path::new("/w"),
            ))
            .unwrap_err();
            assert!(error.contains(name), "{error}");
        }
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn collect_config_parses_include_and_exclude() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let path = temp.path().join("config.toml");
        write(
            &path,
            "server = \"http://x\"\n[collect]\ninclude = [\"~/code\"]\n\
             exclude = [\"~/scratch\", \"github.com/Acme/Secret.git\", \"/srv/x/\"]\n\
             [other]\nkey = 1\n",
        );

        let config = load_collect_config(&path, &home).unwrap();

        assert_eq!(config.include, vec![home.join("code")]);
        assert_eq!(
            config.exclude_paths,
            vec![home.join("scratch"), PathBuf::from("/srv/x")]
        );
        assert_eq!(config.exclude_repos, vec!["github.com/acme/secret"]);
    }

    #[test]
    fn collect_config_defaults_when_missing() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");

        let config = load_collect_config(&temp.path().join("missing.toml"), &home).unwrap();
        assert!(config.include.is_empty());
        assert!(config.exclude_paths.is_empty());
        assert!(config.exclude_repos.is_empty());
        assert_eq!(config.harnesses, Harness::ALL);

        let path = temp.path().join("config.toml");
        write(
            &path,
            "server = \"http://x\"\n[collect]\ninclude = [\"~/code\"]\n",
        );
        let config = load_collect_config(&path, &home).unwrap();
        assert_eq!(config.harnesses, Harness::ALL);
    }

    #[test]
    fn collect_config_lists_harnesses() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let path = temp.path().join("config.toml");

        write(
            &path,
            "[collect]\nharnesses = [\"agy\", \"claude\", \"agy\"]\n",
        );
        let config = load_collect_config(&path, &home).unwrap();
        assert_eq!(config.harnesses, [Harness::Agy, Harness::Claude]);

        write(&path, "[collect]\nharnesses = []\n");
        let config = load_collect_config(&path, &home).unwrap();
        assert!(config.harnesses.is_empty());

        write(&path, "[collect]\nharnesses = [\"omp\", \"gemini\"]\n");
        let error = load_collect_config(&path, &home).unwrap_err();
        assert!(error.contains("\"gemini\""), "{error}");
        assert!(error.contains(&path.display().to_string()), "{error}");
    }

    #[test]
    fn collect_config_parses_owner_patterns_and_include_identities() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let path = temp.path().join("config.toml");
        write(
            &path,
            "[collect]\n\
             include = [\"~/code\", \"github.com/Acme/Widgets.git\", \"github.com/JBandAssociates/*\", \"gitlab.com/Group//Sub/*\"]\n\
             exclude = [\"~/scratch\", \"github.com/Acme/Secret\", \"git.example.com/Team/*\", \"git.example.com/Team.git/*\", \"localhost/acme/x\"]\n",
        );

        let config = load_collect_config(&path, &home).unwrap();

        assert_eq!(config.include, vec![home.join("code")]);
        assert_eq!(config.include_repos, vec!["github.com/acme/widgets"]);
        assert_eq!(
            config.include_owners,
            vec!["github.com/jbandassociates", "gitlab.com/group/sub"]
        );
        assert_eq!(config.exclude_paths, vec![home.join("scratch")]);
        assert_eq!(
            config.exclude_repos,
            vec!["github.com/acme/secret", "localhost/acme/x"]
        );
        assert_eq!(
            config.exclude_owners,
            vec!["git.example.com/Team", "git.example.com/Team.git"]
        );
    }

    #[test]
    fn collect_config_rejects_bad_entries() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");

        let cases = [
            ("include = [\"relative/path\"]\n", "relative/path"),
            ("include = [\"~/code/../secret\"]\n", "~/code/../secret"),
            ("include = [\"/srv/./x\"]\n", "/srv/./x"),
            ("include = [\"github.com/*\"]\n", "github.com/*"),
            ("include = [\"github.com/a*/x\"]\n", "github.com/a*/x"),
            ("include = [\"github.com/acme/**\"]\n", "github.com/acme/**"),
            ("include = [\"*/acme/*\"]\n", "*/acme/*"),
            (
                "include = [\"https://github.com/acme/*\"]\n",
                "https://github.com/acme/*",
            ),
            ("include = [\"localhost/acme/*\"]\n", "localhost/acme/*"),
            ("include = [\"github.com/acme /*\"]\n", "github.com/acme /*"),
            ("exclude = [\"github.com/acme /*\"]\n", "github.com/acme /*"),
            ("exclude = [\"github.com/*\"]\n", "github.com/*"),
            ("exclude = [\"github.com/a*/x\"]\n", "github.com/a*/x"),
            ("exclude = [\"github.com/acme/**\"]\n", "github.com/acme/**"),
            ("exclude = [\"*/acme/*\"]\n", "*/acme/*"),
            (
                "exclude = [\"https://github.com/acme/*\"]\n",
                "https://github.com/acme/*",
            ),
            ("exclude = [\"localhost/acme/*\"]\n", "localhost/acme/*"),
            ("exclude = [\"https://x/y\"]\n", "https://x/y"),
            ("exlude = []\n", "exlude"),
        ];

        for (index, (line, expected)) in cases.into_iter().enumerate() {
            let path = temp.path().join(format!("bad-{index}.toml"));
            write(&path, &format!("[collect]\n{line}"));

            let error = load_collect_config(&path, &home).unwrap_err();

            assert!(error.contains(expected), "{line}: {error}");
            assert!(
                error.contains(&path.display().to_string()),
                "{line}: {error}"
            );
        }
    }
}

#[cfg(test)]
mod client_tests {
    use std::path::PathBuf;

    use super::*;

    fn load(
        dir: &std::path::Path,
        config: Option<PathBuf>,
        ck_server: Option<&str>,
        ck_token: Option<&str>,
    ) -> Result<ClientConfig, String> {
        let xdg_config = dir.join("config");
        let home = dir.join("home");

        load_client_config(ClientConfigInput {
            config_path: config.as_deref(),
            xdg_config_home: Some(xdg_config.to_str().unwrap()),
            home: Some(home.to_str().unwrap()),
            ck_server,
            ck_token,
        })
    }

    #[test]
    fn client_env_overrides_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        std::fs::write(&path, "server = \"http://file:1\"\ntoken = \"from-file\"\n").unwrap();

        let config = load(
            temp.path(),
            Some(path),
            Some("http://env:2"),
            Some("from-env"),
        )
        .unwrap();

        assert_eq!(config.server, "http://env:2");
        assert_eq!(config.token, "from-env");
    }

    #[test]
    fn client_requires_http_url() {
        let temp = tempfile::tempdir().unwrap();

        let error = load(temp.path(), None, Some("https://host:1"), Some("token")).unwrap_err();

        assert!(error.contains("must start with http://"), "{error}");
    }

    #[test]
    fn client_missing_server_names_config_path() {
        let temp = tempfile::tempdir().unwrap();

        let error = load(temp.path(), None, None, None).unwrap_err();

        assert!(error.contains("no server configured"), "{error}");
        assert!(
            error.contains(
                &temp
                    .path()
                    .join("config")
                    .join("ck")
                    .join("config.toml")
                    .display()
                    .to_string()
            ),
            "{error}"
        );
    }

    #[test]
    fn client_strips_trailing_slash() {
        let temp = tempfile::tempdir().unwrap();

        let config = load(temp.path(), None, Some("http://host:7878/"), Some("token")).unwrap();

        assert_eq!(config.server, "http://host:7878");
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmbeddingModel {
    None,
    E5Small,
    TestHash { concepts: Vec<Vec<String>> },
}

impl EmbeddingModel {
    pub fn name(&self) -> &'static str {
        match self {
            EmbeddingModel::None => "none",
            EmbeddingModel::E5Small => crate::embedding::e5::E5_SMALL.name,
            EmbeddingModel::TestHash { .. } => "test-hash",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddingConfig {
    pub model: EmbeddingModel,
    pub dir: PathBuf,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEmbedding {
    model: Option<String>,
    dir: Option<String>,
    concepts: Option<Vec<Vec<String>>>,
}

const DEFAULT_EMBEDDING_MODEL: &str = "multilingual-e5-small";

pub fn default_model_dir(
    name: &str,
    xdg_data_home: Option<&str>,
    home: Option<&str>,
) -> Result<PathBuf, String> {
    let base = if let Some(xdg) = xdg_data_home {
        PathBuf::from(xdg)
    } else if let Some(home) = home {
        PathBuf::from(home).join(".local").join("share")
    } else {
        return Err(
            "no data directory to store the embedding model; set XDG_DATA_HOME or HOME".to_string(),
        );
    };

    Ok(base.join("ck").join("models").join(name))
}

fn parse_embedding(
    table: Option<&toml::Table>,
    path: &Path,
    xdg_data_home: Option<&str>,
    home: Option<&str>,
) -> Result<EmbeddingConfig, String> {
    let raw = match table {
        Some(table) => RawEmbedding::deserialize(toml::Value::Table(table.clone()))
            .map_err(|error| format!("invalid [embedding] in {}: {error}", path.display()))?,
        None => RawEmbedding::default(),
    };

    let name = raw
        .model
        .clone()
        .unwrap_or_else(|| DEFAULT_EMBEDDING_MODEL.to_string());
    let model = match name.as_str() {
        "none" => EmbeddingModel::None,
        "test-hash" => EmbeddingModel::TestHash {
            concepts: raw.concepts.clone().unwrap_or_default(),
        },
        DEFAULT_EMBEDDING_MODEL => EmbeddingModel::E5Small,
        other => {
            return Err(format!(
                "invalid [embedding] in {}: unknown model {other:?}; use {DEFAULT_EMBEDDING_MODEL}, none or test-hash",
                path.display()
            ));
        }
    };
    if raw.concepts.is_some() && !matches!(model, EmbeddingModel::TestHash { .. }) {
        return Err(format!(
            "invalid [embedding] in {}: concepts are only for test-hash",
            path.display()
        ));
    }

    let dir = match &raw.dir {
        Some(dir) => {
            if !Path::new(dir).is_absolute() {
                return Err(format!(
                    "invalid [embedding] in {}: dir must be an absolute path",
                    path.display()
                ));
            }

            PathBuf::from(dir)
        }
        None => default_model_dir(&name, xdg_data_home, home)?,
    };

    Ok(EmbeddingConfig { model, dir })
}

/// Reads only `[embedding]`; `ck model install`, `ck eval` and `ck bench prepare`
/// use it. A missing default config file gives the defaults.
pub fn load_embedding_config(
    config_path: Option<&Path>,
    xdg_config_home: Option<&str>,
    home: Option<&str>,
    xdg_data_home: Option<&str>,
) -> Result<EmbeddingConfig, String> {
    let path = server_config_path(config_path, xdg_config_home, home)?;
    let file = read_file(&path, config_path.is_some())?;

    parse_embedding(file.embedding.as_ref(), &path, xdg_data_home, home)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Every {
    pub secs: u64,
    pub text: String,
}

pub fn parse_every(text: &str) -> Result<Option<Every>, String> {
    let text = text.trim();
    if text == "off" {
        return Ok(None);
    }
    let Some(unit) = text.chars().last() else {
        return Err("every must be a positive number and s, m, h or d".to_string());
    };
    let (number, seconds) = match unit {
        's' => (&text[..text.len() - 1], 1u64),
        'm' => (&text[..text.len() - 1], 60),
        'h' => (&text[..text.len() - 1], 3_600),
        'd' => (&text[..text.len() - 1], 86_400),
        _ => return Err(format!("every {text:?} must end in s, m, h or d")),
    };
    let count: u64 = number
        .parse()
        .map_err(|_| format!("every {text:?} is not a positive number"))?;
    if count == 0 {
        return Err(format!("every {text:?} must be positive"));
    }
    let secs = count
        .checked_mul(seconds)
        .ok_or_else(|| format!("every {text:?} is too large"))?;
    if secs > 365 * 86_400 {
        return Err(format!("every {text:?} is longer than 365 days"));
    }

    Ok(Some(Every {
        secs,
        text: text.to_string(),
    }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleSettings {
    pub consolidation: Option<Every>,
    pub unused_days: i64,
    pub export: Option<Every>,
    pub export_dir: Option<PathBuf>,
    pub export_push: bool,
}

impl Default for ScheduleSettings {
    fn default() -> Self {
        ScheduleSettings {
            consolidation: parse_every("24h").ok().flatten(),
            unused_days: 90,
            export: parse_every("24h").ok().flatten(),
            export_dir: None,
            export_push: true,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConsolidation {
    every: Option<String>,
    unused_days: Option<i64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExport {
    every: Option<String>,
    dir: Option<String>,
    push: Option<bool>,
}

/// An absolute path, or one under `~`; a relative path would be taken from the
/// server's working directory.
fn export_dir(dir: &str, home: Option<&str>, path: &Path) -> Result<PathBuf, String> {
    let rest = if dir == "~" {
        Some("")
    } else {
        dir.strip_prefix("~/")
    };
    if let Some(rest) = rest {
        let home = home
            .filter(|home| Path::new(home).is_absolute())
            .ok_or_else(|| {
                format!(
                    "invalid [export] in {}: dir starts with ~ but HOME is not set",
                    path.display()
                )
            })?;

        return Ok(Path::new(home).join(rest));
    }
    if !Path::new(dir).is_absolute() {
        return Err(format!(
            "invalid [export] in {}: dir must be an absolute path",
            path.display()
        ));
    }

    Ok(PathBuf::from(dir))
}

fn parse_schedules(
    consolidation: Option<&toml::Table>,
    export: Option<&toml::Table>,
    path: &Path,
    home: Option<&str>,
) -> Result<ScheduleSettings, String> {
    let mut settings = ScheduleSettings::default();
    if let Some(table) = consolidation {
        let raw = RawConsolidation::deserialize(toml::Value::Table(table.clone()))
            .map_err(|error| format!("invalid [consolidation] in {}: {error}", path.display()))?;
        if let Some(every) = raw.every {
            settings.consolidation = parse_every(&every).map_err(|error| {
                format!("invalid [consolidation] in {}: {error}", path.display())
            })?;
        }
        if let Some(days) = raw.unused_days {
            if !(1..=3650).contains(&days) {
                return Err(format!(
                    "invalid [consolidation] unused_days in {}: must be 1 to 3650",
                    path.display()
                ));
            }
            settings.unused_days = days;
        }
    }
    if let Some(table) = export {
        let raw = RawExport::deserialize(toml::Value::Table(table.clone()))
            .map_err(|error| format!("invalid [export] in {}: {error}", path.display()))?;
        if let Some(every) = raw.every {
            settings.export = parse_every(&every)
                .map_err(|error| format!("invalid [export] in {}: {error}", path.display()))?;
        }
        if let Some(dir) = raw.dir {
            settings.export_dir = Some(export_dir(&dir, home, path)?);
        }
        if let Some(push) = raw.push {
            settings.export_push = push;
        }
    }

    Ok(settings)
}

/// The `routes` key of `[jobs] judge`.
pub const JUDGE_ROUTE: &str = "judge";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSettings {
    /// Provider name per job type; `judge` routes the judge step of extraction
    /// jobs.
    pub routes: std::collections::BTreeMap<String, String>,
    pub settle_minutes: i64,
    pub poll_secs: u64,
    pub step_timeout_secs: u64,
    /// Steps the built-in worker runs at once.
    pub workers: usize,
    /// How tool results appear in an extract prompt (`[jobs]
    /// tool_result_keep`); default a 2,000-char cut.
    pub tool_results: ToolResults,
    /// Extract sessions stored with a parent session; off skips their pending
    /// jobs.
    pub subagents: bool,
}

impl Default for JobSettings {
    fn default() -> JobSettings {
        JobSettings {
            routes: std::collections::BTreeMap::new(),
            settle_minutes: 30,
            poll_secs: 10,
            step_timeout_secs: 900,
            workers: 4,
            tool_results: ToolResults::Cut(2_000),
            subagents: false,
        }
    }
}

/// How tool results appear in an extract prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolResults {
    /// Sent whole (`tool_result_keep = 0`).
    Whole,
    /// A long result keeps this many chars at each end around a marker.
    Cut(usize),
    /// Every result becomes a marker (`tool_result_keep = "none"`).
    LeftOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    Deepseek,
    OpencodeGo,
    /// Anthropic's OpenAI-compatible chat-completions endpoint.
    Anthropic,
    Claude,
    Codex,
    /// Google Antigravity CLI (`agy`).
    Agy,
}

impl ProviderKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProviderKind::Deepseek => "deepseek",
            ProviderKind::OpencodeGo => "opencode-go",
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::Claude => "claude",
            ProviderKind::Codex => "codex",
            ProviderKind::Agy => "agy",
        }
    }

    pub fn is_cli(&self) -> bool {
        matches!(
            self,
            ProviderKind::Claude | ProviderKind::Codex | ProviderKind::Agy
        )
    }

    fn default_base_url(&self) -> Option<&'static str> {
        match self {
            ProviderKind::Deepseek => Some("https://api.deepseek.com"),
            ProviderKind::OpencodeGo => Some("https://opencode.ai/inference/go/openai/v1"),
            ProviderKind::Anthropic => Some("https://api.anthropic.com/v1"),
            ProviderKind::Claude | ProviderKind::Codex | ProviderKind::Agy => None,
        }
    }

    fn default_model(&self) -> &'static str {
        match self {
            ProviderKind::Deepseek => "deepseek-flash",
            ProviderKind::OpencodeGo => "deepseek-v4.1-flash",
            ProviderKind::Anthropic => "claude-sonnet-5-5",
            ProviderKind::Claude => "sonnet",
            ProviderKind::Codex => "gpt-6-luna",
            ProviderKind::Agy => "gemini-4-neon-medium",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ProviderConfig {
    pub name: String,
    pub kind: ProviderKind,
    pub model: String,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub json_mode: bool,
    pub max_output_tokens: Option<u32>,
    pub max_input_chars: usize,
    pub command: Option<String>,
    pub effort: Option<String>,
    pub home: Option<PathBuf>,
    /// Extra top-level fields of the chat-completions body (`extra_body`).
    pub extra_body: Option<serde_json::Map<String, serde_json::Value>>,
}

// The API key must never reach a log line, a panic message or a stored error.
impl std::fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .field(
                "api_key",
                &self.api_key.as_ref().map(|_| "[redacted]".to_string()),
            )
            .field("json_mode", &self.json_mode)
            .field("max_output_tokens", &self.max_output_tokens)
            .field("max_input_chars", &self.max_input_chars)
            .field("command", &self.command)
            .field("effort", &self.effort)
            .field("home", &self.home)
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProvider {
    kind: ProviderKind,
    model: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    json_mode: Option<bool>,
    max_output_tokens: Option<u32>,
    max_input_chars: Option<usize>,
    command: Option<String>,
    effort: Option<String>,
    home: Option<String>,
    extra_body: Option<toml::Table>,
}

/// Body fields `extra_body` must not set: they carry the step itself.
const RESERVED_BODY_KEYS: [&str; 3] = ["model", "messages", "stream"];
const EXTRA_BODY_MAX_BYTES: usize = 8 * 1024;
const EXTRA_BODY_MAX_DEPTH: usize = 8;

fn json_of_toml(value: &toml::Value, depth: usize) -> Result<serde_json::Value, String> {
    if depth > EXTRA_BODY_MAX_DEPTH {
        return Err(format!(
            "is nested deeper than {EXTRA_BODY_MAX_DEPTH} levels"
        ));
    }

    Ok(match value {
        toml::Value::String(text) => serde_json::Value::String(text.clone()),
        toml::Value::Integer(number) => serde_json::Value::from(*number),
        toml::Value::Float(number) => serde_json::Number::from_f64(*number)
            .map(serde_json::Value::Number)
            .ok_or_else(|| "holds a float that is not finite".to_string())?,
        toml::Value::Boolean(flag) => serde_json::Value::Bool(*flag),
        toml::Value::Datetime(datetime) => serde_json::Value::String(datetime.to_string()),
        toml::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .map(|item| json_of_toml(item, depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        toml::Value::Table(table) => serde_json::Value::Object(json_of_table(table, depth + 1)?),
    })
}

fn json_of_table(
    table: &toml::Table,
    depth: usize,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    table
        .iter()
        .map(|(key, value)| Ok((key.clone(), json_of_toml(value, depth)?)))
        .collect()
}

fn parse_extra_body(
    name: &str,
    path: &Path,
    table: &toml::Table,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    if let Some(key) = RESERVED_BODY_KEYS
        .iter()
        .find(|key| table.contains_key(**key))
    {
        return Err(provider_error(
            name,
            path,
            format!("extra_body must not set {key}: ck sets model, messages and stream itself"),
        ));
    }
    let body = json_of_table(table, 1)
        .map_err(|error| provider_error(name, path, format!("extra_body {error}")))?;
    let size = serde_json::to_string(&body).map_or(usize::MAX, |text| text.len());
    if size > EXTRA_BODY_MAX_BYTES {
        return Err(provider_error(
            name,
            path,
            format!("extra_body must be at most {EXTRA_BODY_MAX_BYTES} bytes as JSON"),
        ));
    }

    Ok(body)
}

pub(crate) fn valid_provider_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }

    name.len() <= 64
        && chars.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || character == '_'
                || character == '-'
        })
}

fn provider_error(name: &str, path: &Path, why: impl std::fmt::Display) -> String {
    format!("invalid provider {name} in {}: {why}", path.display())
}

fn check_base_url(
    name: &str,
    path: &Path,
    kind: ProviderKind,
    raw: Option<String>,
) -> Result<String, String> {
    let default = kind
        .default_base_url()
        .ok_or_else(|| provider_error(name, path, "a cli provider has no base_url"))?;
    let url = raw.unwrap_or_else(|| default.to_string());
    let url = url.trim_end_matches('/').to_string();
    if url.starts_with("https://") {
        return Ok(url);
    }

    let Some(rest) = url.strip_prefix("http://") else {
        return Err(provider_error(
            name,
            path,
            format!("base_url {url:?} must start with https:// (or http:// on loopback)"),
        ));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // `http://127.0.0.1@remote.example` connects to remote.example: user info
    // would hide the real host.
    if authority.contains('@') {
        return Err(provider_error(
            name,
            path,
            format!("base_url {url:?} must not contain user info (@)"),
        ));
    }
    let host = if let Some(after) = authority.strip_prefix('[') {
        after.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        return Ok(url);
    }

    Err(provider_error(
        name,
        path,
        format!("base_url {url:?} uses plain http:// on a non-loopback host"),
    ))
}

fn build_provider(
    name: &str,
    raw: RawProvider,
    allow_cli: bool,
    path: &Path,
) -> Result<ProviderConfig, String> {
    if !valid_provider_name(name) {
        return Err(provider_error(
            name,
            path,
            "the name must be 1 to 64 characters of a-z, 0-9, _ and -",
        ));
    }

    let max_input_chars = raw.max_input_chars.unwrap_or(150_000);
    if !(32_000..=1_000_000).contains(&max_input_chars) {
        return Err(provider_error(
            name,
            path,
            "max_input_chars must be 32000 to 1000000",
        ));
    }

    if raw.kind.is_cli() {
        if !allow_cli {
            return Err(format!(
                "provider {name}: claude, codex and agy run in ck worker on a client"
            ));
        }
        for (present, field) in [
            (raw.api_key.is_some(), "api_key"),
            (raw.base_url.is_some(), "base_url"),
            (raw.json_mode.is_some(), "json_mode"),
            (raw.max_output_tokens.is_some(), "max_output_tokens"),
            (raw.extra_body.is_some(), "extra_body"),
        ] {
            if present {
                return Err(provider_error(
                    name,
                    path,
                    format!("{field} is not allowed for a cli provider"),
                ));
            }
        }
        if let Some(effort) = &raw.effort
            && (effort.is_empty()
                || effort.len() > 16
                || !effort
                    .chars()
                    .all(|character| character.is_ascii_lowercase()))
        {
            return Err(provider_error(
                name,
                path,
                "effort must be 1 to 16 characters of a-z",
            ));
        }
        let home = match raw.kind {
            ProviderKind::Codex => {
                let home = raw.home.ok_or_else(|| {
                    provider_error(
                        name,
                        path,
                        "codex needs home: a separate CODEX_HOME with its own login and no AGENTS.md",
                    )
                })?;
                if !Path::new(&home).is_absolute() {
                    return Err(provider_error(name, path, "home must be an absolute path"));
                }

                Some(PathBuf::from(home))
            }
            _ => {
                if raw.home.is_some() {
                    return Err(provider_error(name, path, "home is only allowed for codex"));
                }

                None
            }
        };

        return Ok(ProviderConfig {
            name: name.to_string(),
            kind: raw.kind,
            model: raw
                .model
                .unwrap_or_else(|| raw.kind.default_model().to_string()),
            base_url: None,
            api_key: None,
            json_mode: false,
            max_output_tokens: None,
            max_input_chars,
            command: raw.command,
            effort: raw.effort,
            home,
            extra_body: None,
        });
    }

    for (present, field) in [
        (raw.command.is_some(), "command"),
        (raw.effort.is_some(), "effort"),
        (raw.home.is_some(), "home"),
    ] {
        if present {
            return Err(provider_error(
                name,
                path,
                format!("{field} is not allowed for an http provider"),
            ));
        }
    }
    let api_key = raw
        .api_key
        .filter(|key| !key.is_empty())
        .ok_or_else(|| provider_error(name, path, "api_key is required"))?;
    let base_url = check_base_url(name, path, raw.kind, raw.base_url)?;
    let json_mode = raw.json_mode.unwrap_or(raw.kind == ProviderKind::Deepseek);
    // Anthropic's endpoint refuses `response_format: json_object`; every step
    // already parses a JSON object out of the answer text.
    if json_mode && raw.kind == ProviderKind::Anthropic {
        return Err(provider_error(
            name,
            path,
            "json_mode is not supported by anthropic; leave it unset",
        ));
    }
    let extra_body = match &raw.extra_body {
        Some(table) => Some(parse_extra_body(name, path, table)?),
        None => None,
    };

    Ok(ProviderConfig {
        name: name.to_string(),
        kind: raw.kind,
        model: raw
            .model
            .unwrap_or_else(|| raw.kind.default_model().to_string()),
        base_url: Some(base_url),
        api_key: Some(api_key),
        json_mode,
        max_output_tokens: raw.max_output_tokens,
        max_input_chars,
        command: None,
        effort: None,
        home: None,
        extra_body,
    })
}

pub fn parse_providers(
    table: Option<&toml::Table>,
    allow_cli: bool,
    path: &Path,
) -> Result<Vec<ProviderConfig>, String> {
    let Some(table) = table else {
        return Ok(Vec::new());
    };
    let mut names: Vec<&String> = table.keys().collect();
    names.sort();
    let mut providers = Vec::new();
    for name in names {
        let value = &table[name];
        if !value.is_table() {
            return Err(provider_error(
                name,
                path,
                "expected a [providers.<name>] table",
            ));
        }
        let raw = RawProvider::deserialize(value.clone())
            .map_err(|error| provider_error(name, path, error))?;
        providers.push(build_provider(name, raw, allow_cli, path)?);
    }

    Ok(providers)
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawJobSettings {
    extraction: Option<String>,
    judge: Option<String>,
    correction: Option<String>,
    consolidation: Option<String>,
    repo_check: Option<String>,
    settle_minutes: Option<i64>,
    poll_secs: Option<u64>,
    step_timeout_secs: Option<u64>,
    workers: Option<i64>,
    tool_result_keep: Option<RawToolResultKeep>,
    subagents: Option<bool>,
}

#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "tool_result_keep must be 0 or 500 to 20000, or \"none\""
)]
enum RawToolResultKeep {
    Chars(i64),
    Word(String),
}

fn parse_jobs(table: Option<&toml::Table>, path: &Path) -> Result<JobSettings, String> {
    let Some(table) = table else {
        return Ok(JobSettings::default());
    };
    let raw = RawJobSettings::deserialize(toml::Value::Table(table.clone()))
        .map_err(|error| format!("invalid [jobs] in {}: {error}", path.display()))?;
    let mut settings = JobSettings::default();
    if let Some(route) = raw.extraction {
        if !valid_provider_name(&route) {
            return Err(format!(
                "invalid [jobs] extraction in {}: {route:?} is not a provider name",
                path.display()
            ));
        }
        settings.routes.insert("extraction".to_string(), route);
    }
    if let Some(route) = raw.correction {
        if !valid_provider_name(&route) {
            return Err(format!(
                "invalid [jobs] correction in {}: {route:?} is not a provider name",
                path.display()
            ));
        }
        settings.routes.insert("correction".to_string(), route);
    }
    // A route for the judge step of extraction jobs; `routes` holds it under
    // `judge`, which is not a job type.
    for (job_type, route) in [
        (JUDGE_ROUTE, raw.judge),
        ("consolidation", raw.consolidation),
        ("repo_check", raw.repo_check),
    ] {
        let Some(route) = route else {
            continue;
        };
        if !valid_provider_name(&route) {
            return Err(format!(
                "invalid [jobs] {job_type} in {}: {route:?} is not a provider name",
                path.display()
            ));
        }
        settings.routes.insert(job_type.to_string(), route);
    }
    if let Some(settle) = raw.settle_minutes {
        if !(0..=10_080).contains(&settle) {
            return Err(format!(
                "invalid [jobs] settle_minutes in {}: must be 0 to 10080",
                path.display()
            ));
        }
        settings.settle_minutes = settle;
    }
    if let Some(poll) = raw.poll_secs {
        if !(1..=3_600).contains(&poll) {
            return Err(format!(
                "invalid [jobs] poll_secs in {}: must be 1 to 3600",
                path.display()
            ));
        }
        settings.poll_secs = poll;
    }
    if let Some(timeout) = raw.step_timeout_secs {
        if !(1..=7_200).contains(&timeout) {
            return Err(format!(
                "invalid [jobs] step_timeout_secs in {}: must be 1 to 7200",
                path.display()
            ));
        }
        settings.step_timeout_secs = timeout;
    }
    if let Some(workers) = raw.workers {
        if !(1..=16).contains(&workers) {
            return Err(format!(
                "invalid [jobs] workers in {}: must be 1 to 16",
                path.display()
            ));
        }
        settings.workers = workers as usize;
    }
    if let Some(keep) = raw.tool_result_keep {
        settings.tool_results = match keep {
            RawToolResultKeep::Chars(0) => ToolResults::Whole,
            RawToolResultKeep::Chars(keep) if (500..=20_000).contains(&keep) => {
                ToolResults::Cut(keep as usize)
            }
            RawToolResultKeep::Word(word) if word == "none" => ToolResults::LeftOut,
            _ => {
                return Err(format!(
                    "invalid [jobs] tool_result_keep in {}: must be 0 or 500 to 20000, or \"none\"",
                    path.display()
                ));
            }
        };
    }
    if let Some(subagents) = raw.subagents {
        settings.subagents = subagents;
    }

    Ok(settings)
}

#[derive(Default, Deserialize)]
struct ClientChecksFile {
    #[serde(default)]
    checks: Option<RawChecks>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawChecks {
    #[serde(default)]
    repos: Option<Vec<String>>,
}

pub fn load_check_repos(path: &Path) -> Result<Vec<PathBuf>, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));

    load_check_repos_with_home(path, &home)
}

pub fn load_check_repos_with_home(path: &Path, home: &Path) -> Result<Vec<PathBuf>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(error) => {
            return Err(format!(
                "cannot read client config {}: {error}",
                path.display()
            ));
        }
    };
    let file: ClientChecksFile = toml::from_str(&text).map_err(|error| {
        format!(
            "invalid client config {}: {}",
            path.display(),
            toml_error(&text, &error)
        )
    })?;
    let Some(checks) = file.checks else {
        return Ok(Vec::new());
    };
    let Some(entries) = checks.repos else {
        return Ok(Vec::new());
    };
    let mut repos = Vec::new();
    for entry in entries {
        let repo_path = expand_entry(&entry, home, path)?;
        repos.push(repo_path);
    }

    Ok(repos)
}

#[derive(Default, Deserialize)]
struct ClientProvidersFile {
    #[serde(default)]
    providers: Option<toml::Table>,
}

pub fn load_client_providers(path: &Path) -> Result<Vec<ProviderConfig>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(error) => {
            return Err(format!(
                "cannot read client config {}: {error}",
                path.display()
            ));
        }
    };
    let file: ClientProvidersFile = toml::from_str(&text).map_err(|error| {
        format!(
            "invalid client config {}: {}",
            path.display(),
            toml_error(&text, &error)
        )
    })?;

    parse_providers(file.providers.as_ref(), true, path)
}

#[cfg(test)]
mod provider_tests {
    use std::path::PathBuf;

    use super::*;

    fn write(dir: &std::path::Path, text: &str) -> PathBuf {
        let path = dir.join("server.toml");
        std::fs::write(&path, text).unwrap();

        path
    }

    fn load(
        dir: &std::path::Path,
        listen: Vec<String>,
        config: Option<PathBuf>,
        db: Option<PathBuf>,
    ) -> Result<ServerConfig, String> {
        let xdg_config = dir.join("config");
        let home = dir.join("home");
        let xdg_data = dir.join("data");

        load_server_config(ServerConfigInput {
            config_path: config.as_deref(),
            listen,
            db: db.as_deref(),
            xdg_config_home: Some(xdg_config.to_str().unwrap()),
            home: Some(home.to_str().unwrap()),
            xdg_data_home: Some(xdg_data.to_str().unwrap()),
        })
    }

    fn server(dir: &std::path::Path, text: &str) -> Result<ServerConfig, String> {
        let path = write(dir, text);
        load(dir, vec!["127.0.0.1:7878".to_string()], Some(path), None)
    }

    #[test]
    fn server_providers_and_jobs_parse_with_defaults() {
        let temp = tempfile::tempdir().unwrap();
        let config = server(
            temp.path(),
            "listen = [\"127.0.0.1:7878\"]\n\
             [providers.deepseek]\nkind = \"deepseek\"\napi_key = \"sk-test\"\n\
             [providers.go]\nkind = \"opencode-go\"\napi_key = \"sk-other\"\n",
        )
        .unwrap();

        assert_eq!(config.providers.len(), 2);
        let deepseek = &config.providers[0];
        assert_eq!(deepseek.name, "deepseek");
        assert_eq!(
            deepseek.base_url.as_deref(),
            Some("https://api.deepseek.com")
        );
        assert_eq!(deepseek.model, "deepseek-flash");
        assert!(deepseek.json_mode);
        assert_eq!(deepseek.max_input_chars, 150_000);
        let go = &config.providers[1];
        assert_eq!(
            go.base_url.as_deref(),
            Some("https://opencode.ai/inference/go/openai/v1")
        );
        assert_eq!(go.model, "deepseek-v4.1-flash");
        assert!(!go.json_mode);
        assert_eq!(config.jobs, JobSettings::default());
        assert_eq!(config.jobs.settle_minutes, 30);
        assert_eq!(config.jobs.poll_secs, 10);
        assert_eq!(config.jobs.step_timeout_secs, 900);
    }

    #[test]
    fn anthropic_kind_uses_its_endpoint_without_json_mode() {
        let temp = tempfile::tempdir().unwrap();
        let config = server(
            temp.path(),
            "listen = [\"127.0.0.1:7878\"]\n\
             [providers.claude-api]\nkind = \"anthropic\"\napi_key = \"sk-ant-test\"\n",
        )
        .unwrap();

        let claude = &config.providers[0];
        assert_eq!(
            claude.base_url.as_deref(),
            Some("https://api.anthropic.com/v1")
        );
        assert_eq!(claude.model, "claude-sonnet-5-5");
        assert!(!claude.json_mode);

        // The endpoint refuses `response_format: json_object`, so asking for
        // it fails at load instead of failing every step.
        let error = server(
            temp.path(),
            "listen = [\"127.0.0.1:7878\"]\n\
             [providers.claude-api]\nkind = \"anthropic\"\napi_key = \"sk-ant-test\"\njson_mode = true\n",
        )
        .unwrap_err();
        assert!(error.contains("json_mode is not supported"), "{error}");
    }

    #[test]
    fn cli_kinds_are_refused_in_server_config() {
        let temp = tempfile::tempdir().unwrap();
        let error = server(temp.path(), "[providers.claude]\nkind = \"claude\"\n").unwrap_err();

        assert!(error.contains("ck worker"), "{error}");
    }

    fn client(dir: &std::path::Path, text: &str) -> Result<Vec<ProviderConfig>, String> {
        let path = dir.join("config.toml");
        std::fs::write(&path, text).unwrap();

        load_client_providers(&path)
    }

    #[test]
    fn client_config_accepts_cli_kinds_with_defaults() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("codex-home");
        let providers = client(
            temp.path(),
            &format!(
                "server = \"http://127.0.0.1:7878\"\n\
                 [providers.claude]\nkind = \"claude\"\n\
                 [providers.codex]\nkind = \"codex\"\nhome = \"{}\"\n",
                home.display()
            ),
        )
        .unwrap();

        assert_eq!(providers.len(), 2);
        assert_eq!(providers[0].name, "claude");
        assert_eq!(providers[0].model, "sonnet");
        assert_eq!(providers[1].model, "gpt-6-luna");
        assert_eq!(providers[1].home, Some(home));

        let relative = client(
            temp.path(),
            "[providers.codex]\nkind = \"codex\"\nhome = \"codex-home\"\n",
        )
        .unwrap_err();
        assert!(relative.contains("absolute"), "{relative}");
    }

    #[test]
    fn agy_kind_takes_command_and_effort_but_no_home() {
        let temp = tempfile::tempdir().unwrap();
        let providers = client(
            temp.path(),
            "[providers.agy]\nkind = \"agy\"\ncommand = \"/opt/agy\"\neffort = \"high\"\n",
        )
        .unwrap();

        assert_eq!(providers[0].kind, ProviderKind::Agy);
        assert_eq!(providers[0].model, "gemini-4-neon-medium");
        assert_eq!(providers[0].command.as_deref(), Some("/opt/agy"));
        assert_eq!(providers[0].effort.as_deref(), Some("high"));

        let error = client(
            temp.path(),
            "[providers.agy]\nkind = \"agy\"\nhome = \"/home/me/agy\"\n",
        )
        .unwrap_err();
        assert!(error.contains("home is only allowed for codex"), "{error}");

        let error = server(temp.path(), "[providers.agy]\nkind = \"agy\"\n").unwrap_err();
        assert!(error.contains("ck worker"), "{error}");
    }

    #[test]
    fn http_kind_needs_an_api_key() {
        let temp = tempfile::tempdir().unwrap();
        let error = server(temp.path(), "[providers.fake]\nkind = \"deepseek\"\n").unwrap_err();

        assert!(error.contains("api_key is required"), "{error}");
        assert!(error.contains("server.toml"), "{error}");
    }

    #[test]
    fn malformed_config_errors_do_not_show_the_key_line() {
        let temp = tempfile::tempdir().unwrap();
        let text = "[providers.fake]\nkind = \"deepseek\"\napi_key = \"sk-secret-4321\n";
        let error = server(temp.path(), text).unwrap_err();
        assert!(error.contains("invalid server config"), "{error}");
        assert!(error.contains("line 3"), "{error}");
        assert!(!error.contains("sk-secret-4321"), "{error}");

        let client = temp.path().join("config.toml");
        std::fs::write(&client, text).unwrap();
        let error = load_client_providers(&client).unwrap_err();
        assert!(error.contains("invalid client config"), "{error}");
        assert!(!error.contains("sk-secret-4321"), "{error}");
    }

    #[test]
    fn plain_http_only_on_loopback() {
        let temp = tempfile::tempdir().unwrap();
        let error = server(
            temp.path(),
            "[providers.fake]\nkind = \"deepseek\"\napi_key = \"k\"\n\
             base_url = \"http://10.0.0.5\"\n",
        )
        .unwrap_err();
        assert!(error.contains("non-loopback"), "{error}");

        for url in [
            "http://127.0.0.1:80@remote.example/v1",
            "http://localhost@remote.example",
            "http://[::1]@remote.example",
        ] {
            let error = server(
                temp.path(),
                &format!(
                    "[providers.fake]\nkind = \"deepseek\"\napi_key = \"k\"\nbase_url = \"{url}\"\n"
                ),
            )
            .unwrap_err();
            assert!(error.contains("user info"), "{url}: {error}");
        }

        let config = server(
            temp.path(),
            "[providers.fake]\nkind = \"deepseek\"\napi_key = \"k\"\n\
             base_url = \"http://127.0.0.1:9/\"\n",
        )
        .unwrap();
        assert_eq!(
            config.providers[0].base_url.as_deref(),
            Some("http://127.0.0.1:9")
        );
    }

    #[test]
    fn unknown_keys_and_kind_specific_keys_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let cases = [
            (
                "[providers.fake]\nkind = \"deepseek\"\napi_key = \"k\"\ncommand = \"x\"\n",
                "command",
            ),
            (
                "[providers.fake]\nkind = \"claude\"\napi_key = \"k\"\n",
                "ck worker",
            ),
            (
                "[providers.fake]\nkind = \"deepseek\"\napi_key = \"k\"\ntypo = 1\n",
                "unknown field",
            ),
        ];
        for (index, (text, expected)) in cases.iter().enumerate() {
            let path = temp.path().join(format!("server-{index}.toml"));
            std::fs::write(&path, text).unwrap();
            let error = load(
                temp.path(),
                vec!["127.0.0.1:7878".to_string()],
                Some(path),
                None,
            )
            .unwrap_err();

            assert!(error.contains(expected), "{text}: {error}");
            assert!(error.contains("provider fake"), "{text}: {error}");
        }
    }

    #[test]
    fn bad_names_and_ranges_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let cases = [
            (
                "[providers.\"Deep Seek\"]\nkind = \"deepseek\"\napi_key = \"k\"\n",
                "name",
            ),
            (
                "[providers.fake]\nkind = \"deepseek\"\napi_key = \"k\"\nmax_input_chars = 10\n",
                "max_input_chars",
            ),
        ];
        for (index, (text, expected)) in cases.iter().enumerate() {
            let path = temp.path().join(format!("bad-{index}.toml"));
            std::fs::write(&path, text).unwrap();
            let error = load(
                temp.path(),
                vec!["127.0.0.1:7878".to_string()],
                Some(path),
                None,
            )
            .unwrap_err();

            assert!(error.contains(expected), "{text}: {error}");
        }

        for (text, expected) in [
            ("[jobs]\npoll_secs = 0\n", "poll_secs"),
            ("[jobs]\nstep_timeout_secs = 9000\n", "step_timeout_secs"),
            ("[jobs]\nsettle_minutes = 20000\n", "settle_minutes"),
        ] {
            let path = temp.path().join("jobs.toml");
            std::fs::write(&path, text).unwrap();
            let error = load(
                temp.path(),
                vec!["127.0.0.1:7878".to_string()],
                Some(path),
                None,
            )
            .unwrap_err();

            assert!(error.contains(expected), "{text}: {error}");
        }
    }

    #[test]
    fn jobs_workers_and_tool_result_keep_default() {
        let temp = tempfile::tempdir().unwrap();
        let config = server(temp.path(), "[jobs]\nsettle_minutes = 5\n").unwrap();

        assert_eq!(config.jobs.workers, 4);
        assert_eq!(config.jobs.tool_results, ToolResults::Cut(2_000));
        assert_eq!(JobSettings::default().workers, 4);
        assert_eq!(JobSettings::default().tool_results, ToolResults::Cut(2_000));
    }

    #[test]
    fn jobs_subagents_are_off_by_default() {
        let temp = tempfile::tempdir().unwrap();
        let config = server(temp.path(), "[jobs]\nsettle_minutes = 5\n").unwrap();

        assert!(!config.jobs.subagents);
        assert!(!JobSettings::default().subagents);

        let config = server(temp.path(), "[jobs]\nsubagents = true\n").unwrap();
        assert!(config.jobs.subagents);

        for value in ["\"yes\"", "1"] {
            let error = server(temp.path(), &format!("[jobs]\nsubagents = {value}\n")).unwrap_err();

            assert!(error.starts_with("invalid [jobs] in "), "{error}");
        }
    }

    #[test]
    fn jobs_workers_range_is_checked() {
        let temp = tempfile::tempdir().unwrap();
        for workers in [1, 16] {
            let config = server(temp.path(), &format!("[jobs]\nworkers = {workers}\n")).unwrap();

            assert_eq!(config.jobs.workers, workers);
        }
        for workers in [0, 17] {
            let error = server(temp.path(), &format!("[jobs]\nworkers = {workers}\n")).unwrap_err();

            assert!(error.contains("invalid [jobs] workers"), "{error}");
            assert!(error.contains("must be 1 to 16"), "{error}");
        }
    }

    #[test]
    fn jobs_tool_result_keep_range_is_checked() {
        let temp = tempfile::tempdir().unwrap();
        for (keep, expected) in [
            ("0", ToolResults::Whole),
            ("500", ToolResults::Cut(500)),
            ("20000", ToolResults::Cut(20_000)),
            ("\"none\"", ToolResults::LeftOut),
        ] {
            let config =
                server(temp.path(), &format!("[jobs]\ntool_result_keep = {keep}\n")).unwrap();

            assert_eq!(config.jobs.tool_results, expected, "{keep}");
        }
        for keep in ["499", "20001", "-1", "\"all\""] {
            let error =
                server(temp.path(), &format!("[jobs]\ntool_result_keep = {keep}\n")).unwrap_err();

            assert!(error.contains("invalid [jobs] tool_result_keep"), "{error}");
            assert!(
                error.contains("must be 0 or 500 to 20000, or \"none\""),
                "{error}"
            );
        }
        for keep in ["true", "2000.5", "[1]"] {
            let error =
                server(temp.path(), &format!("[jobs]\ntool_result_keep = {keep}\n")).unwrap_err();

            assert!(error.starts_with("invalid [jobs] in "), "{error}");
            assert!(
                error.contains("tool_result_keep must be 0 or 500 to 20000, or \"none\""),
                "{error}"
            );
        }
    }

    #[test]
    fn route_may_name_a_client_provider() {
        let temp = tempfile::tempdir().unwrap();
        let config = server(temp.path(), "[jobs]\nextraction = \"claude\"\n").unwrap();

        assert_eq!(
            config.jobs.routes.get("extraction").map(String::as_str),
            Some("claude")
        );
    }

    #[test]
    fn judge_route_is_optional_and_validated() {
        let temp = tempfile::tempdir().unwrap();
        let config = server(temp.path(), "[jobs]\nextraction = \"fake\"\n").unwrap();
        assert!(!config.jobs.routes.contains_key(JUDGE_ROUTE));

        let config = server(
            temp.path(),
            "[jobs]\nextraction = \"fake\"\njudge = \"cheap-judge\"\n",
        )
        .unwrap();
        assert_eq!(
            config.jobs.routes.get(JUDGE_ROUTE).map(String::as_str),
            Some("cheap-judge")
        );
        assert_eq!(
            config.jobs.routes.get("extraction").map(String::as_str),
            Some("fake")
        );

        let error = server(temp.path(), "[jobs]\njudge = \"Not A Name\"\n").unwrap_err();
        assert!(error.contains("invalid [jobs] judge in "), "{error}");
        assert!(error.contains("is not a provider name"), "{error}");
    }

    fn provider_body(extra: &str) -> Result<ServerConfig, String> {
        let temp = tempfile::tempdir().unwrap();
        server(
            temp.path(),
            &format!(
                "[providers.fake]\nkind = \"deepseek\"\napi_key = \"sk-test\"\nextra_body = {extra}\n"
            ),
        )
    }

    #[test]
    fn extra_body_becomes_json_fields() {
        let config = provider_body(
            "{ thinking = { type = \"disabled\" }, top_k = 3, temperature = 0.5, stop = [\"a\"] }",
        )
        .unwrap();
        let body = config.providers[0].extra_body.as_ref().unwrap();
        assert_eq!(
            serde_json::Value::Object(body.clone()),
            serde_json::json!({
                "thinking": {"type": "disabled"},
                "top_k": 3,
                "temperature": 0.5,
                "stop": ["a"],
            })
        );

        let temp = tempfile::tempdir().unwrap();
        let config = server(
            temp.path(),
            "[providers.fake]\nkind = \"deepseek\"\napi_key = \"sk-test\"\n",
        )
        .unwrap();
        assert!(config.providers[0].extra_body.is_none());
    }

    #[test]
    fn extra_body_rejects_reserved_keys_and_bad_values() {
        for key in ["model", "messages", "stream"] {
            let error = provider_body(&format!("{{ {key} = \"x\" }}")).unwrap_err();
            assert!(
                error.contains("invalid provider fake in") && error.contains(key),
                "{error}"
            );
            assert!(error.contains("extra_body must not set"), "{error}");
        }
        let error = provider_body("{ x = nan }").unwrap_err();
        assert!(error.contains("not finite"), "{error}");
        let error = provider_body(&format!("{{ big = \"{}\" }}", "a".repeat(9_000))).unwrap_err();
        assert!(error.contains("extra_body must be at most"), "{error}");
        let error = provider_body(
            "{ a = { b = { c = { d = { e = { f = { g = { h = { i = 1 } } } } } } } } }",
        )
        .unwrap_err();
        assert!(error.contains("nested deeper"), "{error}");
        let error = provider_body("\"text\"").unwrap_err();
        assert!(error.contains("invalid provider fake"), "{error}");

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        std::fs::write(
            &path,
            "[providers.claude]\nkind = \"claude\"\nextra_body = { a = 1 }\n",
        )
        .unwrap();
        let error = load_client_providers(&path).unwrap_err();
        assert!(
            error.contains("extra_body is not allowed for a cli provider"),
            "{error}"
        );
    }

    #[test]
    fn export_dir_must_be_absolute_or_under_home() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let config = server(temp.path(), "[export]\ndir = \"~/ck-export\"\n").unwrap();
        assert_eq!(
            config.schedules.export_dir.as_deref(),
            Some(home.join("ck-export").as_path())
        );
        let config = server(temp.path(), "[export]\ndir = \"~\"\n").unwrap();
        assert_eq!(config.schedules.export_dir.as_deref(), Some(home.as_path()));

        for dir in ["", "export", "./export", "~other/export"] {
            let error = server(temp.path(), &format!("[export]\ndir = {dir:?}\n")).unwrap_err();
            assert!(
                error.contains("invalid [export] in ")
                    && error.contains("dir must be an absolute path"),
                "{dir:?}: {error}"
            );
        }
    }

    #[test]
    fn jobs_routes_accept_consolidation_and_repo_check() {
        let temp = tempfile::tempdir().unwrap();
        let config = server(
            temp.path(),
            "[jobs]\nconsolidation = \"fake\"\nrepo_check = \"other\"\n",
        )
        .unwrap();

        assert_eq!(
            config.jobs.routes.get("consolidation").map(String::as_str),
            Some("fake")
        );
        assert_eq!(
            config.jobs.routes.get("repo_check").map(String::as_str),
            Some("other")
        );
    }

    #[test]
    fn every_parses_units_and_off() {
        assert_eq!(parse_every("2s").unwrap().unwrap().secs, 2);
        assert_eq!(parse_every("15m").unwrap().unwrap().secs, 900);
        assert_eq!(parse_every("24h").unwrap().unwrap().secs, 86_400);
        assert_eq!(parse_every("7d").unwrap().unwrap().secs, 7 * 86_400);
        assert!(parse_every("off").unwrap().is_none());
        for bad in ["0h", "1y", "366d", "", "h", "1.5h"] {
            assert!(parse_every(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn consolidation_and_export_tables_parse_with_defaults() {
        let temp = tempfile::tempdir().unwrap();
        let config = server(temp.path(), "").unwrap();
        assert_eq!(
            config
                .schedules
                .consolidation
                .as_ref()
                .map(|every| every.text.as_str()),
            Some("24h")
        );
        assert_eq!(config.schedules.unused_days, 90);
        assert_eq!(
            config
                .schedules
                .export
                .as_ref()
                .map(|every| every.text.as_str()),
            Some("24h")
        );
        assert!(config.schedules.export_dir.is_none());
        assert!(config.schedules.export_push);

        let config = server(
            temp.path(),
            "[consolidation]\nevery = \"2h\"\nunused_days = 30\n\
             [export]\nevery = \"off\"\ndir = \"/srv/export\"\npush = false\n",
        )
        .unwrap();
        assert_eq!(config.schedules.consolidation.unwrap().secs, 7_200);
        assert_eq!(config.schedules.unused_days, 30);
        assert!(config.schedules.export.is_none());
        assert_eq!(
            config.schedules.export_dir.as_deref(),
            Some(std::path::Path::new("/srv/export"))
        );
        assert!(!config.schedules.export_push);

        let error = server(temp.path(), "[consolidation]\ntypo = 1\n").unwrap_err();
        assert!(error.contains("consolidation"), "{error}");
        let error = server(temp.path(), "[export]\ntypo = 1\n").unwrap_err();
        assert!(error.contains("export"), "{error}");
    }

    #[test]
    fn check_repos_are_read_from_the_client_config() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let config = temp.path().join("config.toml");
        std::fs::write(&config, "[checks]\nrepos = [\"~/repo\", \"/srv/other\"]\n").unwrap();

        let repos = load_check_repos_with_home(&config, &home).unwrap();
        assert_eq!(repos, vec![home.join("repo"), PathBuf::from("/srv/other")]);

        std::fs::write(&config, "[checks]\nrepos = [\"relative\"]\n").unwrap();
        assert!(load_check_repos_with_home(&config, &home).is_err());
        std::fs::write(&config, "[checks]\nrepos = [1]\n").unwrap();
        assert!(load_check_repos_with_home(&config, &home).is_err());
        std::fs::write(&config, "[checks]\npath = \"/x\"\n").unwrap();
        assert!(load_check_repos_with_home(&config, &home).is_err());
    }

    #[test]
    fn jobs_correction_route_is_parsed() {
        let temp = tempfile::tempdir().unwrap();
        let config = server(temp.path(), "[jobs]\ncorrection = \"fake\"\n").unwrap();

        assert_eq!(
            config.jobs.routes.get("correction").map(String::as_str),
            Some("fake")
        );

        let error = server(temp.path(), "[jobs]\ncorrections = \"fake\"\n").unwrap_err();
        assert!(error.contains("unknown field"), "{error}");
    }

    #[test]
    fn debug_never_prints_the_api_key() {
        let temp = tempfile::tempdir().unwrap();
        let config = server(
            temp.path(),
            "[providers.fake]\nkind = \"deepseek\"\napi_key = \"sk-secret-1234\"\n",
        )
        .unwrap();

        let debug = format!("{:?}", config.providers[0]);

        assert!(!debug.contains("sk-secret-1234"), "{debug}");
        assert!(debug.contains("[redacted]"), "{debug}");
    }

    #[test]
    fn device_commands_ignore_an_invalid_jobs_table() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("server.toml");
        std::fs::write(&path, "[jobs]\ntypo = 1\n").unwrap();

        let db = resolve_db_path(
            None,
            Some(&path),
            Some(temp.path().join("config").to_str().unwrap()),
            Some(temp.path().join("home").to_str().unwrap()),
            Some(temp.path().join("data").to_str().unwrap()),
        )
        .unwrap_or_else(|error| panic!("{error}"));

        assert!(db.ends_with("ck.db"));
    }
}

#[cfg(test)]
mod embedding_tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn table(text: &str) -> toml::Table {
        let root = toml::from_str::<toml::Table>(text).unwrap();
        root.get("embedding")
            .and_then(|value| value.as_table())
            .cloned()
            .unwrap_or_default()
    }

    fn parse(text: Option<&str>) -> Result<EmbeddingConfig, String> {
        let table = text.map(table);
        parse_embedding(
            table.as_ref(),
            Path::new("/etc/ck/server.toml"),
            Some("/data"),
            Some("/home/u"),
        )
    }

    #[test]
    fn embedding_defaults_to_e5_in_the_data_dir() {
        let config = parse(None).unwrap();

        assert_eq!(config.model, EmbeddingModel::E5Small);
        assert_eq!(
            config.dir,
            PathBuf::from("/data/ck/models/multilingual-e5-small")
        );

        let config = parse(Some("[embedding]\nmodel = \"multilingual-e5-small\"\n")).unwrap();
        assert_eq!(config.model, EmbeddingModel::E5Small);
    }

    #[test]
    fn embedding_none_and_test_hash_parse() {
        assert_eq!(
            parse(Some("[embedding]\nmodel = \"none\"\n"))
                .unwrap()
                .model,
            EmbeddingModel::None
        );

        let config = parse(Some(
            "[embedding]\nmodel = \"test-hash\"\nconcepts = [[\"ship\", \"deploy\"]]\n",
        ))
        .unwrap();
        assert_eq!(
            config.model,
            EmbeddingModel::TestHash {
                concepts: vec![vec!["ship".to_string(), "deploy".to_string()]]
            }
        );
    }

    #[test]
    fn embedding_rejects_unknown_model_key_and_relative_dir() {
        let error = parse(Some("[embedding]\nmodel = \"mini\"\n")).unwrap_err();
        assert!(error.contains("unknown model \"mini\""), "{error}");

        let error = parse(Some(
            "[embedding]\nmodel = \"static-similarity-mrl-multilingual-v1\"\n",
        ))
        .unwrap_err();
        assert!(
            error.contains(
                "unknown model \"static-similarity-mrl-multilingual-v1\"; use multilingual-e5-small, none or test-hash"
            ),
            "{error}"
        );
        assert!(error.contains("server.toml"), "{error}");

        let error = parse(Some("[embedding]\nmodel = \"none\"\ndir = \"relative\"\n")).unwrap_err();
        assert!(error.contains("absolute"), "{error}");

        let error = parse(Some("[embedding]\nmodle = \"none\"\n")).unwrap_err();
        assert!(error.contains("invalid [embedding]"), "{error}");
    }

    #[test]
    fn concepts_only_for_test_hash() {
        for text in [
            "[embedding]\nconcepts = [[\"a\", \"b\"]]\n",
            "[embedding]\nmodel = \"none\"\nconcepts = [[\"a\", \"b\"]]\n",
        ] {
            let error = parse(Some(text)).unwrap_err();

            assert!(error.contains("concepts are only for test-hash"), "{error}");
        }
    }

    fn write_config(dir: &Path, text: &str) -> PathBuf {
        let path = dir.join("server.toml");
        std::fs::write(&path, text).unwrap();

        path
    }

    #[test]
    fn device_add_ignores_an_invalid_embedding_table() {
        let temp = tempfile::tempdir().unwrap();
        let path = write_config(
            temp.path(),
            "listen = [\"127.0.0.1:7878\"]\n[embedding]\nmodel = \"mini\"\n",
        );

        let config = load_server_config(ServerConfigInput {
            config_path: Some(&path),
            listen: Vec::new(),
            db: None,
            xdg_config_home: None,
            home: Some("/home/u"),
            xdg_data_home: Some("/data"),
        });
        assert!(config.unwrap_err().contains("unknown model"));

        let db = resolve_db_path(Some(Path::new("/flag.db")), Some(&path), None, None, None);
        assert_eq!(db.unwrap(), PathBuf::from("/flag.db"));
    }

    #[test]
    fn load_embedding_config_reads_only_embedding() {
        let temp = tempfile::tempdir().unwrap();
        let default = load_embedding_config(
            None,
            Some(temp.path().join("config").to_str().unwrap()),
            Some(temp.path().join("home").to_str().unwrap()),
            Some(temp.path().join("data").to_str().unwrap()),
        )
        .unwrap();
        assert_eq!(default.model, EmbeddingModel::E5Small);

        let path = write_config(
            temp.path(),
            "listen = [\"127.0.0.1:1\"]\n[embedding]\nmodel = \"test-hash\"\n",
        );
        let config = load_embedding_config(
            Some(&path),
            None,
            Some(temp.path().join("home").to_str().unwrap()),
            Some(temp.path().join("data").to_str().unwrap()),
        )
        .unwrap();
        assert!(matches!(config.model, EmbeddingModel::TestHash { .. }));

        let missing = temp.path().join("missing.toml");
        assert!(
            load_embedding_config(Some(&missing), None, Some("/home/u"), None)
                .unwrap_err()
                .contains("cannot read server config")
        );
    }
}
