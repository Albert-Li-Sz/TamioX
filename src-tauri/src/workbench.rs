use super::{blocking, snapshot, ssh, store, Reply};
use anyhow::{ensure, Result};
use serde_json::Value;
use tauri::AppHandle;

const KEY: &str = "workspaces.v1";

#[tauri::command]
pub async fn read_workspaces(app: AppHandle) -> Reply<Value> {
    blocking(move || {
        Ok(snapshot(&app)?
            .local
            .get(KEY)
            .cloned()
            .unwrap_or(Value::Null))
    })
    .await
}

#[tauri::command]
pub async fn save_workspaces(app: AppHandle, data: Value) -> Reply<()> {
    blocking(move || {
        ensure!(
            data["version"] == 1 && serde_json::to_vec(&data)?.len() <= 1024 * 1024,
            "Cannot save this workspace."
        );
        store(&app)?.update(move |vault| {
            vault.local.insert(KEY.into(), data);
            Ok(())
        })?;
        Ok(())
    })
    .await
}

// Only simple, literal names can cross the remote shell boundary.
fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

pub fn tmux_start(name: &str, create: bool) -> Result<String> {
    ensure!(safe_name(name), "Invalid tmux session name.");
    Ok(if create {
        format!("tmux new-session -s {name}")
    } else {
        format!("tmux attach-session -t ={name}")
    })
}

#[tauri::command]
pub async fn tmux_sessions(app: AppHandle, expected: ssh::Expected) -> Reply<Vec<String>> {
    blocking(move || {
        let vault = snapshot(&app)?;
        let login = expected.bind(vault.login_for_protocol(&expected.host, store::Protocol::Ssh)?)?;
        let session = login.connect()?;
        let output = ssh::exec(&session, "if command -v tmux >/dev/null 2>&1; then tmux list-sessions -F '#{session_name}' 2>/dev/null || :; else echo '!missing'; fi")?;
        ensure!(output.trim() != "!missing", "tmux is not installed on this server.");
        Ok(output.lines().filter(|s| safe_name(s)).take(512).map(str::to_owned).collect())
    }).await
}

#[test]
fn tmux_names_are_literal_and_reconnect_never_creates() {
    for bad in [
        "",
        "-x",
        "main;id",
        "test$HOME",
        "foo bar",
        "a\nb",
        "a:b",
        "01.0",
        &"x".repeat(65),
    ] {
        assert!(tmux_start(bad, true).is_err());
    }
    assert_eq!(
        tmux_start("main-2", false).unwrap(),
        "tmux attach-session -t =main-2"
    );
    assert_eq!(tmux_start("a_B", true).unwrap(), "tmux new-session -s a_B");
}
