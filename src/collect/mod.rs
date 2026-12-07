pub mod privacy;
pub mod state;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::model::Harness;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHeader {
    pub harness: Harness,
    pub native_id: String,
    pub parent: Option<String>,
    pub cwd: String,
    pub started_at: Timestamp,
    pub version: Option<String>,
    pub repo_hint: Option<String>,
    pub child: bool,
}
