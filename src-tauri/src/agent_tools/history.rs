use super::records::timestamp;
use crate::{agent::Step, store::Vault};
use serde_json::{json, Value};
use std::collections::HashMap;

const TASK_GAP_MS: u64 = 3 * 3600 * 1000;
const STEP_LIMIT: usize = 100;

fn grouped<'a>(activity: &'a [Step], host: Option<&str>) -> Vec<Vec<&'a Step>> {
    let mut entries = Vec::<Vec<&Step>>::new();
    let mut recent = HashMap::new();
    let mut steps: Vec<_> = activity
        .iter()
        .filter(|s| host.is_none_or(|h| s.hosts.iter().any(|id| id == h)))
        .collect();
    steps.sort_by_key(|s| s.time);
    for step in steps {
        let task = step.task.trim();
        if task.is_empty() {
            entries.push(vec![step]);
            continue;
        }
        let key = (&step.client, &step.device, task.to_lowercase());
        if let Some(&index) = recent.get(&key) {
            let group: &mut Vec<&Step> = &mut entries[index];
            if group
                .last()
                .is_some_and(|prev| step.time.saturating_sub(prev.time) < TASK_GAP_MS)
            {
                group.push(step);
                continue;
            }
        }
        recent.insert(key, entries.len());
        entries.push(vec![step]);
    }
    entries.sort_by_key(|group| std::cmp::Reverse(group.last().map(|s| s.time)));
    entries
}

fn summary(step: &Step) -> &str {
    if step.summary.is_empty() {
        &step.tool
    } else {
        &step.summary
    }
}

fn entry(vault: &Vault, group: &[&Step]) -> Value {
    let first = group[0];
    let last = group[group.len() - 1];
    let mut host_ids = Vec::new();
    let mut names = Vec::new();
    for step in group {
        for (i, id) in step.hosts.iter().enumerate() {
            if !host_ids.contains(&id) {
                host_ids.push(id);
                let name = step
                    .host_names
                    .get(i)
                    .or_else(|| vault.host(id).ok().map(|h| &h.name))
                    .unwrap_or(id);
                names.push(name);
            }
        }
    }
    let task = first.task.trim();
    let recent = &group[group.len().saturating_sub(STEP_LIMIT)..];
    let mut result = json!({
        "id":first.id,"time":first.time,"date":timestamp(first.time),"updated":timestamp(last.time),
        "device":first.device,"client":first.client,"tool":first.tool,"hosts":host_ids,"hostNames":names,
        "summary":summary(first),"detail":first.detail,"outcome":last.outcome,"results":last.results
    });
    if !task.is_empty() {
        result["task"] = json!(task);
        result["summary"] = json!(task);
        result["detail"] = json!(recent
            .iter()
            .map(|s| {
                if s.tool.starts_with("run_") {
                    format!("$ {}", s.detail)
                } else {
                    summary(s).into()
                }
            })
            .collect::<Vec<String>>()
            .join("\n"));
        if group.len() > 1 {
            result["outcome"] = json!(format!("{} steps · last: {}", group.len(), last.outcome));
        }
        result["steps"] = Value::Array(
            recent
                .iter()
                .map(|s| {
                    json!({
                        "id":s.id,"date":timestamp(s.time),"tool":s.tool,"summary":summary(s),
                        "detail":s.detail,"outcome":s.outcome,"results":s.results,"hosts":s.hosts,
                    })
                })
                .collect(),
        );
    }
    result
}

pub(super) fn read(vault: &Vault, host: Option<&str>, limit: usize) -> Value {
    Value::Array(
        grouped(&vault.catalog.activity, host)
            .iter()
            .take(limit)
            .map(|group| entry(vault, group))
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
            (200 + TASK_GAP_MS, "Deploy", "Laptop", "a"),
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
        assert_eq!(read(&v, Some("b"), 1)[0]["hosts"], json!(["b"]));
        assert_eq!(read(&v, None, 0), json!([]));
        Ok(())
    }
}
