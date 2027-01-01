//! Only the local desktop reads audit details. A cursor tracks the last
//! returned row, so new calls cannot push older pages out of position.
use super::{Entry, Policy, Record};
use crate::{agent::scrub_audit, blocking, store::Store, Reply};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use std::{io::Write, path::Path};
use tauri::{AppHandle, Emitter, WebviewWindow};

const PAGE_SIZE: usize = 50;
const INVALID: &str = "Invalid audit filters.";
const MISSING: &str = "This audit record is no longer available.";
const CHANGED: &str = "The audit changed. Refresh and try again.";
const CHOOSE: &str = "Choose a new file to export the audit.";
const EXPORT: &str = "Could not export the audit.";

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Query {
    text: String,
    client: String,
    host: String,
    server_id: Option<String>,
    tool: String,
    project: String,
    conversation: String,
    status: String,
    from: u64,
    to: u64,
    before: u64,
    grant_id: String,
}

#[derive(Serialize)]
pub(crate) struct Page {
    records: Vec<Record>,
    next: u64,
    policy: Policy,
    bytes: u64,
    facets: Facets,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Facet {
    value: String,
    count: usize,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Facets {
    client: Vec<Facet>,
    host: Vec<Facet>,
    tool: Vec<Facet>,
    project: Vec<Facet>,
    conversation: Vec<Facet>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Verification {
    records: u64,
    head: String,
}

fn contains(value: &str, search: &str) -> bool {
    if search.is_empty() {
        return true;
    }
    // Avoid allocating a lowercased copy per field on ASCII audit records.
    if value.is_ascii() && search.is_ascii() {
        let needle = search.as_bytes();
        return value
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle));
    }
    value.to_lowercase().contains(search)
}

impl Query {
    fn prepare(&mut self) -> Result<()> {
        ensure!(self.to == 0 || self.from <= self.to, INVALID);
        ensure!(self.before <= i64::MAX as u64, INVALID);
        for value in [
            &mut self.text,
            &mut self.client,
            &mut self.host,
            &mut self.tool,
            &mut self.project,
            &mut self.conversation,
        ] {
            ensure!(value.len() <= 4096, INVALID);
            *value = value.trim().to_lowercase();
        }
        ensure!(
            self.grant_id.len() <= 256 && self.status.len() <= 64,
            INVALID
        );
        Ok(())
    }

    fn matches(&self, r: &Record) -> bool {
        if r.time < self.from
            || (self.to != 0 && r.time > self.to)
            || (!self.grant_id.is_empty() && r.grant_id != self.grant_id)
            || !contains(&r.client, &self.client)
            || !contains(&r.tool, &self.tool)
            || !contains(&r.source, &self.project)
            || (!self.conversation.is_empty()
                && !contains(&r.conversation_id, &self.conversation)
                && !contains(&r.conversation_title, &self.conversation))
        {
            return false;
        }
        // A host and a per-host outcome must refer to the same server in a
        // mixed batch. Keep the task context visible for the matching call.
        let overall = self.status.is_empty() || self.status == r.status;
        if !(self.host.is_empty() && overall
            || r.hosts.iter().any(|h| {
                (contains(&h.name, &self.host) || contains(&h.id, &self.host))
                    && (overall || h.status == self.status)
            }))
        {
            return false;
        }
        self.text.is_empty()
            || [
                &r.task,
                &r.tool,
                &r.client,
                &r.summary,
                &r.device,
                &r.source,
                &r.detail,
                &r.error,
                &r.status,
                &r.scope,
                &r.decision,
                &r.conversation_id,
                &r.conversation_title,
            ]
            .iter()
            .any(|value| contains(value, &self.text))
            || r.hosts
                .iter()
                .any(|h| contains(&h.name, &self.text) || contains(&h.error, &self.text))
    }
}

fn facets(records: &[Record]) -> Facets {
    use std::collections::HashMap;
    fn finish(counts: HashMap<&str, usize>) -> Vec<Facet> {
        let mut values: Vec<_> = counts
            .into_iter()
            .map(|(value, count)| Facet {
                value: value.to_owned(),
                count,
            })
            .collect();
        values.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
        values.truncate(50);
        values
    }
    fn count<'a>(map: &mut HashMap<&'a str, usize>, value: &'a str) {
        if !value.trim().is_empty() {
            *map.entry(value).or_default() += 1;
        }
    }
    let mut client = HashMap::new();
    let mut host = HashMap::new();
    let mut tool = HashMap::new();
    let mut project = HashMap::new();
    let mut conversation = HashMap::new();
    for record in records {
        count(&mut client, &record.client);
        for item in &record.hosts {
            let label = if item.name.is_empty() {
                item.id.as_str()
            } else {
                item.name.as_str()
            };
            count(&mut host, label);
        }
        count(&mut tool, &record.tool);
        count(&mut project, &record.source);
        let conv = if record.conversation_title.is_empty() {
            record.conversation_id.as_str()
        } else {
            record.conversation_title.as_str()
        };
        count(&mut conversation, conv);
    }
    Facets {
        client: finish(client),
        host: finish(host),
        tool: finish(tool),
        project: finish(project),
        conversation: finish(conversation),
    }
}

