use super::{number, MonitorConnection, View};
use crate::{
    session::{self, Event, Input},
    ssh,
};
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};
use ssh2::Session;
use std::{
    collections::{HashMap, HashSet},
    io::{self, Read},
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};
use tauri::ipc::Channel;

// Limit each row on the server before it crosses SSH. Some ps versions print
// the whole command without regard to the SSH channel's terminal width.
const PROCESSES: &str = r#"
export LC_ALL=C
case "$(uname -s)" in
Darwin) ps -Aww -o pid=,pcpu=,rss=,lstart=,command= -r ;;
*) ps -Aww -o pid=,pcpu=,rss=,lstart=,args= --sort=-pcpu 2>/dev/null ||
   ps -A -o pid=,pcpu=,rss=,args= 2>/dev/null | sort -k2,2nr ;;
esac | head -n 100 | cut -c1-4096
"#;

const CONTAINERS: &str = r#"
export LC_ALL=C
if ! command -v docker >/dev/null 2>&1; then
  echo 'Docker is not installed on this server.'
  exit 1
fi
docker ps -a --no-trunc --format '{{.ID}}\t{{.Names}}\t{{.Image}}\t{{.State}}\t{{.Status}}\t{{.Label "com.docker.compose.project"}}\t{{.Label "com.docker.compose.service"}}'
"#;

const STATS: &str = r#"docker stats --no-stream --no-trunc --format '{{.ID}}\t{{.CPUPerc}}\t{{.MemUsage}}\t{{.BlockIO}}\t{{.NetIO}}'"#;

pub(super) fn valid_start(start: &str) -> bool {
    // LC_ALL=C lstart after trimming the extra space before single-digit dates.
    let fields: Vec<_> = start.split(' ').collect();
    fields.len() == 5
        && fields[0].len() == 3
        && fields[1].len() == 3
        && fields[0..2]
            .iter()
            .all(|s| s.bytes().all(|c| c.is_ascii_alphabetic()))
        && matches!(fields[2].len(), 1 | 2)
        && fields[2].bytes().all(|c| c.is_ascii_digit())
        && fields[3].len() == 8
        && fields[3].bytes().enumerate().all(|(i, c)| {
            if i == 2 || i == 5 {
                c == b':'
            } else {
                c.is_ascii_digit()
            }
        })
        && fields[4].len() == 4
        && fields[4].bytes().all(|c| c.is_ascii_digit())
}

pub(super) fn process(line: &str) -> Option<Value> {
    let mut cols = line.split_ascii_whitespace();
    let pid = cols.next()?.parse::<u32>().ok()?;
    let cpu = number(cols.next()?).unwrap_or_default();
    let rss = cols.next()?.parse::<u64>().unwrap_or_default();
    let mut with_start = cols.clone();
    let mut started = with_start.by_ref().take(5).collect::<Vec<_>>().join(" ");
    if valid_start(&started) {
        cols = with_start;
    } else {
        // Other ps variants can lack lstart. Keep those rows read-only.
        started.clear();
    }
    let name = cols.collect::<Vec<_>>().join(" ");
    (!name.is_empty()).then(|| {
        json!({
            "pid":pid,"cpu":cpu,"rss":rss,"started":started,"name":name
        })
    })
}

