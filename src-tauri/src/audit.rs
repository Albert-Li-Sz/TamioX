//! The detailed audit has its own encrypted records. It is deliberately absent
//! from the catalog returned to clients and shared with other devices.
pub(crate) mod commands;
mod storage;
pub(crate) use storage::*;

use crate::store::Store;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Record {
    pub id: String,
    pub time: u64,
    pub device: String,
    pub client: String,
    pub source: String,
    pub conversation_id: String,
    pub conversation_title: String,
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
    /// The protocol selected for this host operation. Older records leave it
    /// empty and remain readable after the protocol model migration.
    pub protocol: String,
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

/// Return a bounded, redacted audit view for an MCP auditor.
///
/// The detailed audit remains encrypted at rest. This helper only exposes
/// records selected by conversation metadata and never returns credentials.
pub(crate) fn read_for_agent(
    db: &Store,
    limit: usize,
    conversation_id: &str,
    conversation_title: &str,
    include_output: bool,
) -> Result<Value> {
    maintain(db)?;
    let vault = db.snapshot()?;
    let mut records = Vec::new();
    let requested = limit.clamp(1, 500);
    let mut before = 0;
    while records.len() < requested {
        let page = scan(db, before, 500)?;
        let exhausted = page.len() < 500;
        for (sequence, record) in page {
            before = sequence;
            if (!conversation_id.is_empty() && record.conversation_id != conversation_id)
                || (!conversation_title.is_empty()
                    && record.conversation_title != conversation_title)
            {
                continue;
            }
            let mut entry = if include_output {
                get(db, &record.id)?.unwrap_or_else(|| Entry {
                    record: record.clone(),
                    ..Entry::default()
                })
            } else {
                Entry {
                    record: record.clone(),
                    ..Entry::default()
                }
            };
            crate::agent::scrub_audit(&vault, &mut entry);
            records.push(json!({
                "record": entry.record,
                "outputs": include_output.then_some(entry.outputs),
            }));
            if records.len() >= requested {
                break;
            }
        }
        if exhausted {
            break;
        }
    }
    let count = records.len();
    Ok(json!({
        "records": records,
        "count": count,
        "policy": policy(db)?,
        "outputsIncluded": include_output,
    }))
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
