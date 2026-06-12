use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiCapabilityStatus {
    pub schema_version: String,
    pub available: bool,
    pub reason: String,
}

pub fn capability_status() -> ApiCapabilityStatus {
    ApiCapabilityStatus {
        schema_version: "vidman.api-capability/v1".into(),
        available: false,
        reason: "HTTP API is scheduled after the local CLI vertical slice".into(),
    }
}
