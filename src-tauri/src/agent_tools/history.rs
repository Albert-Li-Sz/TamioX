use super::records::timestamp;
use crate::{agent::Step, store::Vault};
use serde_json::{json, Value};
use std::collections::HashSet;

fn summary(step: &Step) -> &str {
    if step.summary.is_empty() {
        &step.tool
    } else {
        &step.summary
    }
}

fn outcome(step: &Step) -> &str {
    if step.outcome == "Allowed" && step.tool != "report" {
        "ok"
    } else {
        &step.outcome
    }
}

fn host_name<'a>(vault: &'a Vault, id: &'a str, saved: &'a str) -> &'a str {
    if saved.is_empty() {
        vault.host(id).map_or(id, |host| host.name.as_str())
    } else {
        saved
    }
}

// Keep IDs in the vault for the inspector. Expose the same name and hostID
// pair as run_command, even if a host has since been renamed or deleted.
fn results(vault: &Vault, step: &Step) -> Value {
    let mut runs = Vec::with_capacity(step.results.len());
    for (index, result) in step.results.iter().enumerate() {
        let host = result.host.as_str();
        let pos = if step.hosts.get(index).is_some_and(|id| id == host) {
            Some(index)
        } else if let Some(pos) = step.hosts.iter().position(|id| id == host) {
            Some(pos)
        } else {
            // Legacy reports may only have a name. Never guess between
            // duplicate names or resolve one against an unrelated server.
            let mut matches = step
                .host_names
                .iter()
                .enumerate()
                .filter(|(_, name)| *name == host);
            let pos = matches.next().map(|(i, _)| i);
            pos.filter(|_| matches.next().is_none())
        };
        let id = pos.and_then(|i| step.hosts.get(i));
        let saved = pos
            .and_then(|i| step.host_names.get(i))
            .map_or("", String::as_str);
        let name = id.map_or(host, |id| host_name(vault, id, saved));
        runs.push(json!({
            "host":name,"hostID":id,"exitCode":result.exit_code,"tail":result.tail
        }));
    }
    Value::Array(runs)
}

