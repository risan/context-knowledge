use std::time::Duration;

use crate::api::{
    ClaimRequest, ClaimResponse, CollectRunReport, CollectRunView, ConfirmRequest, EditRequest,
    ErrorBody, FlagRequest, FlagResponse, JobView, LinkRequest, RecordView, RelatedResponse,
    RestoreRequest, RevertRequest, RevertResponse, RunList, RunReportView, SearchQuery,
    SearchResponse, SessionListResponse, SessionUpload, StartRunResponse, StatusResponse,
    StepFailure, StepOutcome, StepResult, UploadResponse, WriteResponse,
};
use crate::model::RecordContent;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const GLOBAL_TIMEOUT: Duration = Duration::from_secs(30);
// A claim carries a prompt of up to 1 000 000 chars, escaped twice.
const CLAIM_BODY_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Debug)]
pub enum ClientError {
    Unreachable(String),
    NotFound(String),
    Conflict {
        message: String,
        current_version: Option<i64>,
    },
    Rejected {
        status: u16,
        message: String,
    },
    Preparing(String),
}

pub struct Client {
    agent: ureq::Agent,
    server: String,
    token: String,
}

impl Client {
    pub fn new(server: String, token: String) -> Client {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(GLOBAL_TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .build()
            .into();

        Client {
            agent,
            server,
            token,
        }
    }

    /// A second client for the same server and token, for a worker thread.
    pub fn duplicate(&self) -> Client {
        Client::new(self.server.clone(), self.token.clone())
    }

    pub fn base_url(&self) -> &str {
        &self.server
    }

    pub fn status(&self) -> Result<StatusResponse, ClientError> {
        self.read_json(self.get("/api/v1/status", &[])?)
    }

    pub fn search(&self, query: &SearchQuery) -> Result<SearchResponse, ClientError> {
        let mut params = vec![("q", query.q.clone())];
        if let Some(repo) = &query.repo {
            params.push(("repo", repo.clone()));
        }
        if query.all_repos {
            params.push(("all_repos", "true".to_string()));
        }
        if query.history {
            params.push(("history", "true".to_string()));
        }
        if query.semantic {
            params.push(("semantic", "true".to_string()));
        }
        if let Some(limit) = query.limit {
            params.push(("limit", limit.to_string()));
        }

        self.read_json(self.get("/api/v1/search", &params)?)
    }

    /// `ck get`: counts the retrieval in the usage signals.
    pub fn retrieve_record(
        &self,
        id: &str,
        version: Option<i64>,
    ) -> Result<RecordView, ClientError> {
        let mut params = vec![("usage", "true".to_string())];
        if let Some(version) = version {
            params.push(("version", version.to_string()));
        }

        self.read_json(self.get(&format!("/api/v1/records/{id}"), &params)?)
    }

    pub fn get_record(&self, id: &str, version: Option<i64>) -> Result<RecordView, ClientError> {
        let params = match version {
            Some(version) => vec![("version", version.to_string())],
            None => Vec::new(),
        };

        self.read_json(self.get(&format!("/api/v1/records/{id}"), &params)?)
    }

    pub fn related(&self, id: &str) -> Result<RelatedResponse, ClientError> {
        self.read_json(self.get(&format!("/api/v1/records/{id}/related"), &[])?)
    }

    pub fn add(&self, content: &RecordContent) -> Result<WriteResponse, ClientError> {
        self.read_json(self.post("/api/v1/records", content)?)
    }

    pub fn edit(&self, id: &str, request: &EditRequest) -> Result<WriteResponse, ClientError> {
        self.read_json(self.put(&format!("/api/v1/records/{id}"), request)?)
    }

    pub fn confirm(
        &self,
        id: &str,
        request: &ConfirmRequest,
    ) -> Result<WriteResponse, ClientError> {
        self.read_json(self.post(&format!("/api/v1/records/{id}/confirm"), request)?)
    }

    pub fn restore(
        &self,
        id: &str,
        request: &RestoreRequest,
    ) -> Result<WriteResponse, ClientError> {
        self.read_json(self.post(&format!("/api/v1/records/{id}/restore"), request)?)
    }

    pub fn link(&self, id: &str, request: &LinkRequest) -> Result<WriteResponse, ClientError> {
        self.read_json(self.post(&format!("/api/v1/records/{id}/links"), request)?)
    }

    pub fn flag(&self, id: &str, request: &FlagRequest) -> Result<FlagResponse, ClientError> {
        self.read_json(self.post(&format!("/api/v1/records/{id}/flag"), request)?)
    }

    pub fn upload_session(&self, upload: &SessionUpload) -> Result<UploadResponse, ClientError> {
        self.read_json(self.post("/api/v1/sessions", upload)?)
    }

    pub fn list_sessions(
        &self,
        pending: bool,
        limit: Option<usize>,
    ) -> Result<SessionListResponse, ClientError> {
        let mut params = vec![("pending", pending.to_string())];
        if let Some(limit) = limit {
            params.push(("limit", limit.to_string()));
        }

        self.read_json(self.get("/api/v1/sessions", &params)?)
    }

    pub fn report_collect_run(
        &self,
        report: &CollectRunReport,
    ) -> Result<CollectRunView, ClientError> {
        self.read_json(self.post("/api/v1/collect/runs", report)?)
    }

    pub fn claim_step(&self, request: &ClaimRequest) -> Result<ClaimResponse, ClientError> {
        let url = format!("{}{}", self.server, "/api/v1/jobs/claim");
        let http = self.agent.post(&url).header("Authorization", self.bearer());
        let text = self.finish_limited(http.send_json(request), CLAIM_BODY_LIMIT)?;

        self.read_json(text)
    }

    pub fn submit_step(&self, job: i64, result: &StepResult) -> Result<StepOutcome, ClientError> {
        self.read_json(self.post(&format!("/api/v1/jobs/{job}/result"), result)?)
    }

    pub fn fail_step(&self, job: i64, failure: &StepFailure) -> Result<StepOutcome, ClientError> {
        self.read_json(self.post(&format!("/api/v1/jobs/{job}/fail"), failure)?)
    }

    /// Frees steps this device left running, before a worker starts.
    pub fn release_leases(&self) -> Result<u64, ClientError> {
        #[derive(serde::Deserialize)]
        struct Released {
            released: u64,
        }

        Ok(self
            .read_json::<Released>(self.post("/api/v1/jobs/release", &serde_json::json!({}))?)?
            .released)
    }

    pub fn retry_job(&self, job: i64) -> Result<JobView, ClientError> {
        self.read_json(self.post(&format!("/api/v1/jobs/{job}/retry"), &serde_json::json!({}))?)
    }

    pub fn start_consolidation(&self) -> Result<StartRunResponse, ClientError> {
        self.read_json(self.post("/api/v1/consolidation/runs", &serde_json::json!({}))?)
    }

    pub fn consolidation_runs(&self) -> Result<RunList, ClientError> {
        self.read_json(self.get("/api/v1/consolidation/runs", &[])?)
    }

    pub fn consolidation_run(&self, id: i64) -> Result<RunReportView, ClientError> {
        self.read_json(self.get(&format!("/api/v1/consolidation/runs/{id}"), &[])?)
    }

    pub fn revert_consolidation(
        &self,
        id: i64,
        request: &RevertRequest,
    ) -> Result<RevertResponse, ClientError> {
        self.read_json(self.post(&format!("/api/v1/consolidation/runs/{id}/revert"), request)?)
    }

    fn get(&self, path: &str, query: &[(&str, String)]) -> Result<String, ClientError> {
        let url = format!("{}{}", self.server, path);
        let mut request = self.agent.get(&url).header("Authorization", self.bearer());
        for (key, value) in query {
            request = request.query(key, value.as_str());
        }

        self.finish(request.call())
    }

    fn post(&self, path: &str, body: &impl serde::Serialize) -> Result<String, ClientError> {
        let url = format!("{}{}", self.server, path);
        let request = self.agent.post(&url).header("Authorization", self.bearer());

        self.finish(request.send_json(body))
    }

    fn put(&self, path: &str, body: &impl serde::Serialize) -> Result<String, ClientError> {
        let url = format!("{}{}", self.server, path);
        let request = self.agent.put(&url).header("Authorization", self.bearer());

        self.finish(request.send_json(body))
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }

    fn finish(
        &self,
        result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<String, ClientError> {
        let mut response = result.map_err(|error| {
            ClientError::Unreachable(format!(
                "cannot reach ck server at {}: {error}",
                self.server
            ))
        })?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().map_err(|error| {
            ClientError::Unreachable(format!(
                "cannot read the response from ck server at {}: {error}",
                self.server
            ))
        })?;
        if (200..300).contains(&status) {
            return Ok(text);
        }

        Err(error_from_body(status, &text))
    }

    fn finish_limited(
        &self,
        result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
        limit: u64,
    ) -> Result<String, ClientError> {
        let mut response = result.map_err(|error| {
            ClientError::Unreachable(format!(
                "cannot reach ck server at {}: {error}",
                self.server
            ))
        })?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_string()
            .map_err(|error| {
                ClientError::Unreachable(format!(
                    "cannot read the response from ck server at {}: {error}",
                    self.server
                ))
            })?;
        if (200..300).contains(&status) {
            return Ok(text);
        }

        Err(error_from_body(status, &text))
    }

    fn read_json<T: serde::de::DeserializeOwned>(&self, text: String) -> Result<T, ClientError> {
        serde_json::from_str(&text).map_err(|error| ClientError::Rejected {
            status: 200,
            message: format!("unexpected response from the server: {error}"),
        })
    }
}

fn error_from_body(status: u16, text: &str) -> ClientError {
    let body: Option<ErrorBody> = serde_json::from_str(text).ok();
    let message = match &body {
        Some(body) => body.message.clone(),
        None => text.to_string(),
    };

    if status == 503 && body.as_ref().is_some_and(|body| body.error == "preparing") {
        return ClientError::Preparing(message);
    }

    match status {
        404 => ClientError::NotFound(message),
        409 => ClientError::Conflict {
            message,
            current_version: body.and_then(|body| body.current_version),
        },
        _ => ClientError::Rejected { status, message },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparing_answer_is_its_own_error() {
        match error_from_body(503, r#"{"error":"preparing","message":"still embedding"}"#) {
            ClientError::Preparing(message) => assert_eq!(message, "still embedding"),
            other => panic!("{other:?}"),
        }
        match error_from_body(503, r#"{"error":"store_busy","message":"busy"}"#) {
            ClientError::Rejected { status, message } => {
                assert_eq!(status, 503);
                assert_eq!(message, "busy");
            }
            other => panic!("{other:?}"),
        }
    }
}
