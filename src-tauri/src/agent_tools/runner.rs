//! Commands run on fresh, verified SSH connections. There is no local shell
//! fallback and no password prompt, including when sudo is requested.
use super::{field, Active};
use crate::{
    agent::scrub,
    store::{Host, Vault},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use ssh2::{ErrorCode, ExtendedData, Session};
use std::{
    io::{self, Read},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub(super) struct Command {
    pub(super) code: String,
    pub(super) sudo: bool,
    pub(super) timeout: u64,
    pub(super) concurrency: usize,
}

impl Command {
    pub(super) fn new(args: &Value, snippet: Option<&str>) -> Result<Self> {
        let code = snippet.unwrap_or_else(|| field(args, "command"));
        ensure!(
            !code.trim().is_empty() && code.len() <= 65536 && crate::agent::readable(code),
            "Invalid command"
        );
        Ok(Self {
            code: code.into(),
            sudo: args["sudo"] == true,
            timeout: args["timeout"].as_u64().unwrap_or(300),
            concurrency: args["concurrency"].as_u64().unwrap_or(8) as usize,
        })
    }

    pub(super) fn detail(&self) -> String {
        let sudo = if self.sudo { "sudo -n " } else { "" };
        format!("{sudo}sh -c '{}'", self.code.replace('\'', "'\\''"))
    }
}

// Dispatch another server each time a worker becomes free. Preserve request
// order even when a slow server finishes after the rest of the fleet.
pub(super) fn parallel<T: Sync>(
    items: &[T],
    limit: usize,
    operation: impl Fn(&T) -> Value + Sync,
) -> Result<Vec<Value>> {
    let next = AtomicUsize::new(0);
    let (tx, rx) = mpsc::channel();
    let work = || loop {
        let i = next.fetch_add(1, Ordering::Relaxed);
        let Some(item) = items.get(i) else {
            break;
        };
        if tx.send((i, operation(item))).is_err() {
            break;
        }
    };
    thread::scope(|scope| {
        // The calling thread is already a blocking worker. If the operating
        // system cannot create another thread, finish every accepted job
        // with fewer workers and still report its individual outcome.
        for _ in 1..items.len().min(limit.clamp(1, 32)) {
            if thread::Builder::new().spawn_scoped(scope, work).is_err() {
                break;
            }
        }
        work();
    });
    drop(tx);
    let mut values = vec![Value::Null; items.len()];
    let mut received = 0;
    for (i, value) in rx {
        values[i] = value;
        received += 1;
    }
    ensure!(received == items.len(), "Incomplete execution");
    Ok(values)
}

struct Tail {
    bytes: Vec<u8>,
    limit: usize,
    truncated: bool,
    sensitive: bool,
}

impl Tail {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            truncated: false,
            sensitive: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        const MARKER: &[u8] = b"PRIVATE KEY-----";
        let start = self.bytes.len().saturating_sub(MARKER.len() - 1);
        self.bytes.extend_from_slice(bytes);
        if self.bytes[start..]
            .windows(MARKER.len())
            .any(|s| s == MARKER)
        {
            self.sensitive = true;
        }
        // Drain in batches. Retain overlap until redaction so credentials
        // crossing the truncation point are removed as a whole.
        let keep = self.limit + 1024 * 1024;
        if self.bytes.len() > keep + 65536 {
            self.bytes.drain(..self.bytes.len() - keep);
            self.truncated = true;
        }
    }

    fn finish(self, vault: &Vault) -> (String, bool) {
        let truncated = self.truncated || self.bytes.len() > self.limit;
        if self.sensitive {
            return ("[redacted]".into(), truncated);
        }
        let clean = scrub(vault, String::from_utf8_lossy(&self.bytes).into_owned());
        let mut start = clean.len().saturating_sub(self.limit);
        while !clean.is_char_boundary(start) {
            start += 1;
        }
        (clean[start..].to_string(), truncated || start > 0)
    }
}

fn remaining(session: &Session, deadline: Instant) -> Result<()> {
    let left = deadline
        .checked_duration_since(Instant::now())
        .context("Timed out")?;
    session.set_timeout(left.as_millis().clamp(1, u32::MAX.into()) as u32);
    Ok(())
}

fn execute(
    session: &Session,
    script: &str,
    deadline: Instant,
    tail: &mut Tail,
    active: &Active<'_>,
) -> Result<i32> {
    remaining(session, deadline)?;
    let mut channel = session.channel_session()?;
    channel.handle_extended_data(ExtendedData::Merge)?;
    remaining(session, deadline)?;
    ensure!(active(), "Cancelled");
    channel.exec(script)?;
    remaining(session, deadline)?;
    channel.send_eof()?;
    // An I/O timeout alone would reset on each chunk. Poll against one
    // monotonic deadline so continuous output cannot defeat the timeout.
    session.set_blocking(false);
    let mut bytes = [0; 16384];
    let mut keepalive = Instant::now();
    loop {
        if !active() || Instant::now() >= deadline {
            let _ = channel.close();
            bail!(if Instant::now() >= deadline {
                "Timed out"
            } else {
                "Cancelled"
            });
        }
        if keepalive.elapsed() >= Duration::from_secs(25) {
            session.keepalive_send()?;
            keepalive = Instant::now();
        }
        match channel.read(&mut bytes) {
            Ok(0) if channel.eof() => match channel.wait_close() {
                Ok(()) => break,
                Err(e) if e.code() == ErrorCode::Session(-37) => {}
                Err(e) => return Err(e.into()),
            },
            Ok(0) => {}
            Ok(n) => {
                tail.push(&bytes[..n]);
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
        thread::sleep(Duration::from_millis(8));
    }
    if let Some(signal) = channel.exit_signal()?.exit_signal {
        bail!("Remote command terminated by signal {signal}");
    }
    Ok(channel.exit_status()?)
}

pub(super) struct Batch<'a> {
    pub(super) app: &'a tauri::AppHandle,
    pub(super) vault: &'a Vault,
    pub(super) active: &'a Active<'a>,
}

impl Batch<'_> {
    fn connect_command(&self, h: &Host, deadline: Instant) -> Result<Session> {
        ensure!((self.active)(), "Cancelled");
        // Another server may have taken minutes. Never sign in to a changed
        // destination, or keep using a key the user forgot while this waited.
        let current = crate::snapshot(self.app)?;
        let mut login = current.login(&h.id)?;
        ensure!(
            login == self.vault.login(&h.id)?,
            "Server login changed. Review the request again."
        );
        drop(current);
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(remaining >= Duration::from_millis(1), "Timed out");
        login.timeout = login.timeout.min(remaining);
        ensure!((self.active)(), "Cancelled");
        login.connect()
    }

    pub(super) fn run(&self, hosts: &[&Host], command: Command) -> Result<Value> {
        let vault = self.vault;
        let script = command.detail();
        let budget = (8_000_000 / hosts.len().max(1)).min(1_000_000);
        let results = parallel(hosts, command.concurrency, |h| {
            let start = Instant::now();
            let deadline = start + Duration::from_secs(command.timeout);
            let mut tail = Tail::new(budget);
            let result = self
                .connect_command(h, deadline)
                .and_then(|session| execute(&session, &script, deadline, &mut tail, self.active));
            let seconds = start.elapsed().as_secs_f64();
            let exit = result.as_ref().ok().copied();
            let error = result.err().map(|e| {
                if Instant::now() >= deadline {
                    format!("Timed out after {} s.", command.timeout)
                } else {
                    scrub(vault, e.to_string())
                }
            });
            let (output, truncated) = tail.finish(vault);
            json!({"host":h.name,"hostID":h.id,"ok":exit == Some(0),"exitCode":exit,
               "output":output,"truncated":truncated,"error":error,"seconds":seconds})
        })?;
        Ok(Value::Array(results))
    }
}

#[cfg(test)]
pub(crate) fn check_loopback(login: &crate::ssh::Login) {
    let invoke = |script: &str, limit: Duration, active: &Active<'_>| {
        let session = login.connect().unwrap();
        let mut tail = Tail::new(256);
        let code = execute(&session, script, Instant::now() + limit, &mut tail, active);
        (code, tail.finish(&Vault::default()).0)
    };
    let command = Command::new(
        &json!({"command":"printf 'stdout\\n'; printf 'stderr\\n' >&2; exit 7"}),
        None,
    )
    .unwrap();
    let (code, output) = invoke(&command.detail(), Duration::from_secs(5), &|| true);
    assert_eq!(code.unwrap(), 7);
    assert!(output.contains("stdout") && output.contains("stderr"));
    let (timeout, _) = invoke("sleep 2", Duration::from_millis(300), &|| true);
    assert!(timeout.is_err());
    let calls = AtomicUsize::new(0);
    let (cancel, _) = invoke("sleep 2", Duration::from_secs(5), &|| {
        calls.fetch_add(1, Ordering::Relaxed) == 0
    });
    assert!(cancel.is_err_and(|e| e.to_string() == "Cancelled"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_ordered_workers() -> Result<()> {
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let jobs = [4, 3, 2, 1];
        let returned = parallel(&jobs, 2, |n| {
            peak.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(*n));
            active.fetch_sub(1, Ordering::SeqCst);
            json!(n)
        })?;
        assert_eq!(Value::Array(returned), json!(jobs));
        assert!(peak.load(Ordering::SeqCst) <= 2);
        Ok(())
    }

    #[test]
    fn sudo_quotes_a_single_remote_argument() -> Result<()> {
        let command = Command::new(&json!({"command":"echo 'ok'\nfalse","sudo":true}), None)?;
        assert_eq!(command.detail(), "sudo -n sh -c 'echo '\\''ok'\\''\nfalse'");
        assert_eq!(command.timeout, 300);
        assert_eq!(command.concurrency, 8);
        Ok(())
    }

    #[test]
    fn truncated_unicode_and_sensitive_output() {
        let v = Vault::default();
        let mut tail = Tail::new(5);
        tail.push("long中文".as_bytes());
        assert_eq!(tail.finish(&v), ("文".into(), true));
        let mut tail = Tail::new(5);
        tail.push(b"-----BEGIN OPENSSH PRIVA");
        tail.push(b"TE KEY-----");
        tail.push(&vec![0; 2 * 1024 * 1024]);
        assert_eq!(tail.finish(&v), ("[redacted]".into(), true));
    }
}
