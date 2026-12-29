//! The detailed audit has its own encrypted records. It is deliberately absent
//! from the catalog returned to clients and shared with other devices.
pub(crate) mod commands;
mod storage;
pub(crate) use storage::*;

use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Record {
    pub id: String,
    pub time: u64,
    pub device: String,
    pub client: String,
    pub source: String,
    pub task: String,
    pub task_id: String,
    pub tool: String,
    pub summary: String,
    pub detail: String,
    pub status: String,
    pub error: String,
    pub elapsed_ms: u64,
    pub decision: String,
    // This reference connects historical events. It cannot be used to issue
    // or revoke a live permission, including after a backup is restored.
    pub grant_id: String,
    pub scope: String,
    pub decided_at: u64,
    pub expires_at: u64,
    pub hosts: Vec<Host>,
    pub restored: bool,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Host {
    pub id: String,
    pub name: String,
    pub status: String,
    pub exit_code: Option<i32>,
    pub elapsed_ms: u64,
    pub error: String,
    pub truncated: bool,
    pub output_bytes: u64,
    pub cleared: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleared_reason: Option<ClearReason>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ClearReason {
    Expired,
    Capacity,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Entry {
    pub record: Record,
    pub outputs: Vec<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Policy {
    pub output_days: u32,
    pub history_days: u32,
    pub limit_mib: u32,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            output_days: 90,
            history_days: 365,
            limit_mib: 1024,
        }
    }
}