fn entry(vault: &Vault, group: &[&Step]) -> Value {
    let first = group[0];
    let last = group[group.len() - 1];
    let (task_id, time) = first.task_start();
    let mut host_ids = Vec::new();
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for step in group {
        for (id, saved) in step.targets() {
            if seen.insert(id) {
                host_ids.push(id);
                names.push(host_name(vault, id, saved));
            }
        }
    }
    let task = first.task.trim();
    let recent = &group[group.len().saturating_sub(Step::STEP_LIMIT)..];
    let mut result = json!({
        "id":task_id,"time":time,"date":timestamp(time),"updated":timestamp(last.time),
        "device":first.device,"client":first.client,"tool":first.tool,"hosts":host_ids,"hostNames":names,
        "summary":summary(first),"detail":first.detail,"outcome":outcome(last),"results":results(vault, last)
    });
    if !task.is_empty() {
        result["task"] = json!(task);
        result["summary"] = json!(task);
        result["detail"] = json!(recent
            .iter()
            .map(|s| {
                if s.tool.starts_with("run_") && !s.detail.is_empty() {
                    s.detail
                        .lines()
                        .map(|line| format!("$ {line}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                } else if s.tool == "report" && !s.detail.is_empty() {
                    format!("{}\n{}", summary(s), s.detail)
                } else {
                    summary(s).into()
                }
            })
            .collect::<Vec<String>>()
            .join("\n"));
        if recent.len() > 1 {
            result["outcome"] = json!(format!("{} steps · last: {}", recent.len(), outcome(last)));
        }
        result["steps"] = Value::Array(
            recent
                .iter()
                .map(|s| {
                    json!({
                        "id":s.id,"date":timestamp(s.time),"tool":s.tool,"summary":summary(s),
                        "detail":s.detail,"outcome":outcome(s),"results":results(vault, s),
                        "hosts":s.hosts,"hostNames":s.host_names,
                    })
                })
                .collect(),
        );
    }
    result
}

pub(super) fn read(vault: &Vault, host: Option<&str>, limit: usize) -> Value {
    let steps = &vault.catalog.activity;
    Value::Array(
        Step::groups(steps)
            .into_iter()
            .rev()
            .filter(|group| {
                host.is_none_or(|h| {
                    group
                        .iter()
                        .any(|&i| steps[i].targets().any(|(id, _)| id == h))
                })
            })
            .take(limit)
            .map(|indices| {
                let group: Vec<_> = indices.iter().map(|&i| &steps[i]).collect();
                entry(vault, &group)
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn group_by_client_device_and_task_with_expiry() -> anyhow::Result<()> {
        let mut v = Vault::default();
        for (time, task, device, host) in [
            (100, "Deploy", "Laptop", "a"),
            (200, "deploy", "Laptop", "b"),
            (300, "Deploy", "Desktop", "a"),
            (400, "", "Laptop", "a"),
            (500, "", "Laptop", "a"),
            (200 + Step::TASK_GAP_MS, "Deploy", "Laptop", "a"),
        ] {
            v.catalog.activity.push(serde_json::from_value(json!({
                "id":time.to_string(),"time":time,"task":task,"device":device,"client":"agent",
                "tool":"report","hosts":[host],"hostNames":["Saved name"],"summary":"Update",
                "detail":"Outside TamioX","outcome":"reported"
            }))?);
        }
        let result = read(&v, None, 50);
        assert_eq!(result.as_array().unwrap().len(), 5);
        assert_eq!(result[4]["hosts"], json!(["a", "b"]));
        assert_eq!(result[4]["steps"].as_array().unwrap().len(), 2);
        assert_eq!(result[4]["hostNames"][0], "Saved name");
        assert_eq!(read(&v, Some("b"), 1)[0], result[4]);
        assert_eq!(read(&v, None, 0), json!([]));
        Ok(())
    }

    #[test]
    fn complete_task_uses_the_first_date_and_the_original_run_host_names() -> anyhow::Result<()> {
        let mut vault = Vault::default();
        let hour = 3_600_000;
        let mut push = |value: Value| -> anyhow::Result<()> {
            vault.catalog.activity.push(serde_json::from_value(value)?);
            Ok(())
        };
        push(
            json!({"id":"a","time":1,"task":"Review","hosts":["web"],"hostNames":["App"],
            "tool":"run_command","detail":"first\nsecond","results":[{"host":"web","exitCode":0,"tail":"ok"}]}),
        )?;
        push(json!({"id":"b","time":hour,"hosts":["web"],"tool":"add_host","outcome":"Allowed"}))?;
        push(
            json!({"id":"c","time":2*hour,"task":"Review","hosts":["db"],"hostNames":["Database"],
            "tool":"report","detail":"$ echo last","summary":"External"}),
        )?;
        push(
            json!({"id":"d","time":4*hour,"task":"Review","hosts":["web"],"hostNames":["Renamed"],
            "tool":"run_command","results":[{"host":"web","exitCode":1,"tail":"error"}]}),
        )?;
        let all = read(&vault, None, 50);
        let limited = read(&vault, Some("db"), 1);
        assert_eq!(all[0]["id"], "b");
        assert_eq!(all[0]["outcome"], "ok");
        assert_eq!(limited[0], all[1]);
        assert_eq!(limited[0]["id"], "a");
        assert_eq!(limited[0]["time"], 1);
        assert_eq!(limited[0]["hosts"], json!(["web", "db"]));
        assert_eq!(limited[0]["steps"][0]["results"][0]["host"], "App");
        assert_eq!(limited[0]["steps"][0]["results"][0]["hostID"], "web");
        assert_eq!(limited[0]["results"][0]["host"], "Renamed");
        assert_eq!(limited[0]["results"][0]["exitCode"], 1);
        assert_eq!(limited[0]["steps"][2]["id"], "d");
        assert!(limited[0]["detail"]
            .as_str()
            .unwrap()
            .contains("$ first\n$ second\nExternal\n$ echo last"));
        Ok(())
    }

    #[test]
    fn legacy_names_do_not_bind_an_ambiguous_result_to_the_wrong_host() -> anyhow::Result<()> {
        let vault = Vault::default();
        let step = serde_json::from_value(json!({
            "hosts":["a", "b", "c"], "hostNames":["web","db","web"],
            "results":[{"host":"web"}, {"host":"db"}, {"host":"c"}]
        }))?;
        let runs = results(&vault, &step);
        assert_eq!(runs[0]["host"], "web");
        assert!(runs[0]["hostID"].is_null());
        assert_eq!(runs[1]["hostID"], "b");
        assert_eq!(runs[2]["hostID"], "c");
        Ok(())
    }
}