// Scope a copy only. The original signed batch and its output order stay intact.
fn scope_entry(entry: &mut Entry, server: Option<&str>) -> bool {
    let Some(server) = server else { return true };
    let record = &mut entry.record;
    if server.is_empty() {
        return record.hosts.is_empty();
    }
    let Some(index) = record.hosts.iter().position(|host| host.id == server) else {
        return false;
    };
    if record.hosts.len() > 1 {
        let host = record.hosts.swap_remove(index);
        if !host.status.is_empty() {
            record.status.clone_from(&host.status);
        }
        record.error.clone_from(&host.error);
        record.elapsed_ms = host.elapsed_ms;
        record.hosts = vec![host];
        if !entry.outputs.is_empty() {
            entry.outputs = vec![entry
                .outputs
                .get_mut(index)
                .map(std::mem::take)
                .unwrap_or_default()];
        }
    }
    true
}

// Limit memory even for very large histories. Never hold the database mutex
// while an export waits for the filesystem.
fn visit(
    db: &Store,
    mut query: Query,
    mut consume: impl FnMut(u64, Record) -> Result<bool>,
) -> Result<()> {
    query.prepare()?;
    let vault = db.snapshot()?;
    loop {
        let chunk = super::scan(db, query.before, 24)?;
        let exhausted = chunk.len() < 24;
        for (seq, record) in chunk {
            query.before = seq;
            let mut entry = Entry {
                record,
                outputs: Vec::new(),
            };
            scrub_audit(&vault, &mut entry);
            // A grant trace also includes its system-wide issuance and revocation.
            let lifecycle = !query.grant_id.is_empty()
                && entry.record.tool == "authorization"
                && entry.record.hosts.is_empty();
            if (lifecycle || scope_entry(&mut entry, query.server_id.as_deref()))
                && query.matches(&entry.record)
                && !consume(seq, entry.record)?
            {
                return Ok(());
            }
        }
        if exhausted {
            return Ok(());
        }
    }
}

fn list(db: &Store, query: Query) -> Result<Page> {
    if query.before == 0 {
        super::maintain(db)?;
    }
    let mut records = Vec::new();
    let mut cursor = 0;
    let mut next = 0;
    let mut details = 0;
    visit(db, query, |seq, record| {
        if records.len() >= PAGE_SIZE || details >= 2 * 1024 * 1024 {
            next = cursor;
            return Ok(false);
        }
        details += record.detail.len();
        cursor = seq;
        records.push(record);
        Ok(true)
    })?;
    let available_facets = facets(&records);
    Ok(Page {
        records,
        next,
        policy: super::policy(db)?,
        bytes: super::usage(db)?,
        facets: available_facets,
    })
}

fn export(db: &Store, mut query: Query, path: &Path, include_output: bool) -> Result<u64> {
    ensure!(path.is_absolute() && !path.try_exists()?, CHOOSE);
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context(CHOOSE)?)?;
    let mut count = 0;
    query.before = 0;
    super::maintain(db)?;
    let vault = db.snapshot()?;
    let server_id = query.server_id.clone();
    let trace = !query.grant_id.is_empty();
    visit(db, query, |_, record| {
        if include_output {
            let mut entry = super::get(db, &record.id)?.context(CHANGED)?;
            // A newly saved credential can change the length of previously
            // captured text. Compare metadata before redacting the output.
            if !(trace && record.tool == "authorization" && record.hosts.is_empty()) {
                ensure!(scope_entry(&mut entry, server_id.as_deref()), CHANGED);
            }
            let outputs = std::mem::take(&mut entry.outputs);
            scrub_audit(&vault, &mut entry);
            ensure!(entry.record == record, CHANGED);
            entry.outputs = outputs;
            scrub_audit(&vault, &mut entry);
            serde_json::to_writer(&mut file, &entry)?;
        } else {
            serde_json::to_writer(&mut file, &record)?;
        }
        file.write_all(b"\n")?;
        count += 1;
        Ok(true)
    })?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)
        .map_err(|_| anyhow::anyhow!(CHOOSE))?;
    Ok(count)
}