// argv can contain credentials, URLs, inline programs and opaque positional
// secrets. Expose only a recognizable script or module for common launchers.
// Neither the raw command line nor command stderr belongs in the webview.
fn summary(command: &str) -> String {
    let mut args = command.split_ascii_whitespace().peekable();
    let Some(executable) = args.next() else {
        return String::new();
    };
    if executable.contains(['=', '@', ':']) || executable.chars().any(char::is_control) {
        return "…".into();
    }
    let mut label = executable.to_owned();
    let launcher = executable
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim_start_matches('-');
    let python = launcher
        .strip_prefix("python")
        .is_some_and(|v| v.bytes().all(|b| b.is_ascii_digit() || b == b'.'));
    let mut module = false;
    if python {
        while matches!(args.peek(), Some(&"-u" | &"-B" | &"-O" | &"-I")) {
            label.push(' ');
            label.push_str(args.next().unwrap());
        }
        module = args.peek() == Some(&"-m");
    }
    let jar = launcher == "java" && args.peek() == Some(&"-jar");
    if module || jar {
        label.push(' ');
        label.push_str(args.next().unwrap());
    }
    if let Some(&target) = args.peek() {
        let plain = target.len() <= 512
            && !target.starts_with('-')
            && target
                .chars()
                .all(|c| c.is_alphanumeric() || "_-./".contains(c));
        let known = if module {
            !target.contains('/')
        } else if jar {
            target.ends_with(".jar")
        } else if python {
            target.ends_with(".py") || target.ends_with(".pyz")
        } else {
            match launcher {
                "node" | "nodejs" | "bun" | "deno" => {
                    matches!(target.rsplit('.').next(), Some("js" | "mjs" | "cjs" | "ts"))
                }
                "bash" | "zsh" | "sh" | "dash" => target.ends_with(".sh"),
                "ruby" => target.ends_with(".rb"),
                "php" => target.ends_with(".php"),
                "perl" => target.ends_with(".pl"),
                "dotnet" => target.ends_with(".dll"),
                _ => false,
            }
        };
        if plain && known {
            label.push(' ');
            label.push_str(target);
            args.next();
        }
    }
    if args.next().is_some() {
        label.push_str(" …");
    }
    label
}

pub(super) fn processes(session: &Session) -> Result<Value> {
    let out = ssh::exec(session, PROCESSES).map_err(|e| {
        if ssh::retryable(&e) {
            e
        } else {
            anyhow::anyhow!("This server could not list processes.")
        }
    })?;
    let rows: Vec<_> = out
        .lines()
        .take(100)
        .filter_map(process)
        .map(|mut row| {
            row["name"] = json!(summary(row["name"].as_str().unwrap_or_default()));
            row
        })
        .collect();
    ensure!(!rows.is_empty(), "This server could not list processes.");
    Ok(Value::Array(rows))
}

