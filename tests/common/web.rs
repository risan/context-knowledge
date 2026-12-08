use std::path::Path;
use std::time::Duration;

use regex::Regex;

use super::{OWNER_PASSWORD, TestServer};

pub struct WebResponse {
    pub status: u16,
    pub location: Option<String>,
    pub set_cookies: Vec<String>,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl WebResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Clone)]
pub struct Web {
    url: String,
    cookie: Option<String>,
    origin: Option<String>,
    extra_headers: Vec<(String, String)>,
    agent: ureq::Agent,
}

impl Web {
    pub fn new(url: &str) -> Web {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(3)))
            .timeout_global(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .build()
            .into();

        Web {
            url: url.to_string(),
            cookie: None,
            origin: None,
            extra_headers: Vec::new(),
            agent,
        }
    }

    pub fn with_cookie(&self, value: &str) -> Web {
        let mut web = self.clone();
        web.cookie = Some(value.to_string());

        web
    }

    pub fn with_origin(&self, origin: &str) -> Web {
        let mut web = self.clone();
        web.origin = Some(origin.to_string());

        web
    }

    pub fn with_header(&self, name: &str, value: &str) -> Web {
        let mut web = self.clone();
        web.extra_headers
            .push((name.to_string(), value.to_string()));

        web
    }

    fn headers(
        &self,
        mut request: ureq::RequestBuilder<ureq::typestate::WithoutBody>,
    ) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
        if let Some(cookie) = &self.cookie {
            request = request.header("Cookie", format!("ck_session={cookie}"));
        }
        if let Some(origin) = &self.origin {
            request = request.header("Origin", origin.clone());
        }
        for (name, value) in &self.extra_headers {
            request = request.header(name.clone(), value.clone());
        }

        request
    }

    fn headers_with_body(
        &self,
        mut request: ureq::RequestBuilder<ureq::typestate::WithBody>,
    ) -> ureq::RequestBuilder<ureq::typestate::WithBody> {
        if let Some(cookie) = &self.cookie {
            request = request.header("Cookie", format!("ck_session={cookie}"));
        }
        if let Some(origin) = &self.origin {
            request = request.header("Origin", origin.clone());
        }
        for (name, value) in &self.extra_headers {
            request = request.header(name.clone(), value.clone());
        }

        request
    }

    fn finish(&self, result: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> WebResponse {
        let mut response =
            result.unwrap_or_else(|error| panic!("request to {} failed: {error}", self.url));
        let status = response.status().as_u16();
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_string(),
                    value.to_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let set_cookies: Vec<String> = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .map(str::to_string)
            .collect();
        let body = response
            .body_mut()
            .read_to_string()
            .expect("cannot read the response body");

        WebResponse {
            status,
            location,
            set_cookies,
            headers,
            body,
        }
    }

    pub fn get(&self, path: &str) -> WebResponse {
        let target = format!("{}{}", self.url, path);
        let request = self.headers(self.agent.get(&target));

        self.finish(request.call())
    }

    pub fn post(&self, path: &str, pairs: &[(&str, &str)]) -> WebResponse {
        let target = format!("{}{}", self.url, path);
        let request = self.headers_with_body(self.agent.post(&target));

        self.finish(request.send_form(pairs.iter().copied()))
    }

    pub fn login(&mut self, password: &str) -> WebResponse {
        let response = self.post("/login", &[("password", password)]);
        if let Some(cookie) = response.set_cookies.iter().find_map(|header| {
            header
                .strip_prefix("ck_session=")
                .and_then(|rest| rest.split(';').next())
                .map(str::to_string)
        }) {
            self.cookie = Some(cookie);
        }

        response
    }

    pub fn cookie(&self) -> Option<&str> {
        self.cookie.as_deref()
    }

    pub fn csrf(&self, path: &str) -> String {
        let response = self.get(path);
        let pattern = Regex::new(r#"name="csrf" value="([0-9a-f]{64})""#).unwrap();

        pattern
            .captures(&response.body)
            .and_then(|captures| captures.get(1))
            .map(|matched| matched.as_str().to_string())
            .unwrap_or_else(|| panic!("no csrf token on {path}: {}", response.body))
    }
}

pub fn db_snapshot(db: &Path) -> String {
    let conn = rusqlite::Connection::open(db).expect("cannot open the snapshot database");
    let mut snapshot = String::new();
    for (label, sql) in [
        (
            "records",
            "SELECT id || '|' || version || '|' || status || '|' || updated_at
             FROM records ORDER BY id",
        ),
        (
            "record_versions",
            "SELECT record_id || '|' || version FROM record_versions
             ORDER BY record_id, version",
        ),
        (
            "jobs",
            "SELECT id || '|' || state || '|' || attempts || '|' || updated_at
             FROM jobs ORDER BY id",
        ),
        (
            "web_sessions",
            "SELECT token_hash || '|' || expires_at FROM web_sessions ORDER BY token_hash",
        ),
    ] {
        snapshot.push_str(label);
        snapshot.push('\n');
        let mut statement = conn
            .prepare(sql)
            .expect("cannot prepare the snapshot query");
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .expect("cannot read the snapshot");
        for row in rows {
            snapshot.push_str(&row.expect("cannot read a snapshot row"));
            snapshot.push('\n');
        }
    }

    snapshot
}

pub fn ensure_owner_password(server: &TestServer) {
    let mut store = server.store();
    if store.owner_password_hash().unwrap().is_none() {
        let hash = ck::owner::hash_password(OWNER_PASSWORD).expect("cannot hash the password");
        store
            .set_owner_password_hash(&hash)
            .expect("cannot set the owner password");
    }
}

fn decode(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

pub fn input_value(html: &str, name: &str) -> String {
    let pattern = Regex::new(&format!(
        r#"<input[^>]*\bname="{}"[^>]*\bvalue="([^"]*)""#,
        regex::escape(name)
    ))
    .unwrap();
    let captures = pattern
        .captures(html)
        .unwrap_or_else(|| panic!("no input named {name}"));
    decode(captures.get(1).unwrap().as_str())
}

pub fn textarea_value(html: &str, name: &str) -> String {
    let marker = format!("<textarea name=\"{name}\"");
    let start = html
        .find(&marker)
        .unwrap_or_else(|| panic!("no textarea named {name}"));
    let open_end = html[start..].find('>').unwrap() + start + 1;
    let close = html[open_end..].find("</textarea>").unwrap() + open_end;
    let raw = &html[open_end..close];
    // HTML drops the newline that directly follows the start tag.
    let value = raw.strip_prefix('\n').unwrap_or(raw);

    decode(value)
}