fn local<'a>(app: &'a AppHandle, window: &WebviewWindow) -> Result<&'a Store> {
    ensure!(window.label() == "main", "Desktop only");
    crate::store(app)
}

#[tauri::command]
pub(crate) async fn audit_list(app: AppHandle, window: WebviewWindow, query: Query) -> Reply<Page> {
    blocking(move || list(local(&app, &window)?, query)).await
}

#[tauri::command]
pub(crate) async fn audit_verify(app: AppHandle, window: WebviewWindow) -> Reply<Verification> {
    blocking(move || {
        let (records, head) = super::verify(local(&app, &window)?)?;
        Ok(Verification {
            records,
            head: URL_SAFE_NO_PAD.encode(head),
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn audit_servers(
    app: AppHandle,
    window: WebviewWindow,
) -> Reply<std::collections::BTreeMap<String, String>> {
    blocking(move || {
        let db = local(&app, &window)?;
        super::maintain(db)?;
        let mut servers = std::collections::BTreeMap::new();
        visit(db, Query::default(), |_, record| {
            for host in record.hosts {
                if !host.id.is_empty() {
                    servers.entry(host.id).or_insert(host.name);
                }
            }
            Ok(true)
        })?;
        Ok(servers)
    })
    .await
}

#[tauri::command]
pub(crate) async fn audit_outputs(
    app: AppHandle,
    window: WebviewWindow,
    id: String,
    server_id: Option<String>,
) -> Reply<Vec<String>> {
    blocking(move || {
        let db = local(&app, &window)?;
        super::maintain(db)?;
        let mut entry = super::get(db, &id)?.context(MISSING)?;
        scrub_audit(db.snapshot()?.as_ref(), &mut entry);
        ensure!(scope_entry(&mut entry, server_id.as_deref()), MISSING);
        Ok(entry.outputs)
    })
    .await
}

#[tauri::command]
pub(crate) async fn audit_set_policy(
    app: AppHandle,
    window: WebviewWindow,
    policy: Policy,
) -> Reply<()> {
    blocking(move || {
        super::set_policy(local(&app, &window)?, &policy)?;
        let _ = app.emit("audit-changed", ());
        Ok(())
    })
    .await
}

#[tauri::command]
pub(crate) async fn audit_clear(app: AppHandle, window: WebviewWindow) -> Reply<()> {
    blocking(move || {
        super::clear(local(&app, &window)?)?;
        let _ = app.emit("audit-changed", ());
        Ok(())
    })
    .await
}

#[tauri::command]
pub(crate) async fn audit_export(
    app: AppHandle,
    window: WebviewWindow,
    query: Query,
    path: String,
    include_output: bool,
) -> Reply<u64> {
    blocking(move || {
        export(
            local(&app, &window)?,
            query,
            Path::new(&path),
            include_output,
        )
        .map_err(|err| {
            let text = err.to_string();
            if [CHOOSE, CHANGED, INVALID].contains(&text.as_str()) {
                err
            } else {
                anyhow::anyhow!(EXPORT)
            }
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{put, Host};
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn sample() -> Record {
        Record {
            id: uuid::Uuid::new_v4().to_string(),
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            client: "Desktop Client".into(),
            source: "/workspace/tamiox".into(),
            conversation_id: "conversation-1".into(),
            conversation_title: "SMB repair".into(),
            task: "检查运行时间".into(),
            tool: "run_command".into(),
            status: "partial".into(),
            detail: "uptime".into(),
            hosts: vec![
                Host {
                    id: "a".into(),
                    name: "East".into(),
                    status: "success".into(),
                    ..Default::default()
                },
                Host {
                    id: "b".into(),
                    name: "West".into(),
                    status: "failed".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn server_view_scopes_results_filters_and_export() -> Result<()> {
        let db = Store::memory_store()?;
        let mut record = sample();
        record.hosts[0].output_bytes = 4;
        record.hosts[1].output_bytes = 5;
        put(
            &db,
            &Entry {
                record,
                outputs: vec!["east".into(), "west!".into()],
            },
        )?;
        let query = || Query {
            server_id: Some("b".into()),
            ..Default::default()
        };
        let page = list(&db, query())?;
        assert_eq!(page.records[0].hosts.len(), 1);
        assert_eq!(page.records[0].hosts[0].id, "b");
        assert!(list(
            &db,
            Query {
                status: "success".into(),
                ..query()
            }
        )?
        .records
        .is_empty());
        assert!(list(
            &db,
            Query {
                server_id: Some(String::new()),
                ..query()
            }
        )?
        .records
        .is_empty());
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("one.jsonl");
        assert_eq!(export(&db, query(), &file, true)?, 1);
        let json = fs::read_to_string(file)?;
        assert!(json.contains("west!") && !json.contains("east") && !json.contains("East"));
        assert_eq!(list(&db, Query::default())?.records[0].hosts.len(), 2);
        Ok(())
    }

    #[test]
    fn filters_match_the_same_host_and_honor_grant_and_time() -> Result<()> {
        let mut r = sample();
        r.grant_id = "historical".into();
        let mut query = Query {
            client: " deSK ".into(),
            host: "WeST".into(),
            status: "failed".into(),
            tool: "Command".into(),
            text: "运行".into(),
            from: r.time,
            to: r.time,
            grant_id: "historical".into(),
            ..Default::default()
        };
        query.prepare()?;
        assert!(query.matches(&r));
        query.host = "east".into();
        assert!(!query.matches(&r));
        query.status = "success".into();
        assert!(query.matches(&r));
        query.grant_id = "other".into();
        assert!(!query.matches(&r));
        query.from += 1;
        assert!(query.prepare().is_err());
        Ok(())
    }

    #[test]
    fn hierarchy_filters_match_project_and_conversation_metadata() -> Result<()> {
        let record = sample();
        let mut query = Query {
            project: "workspace/tamiox".into(),
            conversation: "smb repair".into(),
            ..Default::default()
        };
        query.prepare()?;
        assert!(query.matches(&record));
        query.conversation = "other conversation".into();
        assert!(!query.matches(&record));
        Ok(())
    }

    #[test]
    fn ascii_and_unicode_search_and_single_pass_facets_stay_accurate() {
        assert!(contains("Run_Command", "command"));
        assert!(contains("München Host", "münchen"));
        assert!(contains("東京 Prod", "prod"));
        assert!(!contains("alpha", "beta"));
        let mut first = sample();
        first.client = "Codex".into();
        let mut second = sample();
        second.client = "Codex".into();
        second.conversation_title.clear();
        second.conversation_id = "conv-2".into();
        let aggregated = facets(&[first, second]);
        assert_eq!(aggregated.client.len(), 1);
        assert_eq!(aggregated.client[0].value, "Codex");
        assert_eq!(aggregated.client[0].count, 2);
        assert_eq!(aggregated.conversation.len(), 2);
    }

    #[test]
    fn new_calls_do_not_shift_older_pages_and_export_respects_selection() -> Result<()> {
        let db = Store::memory_store()?;
        let insert = |client: &str| -> Result<()> {
            let mut record = sample();
            record.client = client.into();
            record.hosts[0].output_bytes = 7;
            put(
                &db,
                &Entry {
                    record,
                    outputs: vec!["example".into(), String::new()],
                },
            )
        };
        for _ in 0..=PAGE_SIZE {
            insert("Desktop")?;
        }
        let page = list(&db, Query::default())?;
        assert_eq!(page.records.len(), PAGE_SIZE);
        assert_ne!(page.next, 0);
        insert("Other")?;
        let query = || Query {
            before: page.next,
            client: "desktop".into(),
            ..Default::default()
        };
        let last = list(&db, query())?;
        assert_eq!(last.records.len(), 1);
        assert_eq!(last.next, 0);
        assert!(!page.records.iter().any(|r| r.id == last.records[0].id));
        let dir = tempfile::tempdir()?;
        for output in [true, false] {
            let file = dir.path().join(format!("{output}.jsonl"));
            assert_eq!(export(&db, query(), &file, output)?, 51);
            let data = fs::read_to_string(&file)?;
            assert_eq!(data.lines().count(), 51);
            assert_eq!(data.contains("example"), output);
            assert!(!data.contains("Other"));
            assert!(export(&db, query(), &file, !output).is_err());
            assert_eq!(fs::read_to_string(&file)?, data);
        }
        Ok(())
    }
}