fn display_id(id: &str) -> bool {
    (12..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(super) fn valid_container(id: &str) -> bool {
    // A short ID is for display only. Commands require exact identities.
    id.len() == 64 && display_id(id)
}

pub(super) fn containers(list: &str) -> Vec<Value> {
    let mut seen = HashSet::new();
    list.lines()
        .filter_map(|line| {
            let mut cols = line.split('\t');
            let id = cols.next()?;
            let name = cols.next()?;
            let image = cols.next()?;
            let state = cols.next()?;
            let status = cols.next()?;
            if !display_id(id) || !seen.insert(id) {
                return None;
            }
            let mut row =
                json!({"id":id, "name":name, "image":image, "state":state, "status":status});
            for key in ["project", "service"] {
                if let Some(value) = cols.next().filter(|s| {
                    !s.is_empty()
                        && s.len() <= 128
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                }) {
                    row[key] = json!(value);
                }
            }
            Some(row)
        })
        .collect()
}

pub(super) fn add_stats(containers: &mut [Value], stats: &str) {
    // Match a short ID only if its prefix is unique on *both* sides.
    let mut by_id = HashMap::new();
    let mut prefixes = HashMap::new();
    for (i, c) in containers.iter().enumerate() {
        let id = c["id"].as_str().unwrap();
        by_id.insert(id.to_owned(), i);
        prefixes
            .entry(id[..12].to_owned())
            .and_modify(|value| *value = None)
            .or_insert(Some(i));
    }
    let mut pending = HashMap::new();
    for line in stats.lines() {
        let mut fields = line.split('\t');
        let (Some(id), Some(cpu), Some(memory), Some(block), Some(network), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        if !display_id(id) {
            continue;
        }
        let index = if valid_container(id) {
            by_id.get(id).copied()
        } else {
            None
        }
        .or_else(|| prefixes.get(&id[..12]).copied().flatten());
        let Some(index) = index else { continue };
        let full = containers[index]["id"].as_str().unwrap();
        if id.starts_with(full) || full.starts_with(id) {
            pending
                .entry(index)
                .and_modify(|v| *v = None)
                .or_insert(Some([cpu, memory, block, network]));
        }
    }
    for (i, values) in pending {
        if let Some([cpu, memory, block, network]) = values {
            let c = &mut containers[i];
            c["cpu"] = json!(cpu);
            c["memory"] = json!(memory);
            c["block"] = json!(block);
            c["network"] = json!(network);
        }
    }
}

const DOCKER_LIMIT: usize = 8 * 1024 * 1024;
const MAX_ROWS: usize = 32_768;
const NOT_INSTALLED: &str = "Docker is not installed on this server.";
const DENIED: &str = "The current user cannot access Docker.";
const LIST_FAILED: &str = "This server could not list containers.";
const LIST_LIMIT: &str = "The container list exceeds 8 MiB or 32,768 rows.";
const PARTIAL_STATS: &str = "Some container statistics are unavailable. Retrying…";
const STATS_TIMEOUT: &str = "Docker statistics timed out after 30 seconds. Retrying…";

fn limit_output(data: &[u8]) -> Result<()> {
    let count = data.iter().filter(|&&ch| ch == b'\n').count()
        + usize::from(!data.is_empty() && !data.ends_with(b"\n"));
    ensure!(data.len() <= DOCKER_LIMIT && count <= MAX_ROWS, LIST_LIMIT);
    Ok(())
}

fn docker(session: &Session, command: &str, seconds: u64) -> Result<String> {
    // The generic SSH helper has a smaller budget for arbitrary commands.
    // These two fixed formats need room for thousands of full IDs.
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let update = || -> Result<()> {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))?;
        session.set_timeout(remaining.as_millis().max(1) as u32);
        Ok(())
    };
    update()?;
    let mut channel = session.channel_session()?;
    channel.handle_extended_data(ssh2::ExtendedData::Merge)?;
    update()?;
    channel.exec(command)?;
    let mut data = Vec::new();
    let mut block = [0; 16_384];
    loop {
        update()?;
        let n = channel.read(&mut block)?;
        if n == 0 {
            break;
        }
        ensure!(n <= DOCKER_LIMIT - data.len(), LIST_LIMIT);
        data.extend_from_slice(&block[..n]);
    }
    limit_output(&data)?;
    update()?;
    channel.wait_close()?;
    let text = String::from_utf8_lossy(&data);
    if channel.exit_status()? != 0 {
        if text.trim() == NOT_INSTALLED {
            bail!(NOT_INSTALLED)
        } else if text.to_ascii_lowercase().contains("permission denied") {
            bail!(DENIED)
        } else {
            bail!(LIST_FAILED)
        }
    }
    Ok(text.into_owned())
}

// Check the exact set the user reviewed. Docker labels select rows, but only
// full, validated container IDs ever reach the command line.
pub(super) fn check_project(
    session: &Session,
    project: &str,
    service: Option<&str>,
    start: bool,
    ids: &[String],
) -> Result<()> {
    let rows = containers(&docker(session, CONTAINERS, 20)?);
    ensure!(
        same_project(&rows, project, service, start, ids),
        "The container list changed. Refresh and review the action again."
    );
    Ok(())
}

fn same_project(
    rows: &[Value],
    project: &str,
    service: Option<&str>,
    start: bool,
    ids: &[String],
) -> bool {
    let mut targets = HashSet::new();
    for row in rows {
        if row["project"] != project || service.is_some_and(|s| row["service"] != s) {
            continue;
        }
        let Some(id) = row["id"].as_str().filter(|id| valid_container(id)) else {
            return false;
        };
        let eligible = if start {
            matches!(row["state"].as_str(), Some("created" | "exited"))
        } else {
            row["state"] == "running"
        };
        if eligible {
            targets.insert(id);
        }
    }
    !ids.is_empty()
        && targets.len() == ids.len()
        && ids.iter().all(|id| targets.remove(id.as_str()))
}

#[test]
fn recheck_reviewed_project_members_and_state() {
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    let rows = vec![
        json!({"id":a,"project":"shop","service":"web","state":"running"}),
        json!({"id":b,"project":"shop","service":"db","state":"exited"}),
    ];
    let ids = std::slice::from_ref(&a);
    assert!(same_project(&rows, "shop", None, false, ids));
    assert!(same_project(&rows, "shop", Some("web"), false, ids));
    assert!(!same_project(&rows, "shop", Some("db"), false, ids));
    assert!(!same_project(&rows, "shop", None, true, ids));
    assert!(!same_project(&rows, "other", None, false, ids));
    assert!(!same_project(
        &rows,
        "shop",
        None,
        false,
        &[a.clone(), b.clone()]
    ));
    assert!(same_project(&rows, "shop", None, true, &[b]));
}

fn container_sample(
    mut run: impl FnMut(&str, u64) -> Result<String>,
) -> Result<(Value, Option<&'static str>)> {
    let listing = run(CONTAINERS, 20)?;
    let mut rows = containers(&listing);
    ensure!(listing.trim().is_empty() || !rows.is_empty(), LIST_FAILED);
    let mut warning = None;
    if rows.iter().any(|c| c["state"] == "running") {
        match run(STATS, 30) {
            Ok(stats) => {
                add_stats(&mut rows, &stats);
                if rows
                    .iter()
                    .any(|c| c["state"] == "running" && !c["cpu"].is_string())
                {
                    warning = Some(PARTIAL_STATS);
                }
            }
            Err(e) => {
                let timeout = e
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::TimedOut)
                    || e.downcast_ref::<ssh2::Error>()
                        .is_some_and(|e| e.code() == ssh2::ErrorCode::Session(-9));
                warning = Some(if timeout {
                    STATS_TIMEOUT
                } else {
                    PARTIAL_STATS
                });
            }
        }
    }
    Ok((Value::Array(rows), warning))
}

