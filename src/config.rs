use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub listen: Vec<SocketAddr>,
    pub db: PathBuf,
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

pub fn load_client_config(input: ClientConfigInput<'_>) -> Result<ClientConfig, String> {
    let path = client_config_path(input.config_path, input.xdg_config_home, input.home)?;
    let file = match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str::<ClientFileConfig>(&text)
            .map_err(|error| format!("invalid client config {}: {error}", path.display()))?,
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
            unit_dir: config_home.join("systemd").join("user"),
            home,
            config_home,
            data_home,
            state_home,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CollectConfig {
    pub include: Vec<PathBuf>,
    pub exclude_paths: Vec<PathBuf>,
    pub exclude_repos: Vec<String>,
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
    let file = toml::from_str::<CollectFileConfig>(&text)
        .map_err(|error| format!("invalid collect config {}: {error}", path.display()))?;
    let section = file.collect.unwrap_or_default();

    let mut config = CollectConfig::default();
    for entry in section.include {
        config.include.push(expand_entry(&entry, home, path)?);
    }
    for entry in section.exclude {
        if entry == "~" || entry.starts_with("~/") || entry.starts_with('/') {
            config.exclude_paths.push(expand_entry(&entry, home, path)?);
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

    Ok(config)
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

    Ok(ServerConfig { listen, db })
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
        Ok(text) => toml::from_str(&text)
            .map_err(|error| format!("invalid server config {}: {error}", path.display())),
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

        let path = temp.path().join("config.toml");
        write(&path, "server = \"http://x\"\n");
        let config = load_collect_config(&path, &home).unwrap();
        assert!(config.include.is_empty());
    }

    #[test]
    fn collect_config_rejects_bad_entries() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");

        let cases = [
            ("include = [\"relative/path\"]\n", "relative/path"),
            ("include = [\"~/code/../secret\"]\n", "~/code/../secret"),
            ("include = [\"/srv/./x\"]\n", "/srv/./x"),
            (
                "include = [\"github.com/acme/widgets\"]\n",
                "github.com/acme/widgets",
            ),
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
pub struct JobSettings {
    pub routes: std::collections::BTreeMap<String, String>,
    pub settle_minutes: i64,
    pub poll_secs: u64,
    pub step_timeout_secs: u64,
}

impl Default for JobSettings {
    fn default() -> JobSettings {
        JobSettings {
            routes: std::collections::BTreeMap::new(),
            settle_minutes: 30,
            poll_secs: 10,
            step_timeout_secs: 900,
        }
    }
}
