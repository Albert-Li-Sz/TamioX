//! The renderer owns queues and interactive sessions. MCP can accept new
//! work independently, so checking and reserving an idle host must be atomic.
use crate::{agent, forward, Reply};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, WebviewWindow};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    Check,
    Hold,
    Force,
    Release,
}

#[derive(Serialize)]
pub(crate) struct Workload {
    mcp: usize,
    calls: Vec<String>,
    labels: Vec<String>,
    forwards: Vec<String>,
    held: bool,
}

#[tauri::command]
pub(crate) fn update_workload(
    app: AppHandle,
    window: WebviewWindow,
    mode: Mode,
    approved: Option<Vec<String>>,
) -> Reply<Workload> {
    if window.label() != "main" {
        return Err("Desktop only".into());
    }
    let held = match mode {
        Mode::Check => false,
        Mode::Hold => agent::hold_for_update(&app, None),
        Mode::Force => agent::hold_for_update(&app, approved.as_deref()),
        Mode::Release => {
            agent::release_update(&app);
            false
        }
    };
    let (calls, labels) = agent::running_calls(&app);
    Ok(Workload {
        mcp: calls.len(),
        calls,
        labels,
        forwards: forward::statuses(&app)
            .into_iter()
            .filter(|status| status.active())
            .map(|status| status.id)
            .collect(),
        held,
    })
}