#[cfg(test)]
pub(crate) fn check_slow_stats(login: &ssh::Login) -> Result<()> {
    // Run the same channel and deadline code without requiring a Docker daemon.
    let connection = super::transport::Pool::default().connection(login, None)?;
    let original = connection.run(|s| Ok(s.timeout()))?;
    let sample = |slow| {
        connection.run(|s| {
            container_sample(|query, seconds| {
                let command = if query == CONTAINERS {
                    "printf '0123456789ab\\tworker\\timage\\trunning\\tUp 1 minute\\n'"
                } else if slow {
                    assert_eq!(seconds, 30);
                    "sleep 33"
                } else {
                    "printf '0123456789ab\\t4%%\\t1MiB\\t0B\\t0B\\n'"
                };
                docker(s, command, seconds)
            })
        })
    };
    let start = Instant::now();
    let (rows, warning) = sample(true)?;
    assert!((29..38).contains(&start.elapsed().as_secs()));
    assert_eq!(warning, Some(STATS_TIMEOUT));
    assert_eq!(rows[0]["state"], "running");
    assert!(rows[0]["cpu"].is_null());
    assert_eq!(connection.run(|s| Ok(s.timeout()))?, original);
    let (rows, warning) = sample(false)?;
    assert_eq!(warning, None);
    assert_eq!(rows[0]["cpu"], "4%");
    Ok(())
}

