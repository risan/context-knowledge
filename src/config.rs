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