pub(super) fn watch(
    connection: &MonitorConnection,
    view: View,
    source: Value,
    delay: Duration,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
    mut validate: impl FnMut() -> Result<()>,
) -> Result<()> {
    while !session::stopped(rx) {
        let result = connection
            .run(|ssh| {
                validate()?;
                if session::stopped(rx) {
                    return Ok(None);
                }
                let query = match view {
                    View::Processes => processes(ssh).map(|v| (v, None)),
                    View::Containers => {
                        container_sample(|command, seconds| docker(ssh, command, seconds))
                    }
                    View::Overview => unreachable!(),
                };
                let message = match query {
                    Ok((reading, warning)) => {
                        json!({"source":source,"reading":reading,"warning":warning})
                    }
                    Err(e) if ssh::retryable(&e) => return Err(e),
                    Err(e) => {
                        // Report only known messages. Access or installation can
                        // change during this session, so keep the poller alive.
                        let error = match e.to_string().as_str() {
                            NOT_INSTALLED => NOT_INSTALLED,
                            DENIED => DENIED,
                            LIST_LIMIT => LIST_LIMIT,
                            _ if matches!(view, View::Processes) => {
                                "This server could not list processes."
                            }
                            _ => LIST_FAILED,
                        };
                        json!({"source":source,"queryError":error})
                    }
                };
                Ok(Some(message))
            })
            .inspect_err(|e| {
                if ssh::retryable(e) {
                    let _ = events.send(Event::Status("network-error".into()));
                }
            })?;
        let Some(sample) = result else { break };
        if session::stopped(rx) {
            break;
        }
        validate()?;
        events.send(Event::Status(sample.to_string()))?;
        if !matches!(rx.recv_timeout(delay), Err(RecvTimeoutError::Timeout)) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_summaries_keep_scripts_and_hide_arbitrary_arguments() {
        for (command, expected) in [
            (
                "/bin/python3 -u /srv/report.py --option sample",
                "/bin/python3 -u /srv/report.py …",
            ),
            ("python3.12 -m worker.jobs", "python3.12 -m worker.jobs"),
            ("node worker.js", "node worker.js"),
            ("java -jar api.jar arg", "java -jar api.jar …"),
            ("sh -c 'inline code'", "sh …"),
            ("tool unknown-positional-value", "tool …"),
            ("python3 --option private.py", "python3 …"),
            ("python3 file.py?query=value", "python3 …"),
            ("example://name@host/", "…"),
        ] {
            assert_eq!(summary(command), expected);
        }
    }

    #[test]
    fn portable_ps_rows_keep_pid_zero_and_missing_start_times_read_only() {
        let row = process("0 n/a n/a kernel_task").unwrap();
        assert_eq!(row["pid"], 0);
        assert_eq!(row["cpu"], 0.);
        assert_eq!(row["rss"], 0);
        assert_eq!(row["started"], "");
        assert_eq!(row["name"], "kernel_task");
        let row = process("145 1.2 500 python3 -m worker.jobs").unwrap();
        assert_eq!(row["started"], "");
        assert_eq!(row["name"], "python3 -m worker.jobs");
        assert!(process("pid cpu rss name").is_none());
        assert!(process("42 13 1234").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn process_query_falls_back_when_ps_lacks_lstart_and_cpu_sort() {
        let stub = r#"
        uname() { echo BSD; }
        ps() {
            case "$*" in
            *--sort*) return 2 ;;
            *) printf '20 1.2 300 worker\n21 20.5 301 busy\n' ;;
            esac
        }
        "#;
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("{stub}\n{PROCESSES}")])
            .output()
            .unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(text, "21 20.5 301 busy\n20 1.2 300 worker\n");
    }

    #[test]
    fn short_ids_can_display_stats_but_never_identify_control_targets() {
        let prefix = "123456789abc";
        let id = format!("{prefix}{}", "a".repeat(52));
        let other = format!("{prefix}{}", "b".repeat(52));
        let row = |id: &str| format!("{id}\tapp\timage\trunning\tUp\n");
        let stats = |id: &str| format!("{id}\t15%\t1 / 2\t0 / 0\t0 / 0\n");
        for (list, sample) in [(prefix, id.as_str()), (id.as_str(), prefix)] {
            let mut values = containers(&row(list));
            add_stats(&mut values, &stats(sample));
            assert_eq!(values[0]["cpu"], "15%");
            assert_eq!(values[0]["id"], list);
        }
        assert!(!valid_container(prefix));
        let mut values = containers(&(row(&id) + &row(&other)));
        add_stats(&mut values, &stats(prefix));
        assert!(values.iter().all(|v| v["cpu"].is_null()));
        let mut values = containers(&row(prefix));
        add_stats(&mut values, &(stats(&id) + &stats(&other)));
        assert!(values[0]["cpu"].is_null());
    }

    #[test]
    fn docker_budgets_allow_large_lists_and_report_slow_stats_separately() {
        let listing = (0..6000)
            .map(|id| format!("{id:064x}\tapp\timage\trunning\tUp 3 hours\n"))
            .collect::<String>();
        assert!(listing.len() > 512 * 1024);
        limit_output(listing.as_bytes()).unwrap();
        assert!(limit_output(&vec![0; DOCKER_LIMIT + 1]).is_err());
        assert!(limit_output(&vec![b'\n'; MAX_ROWS + 1]).is_err());
        let (rows, warning) = container_sample(|command, seconds| {
            if command == CONTAINERS {
                assert_eq!(seconds, 20);
                Ok(listing.clone())
            } else {
                assert_eq!(command, STATS);
                assert_eq!(seconds, 30);
                Err(io::Error::from(io::ErrorKind::TimedOut).into())
            }
        })
        .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 6000);
        assert_eq!(warning, Some(STATS_TIMEOUT));
        assert!(container_sample(|_, _| bail!(DENIED)).is_err());
        let (rows, warning) = container_sample(|_, _| Ok(String::new())).unwrap();
        assert_eq!(rows, json!([]));
        assert_eq!(warning, None);
    }
}
