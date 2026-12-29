use crate::{
    blocking, message,
    session::{self, Event, Jobs},
    snapshot, ssh, Reply,
};
use anyhow::{ensure, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use ssh2::Session;
use std::{
    collections::{HashMap, HashSet},
    sync::{mpsc::RecvTimeoutError, Arc, Condvar, Mutex, Weak},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{ipc::Channel, AppHandle, Manager};

// Take both readings on the server so SSH round trips do not inflate the interval.
// Every optional tool has its own record type. Never evaluate os-release as code.
const SAMPLE: &str = r#"
export LC_ALL=C
printf 'hostname=%s\n' "$(uname -n)"
case "$(uname -s)" in
Linux)
  printf 'os=Linux\n'
  if [ -r /etc/os-release ]; then
    awk '/^PRETTY_NAME=/{sub(/^PRETTY_NAME="/,"");sub(/^PRETTY_NAME=/,"");sub(/"$/,"");print "os=" $0;exit}' /etc/os-release
  fi
  counters() {
    awk '{print "sample=" $1}' /proc/uptime
    awk '/^cpu[0-9]* / {print "ticks=" $1,$2,$3,$4,$5,$6,$7,$8,$9}' /proc/stat
    awk 'NR>2 {sub(/:/," "); print "net=" $1,$2,$10}' /proc/net/dev
  }
  counters
  sleep 1
  counters
  awk '{print "load=" $1 "\nload5=" $2 "\nload15=" $3}' /proc/loadavg
  awk '/^MemTotal:/ {print "ram=" $2}
       /^MemFree:/ {print "ramFree=" $2}
       /^(Buffers|Cached|SReclaimable):/ {c+=$2}
       /^Shmem:/ {c-=$2}
       /^SwapTotal:/ {print "swap=" $2}
       /^SwapFree:/ {print "swapFree=" $2}
       END {printf "ramCache=%.0f\n",(c>0?c:0)}' /proc/meminfo
  if [ -r /proc/net/snmp ]; then
    awk '/^Tcp:/ && $2=="RtoAlgorithm" {for(i=2;i<=NF;i++) k[$i]=i; next}
         /^Tcp:/ {for (s in k) if (s~/^(ActiveOpens|PassiveOpens|AttemptFails|OutSegs|RetransSegs)$/) print s "=" $(k[s])}' /proc/net/snmp
  fi
  ;;
Darwin)
  printf 'os=macOS %s\ncores=%s\n' "$(sw_vers -productVersion)" "$(sysctl -n hw.ncpu)"
  counters() {
    printf 'sample=%s\n' "$(date +%s)"
    netstat -ibn | awk 'NR==1 {for(i=1;i<=NF;i++) col[$i]=i-NF}
      $3~/^<Link/ && ("Ibytes" in col) && ("Obytes" in col) {print "net=" $1,$(NF+col["Ibytes"]),$(NF+col["Obytes"])}'
  }
  counters
  top -l 2 -s 1 -n 0 | awk '/CPU usage/ {gsub(/%/,""); u=$3; s=$5; i=$7}
     END {if(i!="") print "cpuUser=" u "\ncpuSystem=" s "\ncpuIdle=" i "\ncpu=" 100-i}'
  counters
  sysctl -n vm.loadavg | awk '{print "load=" $2 "\nload5=" $3 "\nload15=" $4}'
  sysctl -n kern.boottime | awk -v now="$(date +%s)" '{print "uptime=" now-$4}'
  vm_stat | awk -v total="$(sysctl -n hw.memsize)" '
    NR==1 {p=$8}
    /^Pages free/ {f=$NF}
    /^Pages (inactive|speculative)/ {c+=$NF}
    END {if(p>0)printf "ram=%.0f\nramFree=%.0f\nramCache=%.0f\n", total/1024,f*p/1024,c*p/1024}'
  sysctl -n vm.swapusage | awk '
    function kb(x) {return x*(x~/G$/?1048576:x~/M$/?1024:1)}
    /total/ {printf "swap=%.0f\nswapUsed=%.0f\n",kb($3),kb($6)}'
  ;;
*) echo "Unsupported server OS"; exit 1 ;;
esac
df -Pk 2>/dev/null | awk 'NR>1 && $1!~/^(tmpfs|devtmpfs|devfs|shm|map|\/dev\/loop[0-9]+)$/ {print "disk=" $0}'
if command -v nvidia-smi >/dev/null 2>&1; then
  nvidia-smi --query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,fan.speed --format=csv,noheader,nounits 2>/dev/null | awk '{print "gpu=" $0}'
fi
"#;

fn number(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite() && *x >= 0.0 && *x <= u64::MAX as f64)
}

fn cpu_usage(before: &[u64; 8], after: &[u64; 8]) -> Option<[f64; 8]> {
    let mut delta = [0.; 8];
    for (i, n) in delta.iter_mut().enumerate() {
        *n = after[i].saturating_sub(before[i]) as f64;
    }
    let total: f64 = delta.iter().sum();
    (total > 0.).then(|| delta.map(|n| n * 100. / total))
}

fn physical(name: &str) -> bool {
    // Counting both ends of a bridge or tunnel would duplicate host traffic.
    ![
        "lo", "docker", "veth", "br-", "virbr", "vmnet", "tun", "tap", "wg", "utun", "gif", "stf",
        "anpi", "awdl", "llw", "bridge", "cni", "flannel", "cali", "kube",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

fn human_size(kib: u64) -> String {
    let mut n = kib as f64;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB"] {
        if n < 1024. || unit == "PiB" {
            return format!("{n:.1} {unit}");
        }
        n /= 1024.;
    }
    unreachable!()
}

fn disk(line: &str) -> Option<Value> {
    // Both filesystem labels and mount points can contain spaces.
    let (left, mount) = line.split_once('%')?;
    let mount = mount.trim_start();
    if !mount.starts_with('/') || mount.starts_with("/System/Volumes/") {
        return None;
    }
    let mut columns = left.split_ascii_whitespace().rev();
    let percent = columns.next()?.parse::<u32>().ok()?;
    let _available = columns.next()?.parse::<i64>().ok()?;
    let used = columns.next()?.parse::<u64>().ok()?;
    let size = columns.next()?.parse::<u64>().ok()?;
    (size > 0).then(|| {
        json!({
            "mount":mount,"usedPercent":percent,"usedKiB":used,"sizeKiB":size,
            "used":human_size(used),"size":human_size(size)
        })
    })
}

fn gpu(line: &str) -> Option<Value> {
    let mut cols = line.rsplitn(6, ',');
    let fan = number(cols.next()?);
    let temperature = number(cols.next()?);
    let total = number(cols.next()?);
    let used = number(cols.next()?);
    let utilization = number(cols.next()?);
    let name = cols.next()?.trim().trim_matches('"');
    (!name.is_empty() && (total.is_some() || utilization.is_some())).then(|| {
        json!({
            "name":name, "utilization":utilization, "memoryUsed":used, "memoryTotal":total,
            "temperature":temperature, "fan":fan
        })
    })
}

fn parse_metrics(output: &str) -> Result<Value> {
    let mut data = json!({});
    let (mut disks, mut gpus, mut cores, mut interfaces) = (vec![], vec![], vec![], vec![]);
    let mut ticks = HashMap::new();
    let mut counters = HashMap::new();
    let (mut first, mut second) = (None, None);
    let (mut rx, mut tx, mut down, mut up) = (0u64, 0u64, 0., 0.);
    let mut has_rates = false;
    for (key, text) in output.lines().filter_map(|line| line.split_once('=')) {
        match key {
            "hostname" | "os" if !text.is_empty() => data[key] = json!(text),
            "cpuUser" | "cpuSystem" | "cpuIdle" | "cpu" | "cores" | "uptime" | "load" | "load5"
            | "load15" | "ram" | "ramFree" | "ramCache" | "swap" | "swapFree" | "swapUsed"
            | "ActiveOpens" | "PassiveOpens" | "AttemptFails" | "OutSegs" | "RetransSegs" => {
                if let Some(n) = number(text) {
                    data[key] = json!(n);
                }
            }
            "sample" if first.is_none() => first = number(text),
            "sample" => second = number(text),
            "ticks" => {
                let mut cols = text.split_ascii_whitespace();
                let Some(name) = cols.next() else { continue };
                let mut now = [0u64; 8];
                let mut valid = true;
                for n in &mut now {
                    if let Some(value) = cols.next().and_then(|v| v.parse().ok()) {
                        *n = value;
                    } else {
                        valid = false;
                        break;
                    }
                }
                if !valid {
                    continue;
                }
                if second.is_none() {
                    ticks.insert(name, now);
                    continue;
                }
                let Some(parts) = ticks.get(name).and_then(|prev| cpu_usage(prev, &now)) else {
                    continue;
                };
                let used = (100. - parts[3] - parts[4]).clamp(0., 100.);
                if name == "cpu" {
                    data["cpu"] = json!(used);
                    for (k, value) in [
                        "cpuUser",
                        "cpuNice",
                        "cpuSystem",
                        "cpuIdle",
                        "cpuWait",
                        "cpuIrq",
                        "cpuSoftIrq",
                        "cpuSteal",
                    ]
                    .into_iter()
                    .zip(parts)
                    {
                        data[k] = json!(value);
                    }
                } else if let Some(id) =
                    name.strip_prefix("cpu").and_then(|n| n.parse::<u32>().ok())
                {
                    cores.push(json!({"id":id, "usage":used}));
                }
            }
            "net" => {
                let mut cols = text.split_ascii_whitespace();
                let (Some(name), Some(received), Some(sent)) = (
                    cols.next(),
                    cols.next().and_then(|s| s.parse::<u64>().ok()),
                    cols.next().and_then(|s| s.parse::<u64>().ok()),
                ) else {
                    continue;
                };
                let (Some(start), Some(end)) = (first, second) else {
                    counters.insert(name, (received, sent));
                    continue;
                };
                let rates = counters
                    .get(name)
                    .filter(|_| end > start)
                    .map(|(old_rx, old_tx)| {
                        (
                            received.saturating_sub(*old_rx) as f64 / (end - start),
                            sent.saturating_sub(*old_tx) as f64 / (end - start),
                        )
                    });
                if physical(name) {
                    rx = rx.saturating_add(received);
                    tx = tx.saturating_add(sent);
                    if let Some((r, t)) = rates {
                        has_rates = true;
                        down += r;
                        up += t;
                    }
                }
                interfaces.push(json!({
                    "name":name,"rx":received,"tx":sent,
                    "down":rates.map(|v|v.0),"up":rates.map(|v|v.1)
                }));
            }
            "disk" => {
                if let Some(row) = disk(text) {
                    if row["mount"] == "/" {
                        data["capacity"] = row["sizeKiB"].clone();
                        data["disk"] = row["usedPercent"].clone();
                    }
                    disks.push(row);
                }
            }
            "gpu" => gpus.extend(gpu(text)),
            _ => {}
        }
    }
    if !ticks.is_empty() {
        data["uptime"] = json!(second);
        data["cores"] = json!(ticks.keys().filter(|k| **k != "cpu").count());
    }
    if let (Some(total), Some(free), Some(cache)) = (
        data["ram"].as_f64(),
        data["ramFree"].as_f64(),
        data["ramCache"].as_f64(),
    ) {
        if total > 0. {
            let used = (total - free - cache).max(0.);
            data["ramUsed"] = json!(used);
            data["memory"] = json!(100. * used / total);
            data["cache"] = json!(100. * cache / total);
        }
    }
    if let (Some(total), Some(free)) = (data["swap"].as_f64(), data["swapFree"].as_f64()) {
        data["swapUsed"] = json!((total - free).max(0.));
    }
    if let (Some(sent), Some(resent)) = (data["OutSegs"].as_f64(), data["RetransSegs"].as_f64()) {
        if sent > 0. {
            data["tcpRetrans"] = json!(100. * resent / sent);
        }
    }
    if !interfaces.is_empty() {
        data["rx"] = json!(rx);
        data["tx"] = json!(tx);
    }
    if has_rates {
        data["networkDownBytesPerSecond"] = json!(down);
        data["networkUpBytesPerSecond"] = json!(up);
    }
    ensure!(
        data["cpu"].is_number() || data["memory"].is_number() || !disks.is_empty(),
        "No monitoring data returned"
    );
    data["disks"] = Value::Array(disks);
    data["interfaces"] = Value::Array(interfaces);
    data["gpus"] = Value::Array(gpus);
    data["coreUsage"] = Value::Array(cores);
    Ok(data)
}

pub fn metrics(session: &Session) -> Result<Value> {
    parse_metrics(&ssh::exec(session, SAMPLE)?)
}

// Each entry belongs to one verified transport. The registry holds only weak
// references, so a closed stream can never supply a future agent request.
#[derive(Default)]
pub(crate) struct LiveMetrics(Mutex<Vec<Weak<LiveSlot>>>);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Role {
    Monitor,
    Inspector,
    Watch,
    Lease,
}

const LEASE: Duration = Duration::from_secs(60);
const FIRST_SAMPLE: Duration = Duration::from_secs(6);

struct LiveSlot {
    host_id: String,
    identity: [u8; 32],
    role: Role,
    period: Duration,
    state: Mutex<LiveState>,
    changed: Condvar,
}

struct LiveState {
    active: bool,
    readers: usize,
    expires: Instant,
    sample: Option<(Instant, u64, Value)>,
}

impl LiveSlot {
    fn valid(&self, state: &LiveState, now: Instant) -> bool {
        state.active && (self.role != Role::Lease || now < state.expires)
    }

    fn matches(&self, login: &ssh::Login, background: bool) -> bool {
        (background || self.role == Role::Monitor)
            && self.host_id == login.host.id
            && self.identity == login.session_identity()
            && self.valid(&self.state.lock().unwrap(), Instant::now())
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.active = false;
        state.sample = None;
        self.changed.notify_all();
    }

    fn publish(&self, reading: &Value) {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        if self.valid(&state, now) {
            let updated = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            state.sample = Some((now, updated, reading.clone()));
            self.changed.notify_all();
        }
    }

    fn recent<'a>(&self, state: &'a LiveState, now: Instant) -> Option<(&'a Value, u64)> {
        let (at, updated, sample) = state.sample.as_ref()?;
        // Allow an in-flight one-second CPU sample plus normal SSH latency.
        (now.saturating_duration_since(*at) <= self.period + Duration::from_secs(2))
            .then_some((sample, *updated))
    }

    fn requested(&self, state: &LiveState) -> bool {
        state.readers > 0 && self.recent(state, Instant::now()).is_none()
    }

    fn read(&self, active: &dyn Fn() -> bool) -> Option<(Value, u64)> {
        if !active() {
            return None;
        }
        let deadline = Instant::now() + FIRST_SAMPLE;
        let mut state = self.state.lock().ok()?;
        if !self.valid(&state, Instant::now()) {
            return None;
        }
        if self.role == Role::Lease {
            state.expires = Instant::now() + LEASE;
        }
        state.readers += 1;
        self.changed.notify_all();
        let result = loop {
            let now = Instant::now();
            if !self.valid(&state, now) || !active() {
                break None;
            }
            if let Some((sample, updated)) = self.recent(&state, now) {
                break Some((sample.clone(), updated));
            }
            let Some(wait) = deadline.checked_duration_since(now) else {
                break None;
            };
            state = self
                .changed
                .wait_timeout(state, wait.min(Duration::from_millis(100)))
                .ok()?
                .0;
        };
        state.readers -= 1;
        result
    }
}

// Only the worker that owns the SSH connection may issue commands. Concurrent
// requests share one pending reading, including during the initial handshake.
pub(crate) struct LiveOwner(Arc<LiveSlot>);

impl Drop for LiveOwner {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl LiveOwner {
    pub(crate) fn wait_for_watch(
        &self,
        session: &Session,
        rx: &std::sync::mpsc::Receiver<session::Input>,
        delay: Duration,
    ) -> Result<bool> {
        let until = Instant::now() + delay;
        loop {
            if session::stopped(rx) {
                return Ok(false);
            }
            let state = self.0.state.lock().unwrap();
            if !state.active {
                return Ok(false);
            }
            if self.0.requested(&state) {
                drop(state);
                let reading = metrics(session)?;
                if session::stopped(rx) {
                    return Ok(false);
                }
                self.0.publish(&reading);
                continue;
            }
            let Some(wait) = until.checked_duration_since(Instant::now()) else {
                return Ok(true);
            };
            // The stop channel and metric requests have different producers.
            // Bound stop latency even when the user's interval is a minute.
            drop(
                self.0
                    .changed
                    .wait_timeout(state, wait.min(Duration::from_millis(250)))
                    .unwrap(),
            );
        }
    }

    fn lease(self, app: AppHandle) -> Result<()> {
        let mut session = None;
        loop {
            let mut state = self.0.state.lock().unwrap();
            while self.0.valid(&state, Instant::now()) && !self.0.requested(&state) {
                let delay = state.expires.saturating_duration_since(Instant::now());
                state = self.0.changed.wait_timeout(state, delay).unwrap().0;
            }
            if !self.0.valid(&state, Instant::now()) {
                return Ok(());
            }
            drop(state);
            let vault = snapshot(&app)?;
            let current = vault.login(&self.0.host_id)?;
            if !monitor_enabled(&vault) || !self.0.matches(&current, true) {
                return Ok(());
            }
            drop(vault);
            if !self.0.requested(&self.0.state.lock().unwrap()) {
                continue;
            }
            if session.is_none() {
                session = Some(current.connect()?);
            }
            drop(current);
            {
                let state = self.0.state.lock().unwrap();
                if !self.0.valid(&state, Instant::now()) {
                    return Ok(());
                }
                if !self.0.requested(&state) {
                    continue;
                }
            }
            let reading = metrics(session.as_ref().unwrap())?;
            self.0.publish(&reading);
        }
    }
}

impl LiveMetrics {
    fn add(
        slots: &mut Vec<Weak<LiveSlot>>,
        login: &ssh::Login,
        role: Role,
        period: Duration,
    ) -> Result<LiveOwner> {
        ensure!(
            login.pin.as_ref().is_some_and(|s| !s.is_empty()),
            "Verify the host key first"
        );
        slots.retain(|item| {
            let Some(slot) = item.upgrade() else {
                return false;
            };
            if slot.host_id == login.host.id && (slot.role == role || slot.role == Role::Lease) {
                slot.close();
                return false;
            }
            true
        });
        let slot = Arc::new(LiveSlot {
            host_id: login.host.id.clone(),
            identity: login.session_identity(),
            role,
            period,
            state: Mutex::new(LiveState {
                active: true,
                readers: 0,
                expires: Instant::now() + LEASE,
                sample: None,
            }),
            changed: Condvar::new(),
        });
        slots.push(Arc::downgrade(&slot));
        Ok(LiveOwner(slot))
    }

    fn register(&self, login: &ssh::Login, role: Role, period: Duration) -> Result<LiveOwner> {
        Self::add(&mut self.0.lock().unwrap(), login, role, period)
    }

    pub(crate) fn watch(&self, login: &ssh::Login, period: Duration) -> Result<LiveOwner> {
        self.register(login, Role::Watch, period)
    }

    fn select(
        &self,
        login: &ssh::Login,
        background: bool,
        period: Duration,
    ) -> Option<(Arc<LiveSlot>, Option<LiveOwner>)> {
        let mut slots = self.0.lock().ok()?;
        if let Some(slot) = slots
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|s| {
                (s.role != Role::Lease || s.period == period) && s.matches(login, background)
            })
            .min_by_key(|s| s.role)
        {
            return Some((slot, None));
        }
        if !background {
            return None;
        }
        let owner = Self::add(&mut slots, login, Role::Lease, period).ok()?;
        Some((owner.0.clone(), Some(owner)))
    }

    fn retain(&self, keep: impl Fn(&LiveSlot) -> bool) {
        self.0.lock().unwrap().retain(|item| {
            let Some(slot) = item.upgrade() else {
                return false;
            };
            if keep(&slot) {
                return true;
            }
            slot.close();
            false
        });
    }

    pub(crate) fn close(&self) {
        self.retain(|_| false)
    }

    pub(crate) fn disable_background(&self, catalog: &crate::store::Catalog) {
        // A watch can predate its tray pin. Keep its transport for the tray,
        // while LiveSlot::matches still restricts MCP to standalone monitors.
        let pinned: HashSet<_> = catalog
            .hosts
            .iter()
            .filter(|host| host.pinned)
            .map(|host| host.id.as_str())
            .collect();
        self.retain(|slot| {
            slot.role == Role::Monitor
                || (slot.role == Role::Watch && pinned.contains(slot.host_id.as_str()))
        })
    }
}

pub(crate) fn monitor_enabled(vault: &crate::store::Vault) -> bool {
    vault
        .local
        .get("preferences")
        .and_then(|p| p.get("monitor"))
        .is_none_or(|v| v == true)
}

pub(crate) fn live_metrics(
    app: &AppHandle,
    login: &ssh::Login,
    background: bool,
    active: &dyn Fn() -> bool,
) -> Option<(Value, u64)> {
    if !active() {
        return None;
    }
    let vault = snapshot(app).ok()?;
    if &vault.login(&login.host.id).ok()? != login {
        return None;
    }
    let background = background && monitor_enabled(&vault);
    let seconds = vault
        .local
        .get("preferences")
        .and_then(|p| p["interval"].as_u64())
        .filter(|v| matches!(v, 3 | 5 | 10 | 15 | 30 | 60))
        .unwrap_or(5);
    drop(vault);
    let registry = app.state::<LiveMetrics>();
    let (slot, new) = registry.select(login, background, Duration::from_secs(seconds))?;
    if let Some(owner) = new {
        let app = app.clone();
        std::thread::Builder::new()
            .name("metrics-lease".into())
            .spawn(move || {
                let _ = owner.lease(app);
            })
            .ok()?;
    }
    let reading = slot.read(active)?;
    let latest = snapshot(app).ok()?;
    if !active()
        || &latest.login(&login.host.id).ok()? != login
        || !slot.matches(login, background && monitor_enabled(&latest))
    {
        return None;
    }
    Some(reading)
}

// Process arguments can contain credentials. Only request executable names.
const PROCESSES: &str = r#"
export LC_ALL=C
case "$(uname -s)" in
Darwin) ps -Ao pid=,pcpu=,rss=,lstart=,comm= -r ;;
Linux) ps -Ao pid=,pcpu=,rss=,lstart=,comm= --sort=-pcpu ;;
*) exit 1 ;;
esac | head -100
"#;

const CONTAINERS: &str = r#"
export LC_ALL=C
if ! command -v docker >/dev/null 2>&1; then
  echo 'Docker is not installed on this server.'
  exit 1
fi
docker ps -a --no-trunc --format '{{.ID}}\t{{.Names}}\t{{.Image}}\t{{.State}}\t{{.Status}}'
"#;

const STATS: &str = r#"docker stats --no-stream --no-trunc --format '{{.ID}}\t{{.CPUPerc}}\t{{.MemUsage}}\t{{.BlockIO}}\t{{.NetIO}}'"#;

fn valid_start(start: &str) -> bool {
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

fn process(line: &str) -> Option<Value> {
    let mut cols = line.split_ascii_whitespace();
    let pid = cols.next()?.parse::<u32>().ok()?;
    let cpu = number(cols.next()?)?;
    let rss = cols.next()?.parse::<u64>().ok()?;
    let started = cols.by_ref().take(5).collect::<Vec<_>>().join(" ");
    let name = cols.collect::<Vec<_>>().join(" ");
    (pid > 0 && valid_start(&started) && !name.is_empty()).then(|| {
        json!({
            "pid":pid,"cpu":cpu,"rss":rss,"started":started,"name":name
        })
    })
}

fn valid_container(id: &str) -> bool {
    // Always target a full ID, never a display name or ambiguous short prefix.
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn containers(list: &str) -> Vec<Value> {
    list.lines()
        .filter_map(|line| {
            let mut cols = line.split('\t');
            let id = cols.next()?;
            if !valid_container(id) {
                return None;
            }
            Some(json!({"id":id, "name":cols.next()?, "image":cols.next()?,
            "state":cols.next()?, "status":cols.next()?}))
        })
        .collect()
}

fn add_stats(containers: &mut [Value], stats: &str) {
    for line in stats.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        if fields.len() != 5 || !valid_container(fields[0]) {
            continue;
        }
        if let Some(c) = containers.iter_mut().find(|c| c["id"] == fields[0]) {
            c["cpu"] = json!(fields[1]);
            c["memory"] = json!(fields[2]);
            c["block"] = json!(fields[3]);
            c["network"] = json!(fields[4]);
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    Overview,
    Processes,
    Containers,
}

fn sample(session: &Session, view: View) -> Result<Value> {
    match view {
        View::Overview => metrics(session),
        View::Processes => {
            let out = ssh::exec(session, PROCESSES)?;
            let rows: Vec<_> = out.lines().filter_map(process).collect();
            ensure!(!rows.is_empty(), "This server could not list processes.");
            Ok(Value::Array(rows))
        }
        View::Containers => {
            let listing = ssh::exec(session, CONTAINERS).map_err(|e| {
                if e.to_string()
                    .to_ascii_lowercase()
                    .contains("permission denied")
                {
                    anyhow::anyhow!("The current user cannot access Docker.")
                } else {
                    e
                }
            })?;
            let mut rows = containers(&listing);
            ensure!(
                listing.trim().is_empty() || !rows.is_empty(),
                "This server could not list containers."
            );
            if rows.iter().any(|c| c["state"] == "running") {
                if let Ok(stats) = ssh::exec(session, STATS) {
                    add_stats(&mut rows, &stats);
                }
            }
            Ok(Value::Array(rows))
        }
    }
}

#[cfg(test)]
pub(crate) fn verify_read_only(session: &Session) -> Result<()> {
    let rows = sample(session, View::Processes)
        .map_err(|_| anyhow::anyhow!("Process list unavailable"))?;
    ensure!(
        rows[0]["pid"].is_u64() && rows[0]["name"].is_string(),
        "Invalid process list"
    );
    Ok(())
}

#[tauri::command]
pub fn monitor_stream(
    app: AppHandle,
    id: String,
    host: String,
    view: View,
    dedicated: Option<bool>,
    interval: u64,
    events: Channel<Event>,
) -> Reply<()> {
    app.state::<Jobs>()
        .inner()
        .clone()
        .start(id, events, move |rx, events| {
            ensure!(
                matches!(interval, 3 | 5 | 10 | 15 | 30 | 60),
                "Invalid monitoring interval"
            );
            let login = snapshot(&app)?.login(&host)?;
            if session::stopped(rx) {
                return Ok(());
            }
            let live = if matches!(view, View::Overview) {
                let role = if dedicated.unwrap_or(false) {
                    Role::Monitor
                } else {
                    Role::Inspector
                };
                Some(app.state::<LiveMetrics>().register(
                    &login,
                    role,
                    Duration::from_secs(interval),
                )?)
            } else {
                None
            };
            let report_disconnect = |error: &anyhow::Error| {
                if ssh::retryable(error) {
                    let _ = events.send(Event::Status("network-error".into()));
                }
            };
            let (session,account) = login.connect_as(None).inspect_err(report_disconnect)?;
            let source = json!({"host":host, "address":login.host.address,
                "port":login.host.port, "username":login.host.username, "pin":login.pin, "account":account});
            drop(login);
            while !session::stopped(rx) {
                let start = Instant::now();
                let reading = sample(&session, view).inspect_err(report_disconnect)?;
                if session::stopped(rx) {
                    break;
                }
                if let Some(live) = &live {
                    live.0.publish(&reading);
                }
                events.send(Event::Status(
                    json!({"source":source,"reading":reading}).to_string(),
                ))?;
                let delay = Duration::from_secs(interval).saturating_sub(start.elapsed());
                if !matches!(rx.recv_timeout(delay), Err(RecvTimeoutError::Timeout)) {
                    break;
                }
            }
            Ok(())
        })
        .map_err(message)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    host: String,
    address: String,
    port: u16,
    username: String,
    account: String,
    pin: String,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Action {
    Terminate { pid: u32, started: String },
    Force { pid: u32, started: String },
    Start { id: String },
    Stop { id: String },
    Restart { id: String },
}

fn action_command(action: &Action) -> Result<String> {
    match action {
        Action::Terminate { pid, started } | Action::Force { pid, started } => {
            ensure!((2..=4_194_304).contains(pid), "Invalid process ID");
            ensure!(valid_start(started), "Invalid process start time");
            // The PID may have been reused while the confirmation was open.
            let signal = if matches!(action, Action::Terminate { .. }) {
                "TERM"
            } else {
                "KILL"
            };
            Ok(format!(
                r#"export LC_ALL=C
current=$(ps -p {pid} -o lstart= | awk '{{$1=$1;print}}')
if [ "$current" != '{started}' ]; then echo 'The process has changed. Refresh the list.'; exit 1; fi
kill -{signal} {pid}"#
            ))
        }
        Action::Start { id } | Action::Stop { id } | Action::Restart { id } => {
            ensure!(valid_container(id), "Invalid container ID");
            let verb = match action {
                Action::Start { .. } => "start",
                Action::Stop { .. } => "stop",
                _ => "restart",
            };
            Ok(format!("docker {verb} {id}"))
        }
    }
}

#[tauri::command]
pub async fn monitor_action(
    app: AppHandle,
    source: Source,
    action: Action,
    confirmed: bool,
) -> Reply<()> {
    blocking(move || {
        ensure!(confirmed, "Confirm the action first.");
        let command = action_command(&action)?;
        let login = snapshot(&app)?.login(&source.host)?;
        ensure!(
            login.host.address == source.address
                && login.host.port == source.port
                && login.host.username == source.username
                && login.pin.as_deref() == Some(&source.pin),
            "The server has changed. Refresh the list."
        );
        let (session, _) = login.connect_as(Some(&source.account))?;
        // Docker's graceful shutdown can take longer than a normal read.
        session.set_timeout(60_000);
        ssh::exec(&session, &command)?;
        Ok(())
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Shell,
    Logs,
}

fn container_command(id: &str, mode: Mode) -> Result<String> {
    ensure!(valid_container(id), "Invalid container ID");
    Ok(match mode {
        Mode::Logs => format!("docker logs --follow --tail 200 {id}"),
        Mode::Shell => format!(
            "docker exec -it {id} sh -c 'command -v bash >/dev/null && exec bash || exec sh'"
        ),
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn monitor_shell(
    app: AppHandle,
    id: String,
    host: String,
    container: String,
    expected: crate::ssh::Expected,
    mode: Mode,
    cols: u16,
    rows: u16,
    events: Channel<Event>,
) -> Reply<()> {
    let command = container_command(&container, mode).map_err(message)?;
    app.state::<Jobs>()
        .inner()
        .clone()
        .start(id, events, move |rx, events| {
            let login = expected.bind(snapshot(&app)?.login(&host)?)?;
            session::remote_exec(login, command, cols, rows, rx, events)
        })
        .map_err(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login() -> ssh::Login {
        let host = crate::store::Host {
            id: "monitor".into(),
            address: "monitor.invalid".into(),
            port: 22,
            username: "test".into(),
            auth: crate::store::Auth::None,
            ..Default::default()
        };
        let mut vault = crate::store::Vault::default();
        vault
            .catalog
            .known
            .insert(host.endpoint(), "test-pin".into());
        vault.catalog.hosts.push(host);
        vault.login("monitor").unwrap()
    }

    #[test]
    fn cached_samples_are_bound_to_current_host_route_user_and_pin() {
        let store = LiveMetrics::default();
        let login = login();
        let period = Duration::from_secs(3);
        let monitor = store.register(&login, Role::Monitor, period).unwrap();
        monitor.0.publish(&json!({"cpu":21}));
        let fetch = |who: &ssh::Login| {
            store
                .select(who, false, period)
                .and_then(|(slot, _)| slot.read(&|| true))
        };
        let (sample, stamp) = fetch(&login).unwrap();
        assert_eq!(sample["cpu"], 21);
        assert_ne!(stamp, 0);
        let mut changed = login.clone();
        changed.host.last_used = 1;
        assert_eq!(fetch(&changed).unwrap().1, stamp);
        for change in 0..9 {
            let mut other = login.clone();
            match change {
                0 => other.host.id.push('2'),
                1 => other.host.address.push('2'),
                2 => other.host.port = 2222,
                3 => other.host.username.push('2'),
                4 => other.pin = None,
                5 => other.pin = Some("changed".into()),
                6 => other.host.proxy = "different".into(),
                7 => other.secret.value = uuid::Uuid::new_v4().to_string(),
                _ => other.secret.passphrase = uuid::Uuid::new_v4().to_string(),
            }
            assert!(fetch(&other).is_none());
        }
        let prior = monitor.0.clone();
        drop(monitor);
        assert!(prior.read(&|| true).is_none());
        assert!(fetch(&login).is_none());
    }

    #[test]
    fn automatic_account_changes_do_not_inherit_a_reading() {
        let host = crate::store::Host {
            auth: crate::store::Auth::Auto,
            username: String::new(),
            ..login().host
        };
        let mut vault = crate::store::Vault::default();
        ssh::permit_auto(&mut vault, &host).unwrap();
        vault
            .catalog
            .known
            .insert(host.endpoint(), "synthetic".into());
        vault.catalog.hosts.push(host);
        let identity = crate::store::Identity {
            id: "fixture".into(),
            username: "first".into(),
            auth: crate::store::Auth::Agent,
            automatic: true,
            ..Default::default()
        };
        vault.catalog.identities.push(identity);
        let login = vault.login("monitor").unwrap();
        let cache = LiveMetrics::default();
        let period = Duration::from_secs(3);
        let source = cache.register(&login, Role::Monitor, period).unwrap();
        source.0.publish(&json!({"cpu":76}));
        assert!(cache.select(&login, false, period).is_some());
        vault.catalog.identities[0].username = "second".into();
        let updated = vault.login("monitor").unwrap();
        assert!(cache.select(&updated, false, period).is_none());
    }

    #[test]
    fn cancelled_waiters_do_not_trigger_an_idle_watch() {
        let cache = LiveMetrics::default();
        let login = login();
        let owner = cache.watch(&login, Duration::from_secs(5)).unwrap();
        let calls = std::cell::Cell::new(0);
        let result = owner.0.read(&|| {
            calls.set(calls.get() + 1);
            calls.get() <= 1
        });
        assert!(result.is_none());
        let state = owner.0.state.lock().unwrap();
        assert!(!owner.0.requested(&state));
        assert_eq!(state.readers, 0);
    }

    #[test]
    fn live_status_off_allows_only_an_independent_monitor() {
        let store = LiveMetrics::default();
        let login = login();
        let period = Duration::from_secs(3);
        assert!(store.select(&login, false, period).is_none());
        assert!(store.0.lock().unwrap().is_empty());
        let bg = store.watch(&login, period).unwrap();
        bg.0.publish(&json!({"cpu":1}));
        let inspector = store.register(&login, Role::Inspector, period).unwrap();
        inspector.0.publish(&json!({"cpu":2}));
        assert!(store.select(&login, false, period).is_none());
        assert_eq!(
            store
                .select(&login, true, period)
                .unwrap()
                .0
                .read(&|| true)
                .unwrap()
                .0["cpu"],
            2
        );
        let monitor = store.register(&login, Role::Monitor, period).unwrap();
        monitor.0.publish(&json!({"cpu":3}));
        store.disable_background(&Default::default());
        assert!(bg.0.read(&|| true).is_none());
        assert!(inspector.0.read(&|| true).is_none());
        assert_eq!(
            store
                .select(&login, false, period)
                .unwrap()
                .0
                .read(&|| true)
                .unwrap()
                .0["cpu"],
            3
        );
        store.close();
        assert!(monitor.0.read(&|| true).is_none());
    }

    #[test]
    fn disabling_live_status_keeps_current_tray_watches_private_to_the_tray() {
        let store = LiveMetrics::default();
        let period = Duration::from_secs(3);
        let mut pinned = login();
        let mut unpinned = pinned.clone();
        unpinned.host.id = "same-endpoint".into();
        unpinned.host.pinned = true;
        let retained = store.watch(&pinned, period).unwrap();
        retained.0.publish(&json!({"cpu":41}));
        let removed = store.watch(&unpinned, period).unwrap();
        let inspector = store.register(&pinned, Role::Inspector, period).unwrap();

        // Pin and unpin after both streams started, without reconnecting.
        pinned.host.pinned = true;
        unpinned.host.pinned = false;
        let mut catalog = crate::store::Catalog {
            hosts: vec![pinned.host.clone(), unpinned.host.clone()],
            ..Default::default()
        };
        store.disable_background(&catalog);
        assert!(retained.0.matches(&pinned, true));
        assert!(!removed.0.matches(&unpinned, true));
        assert!(!inspector.0.matches(&pinned, true));
        assert!(store.select(&pinned, false, period).is_none());

        let monitor = store.register(&pinned, Role::Monitor, period).unwrap();
        monitor.0.publish(&json!({"cpu":52}));
        store.disable_background(&catalog);
        let (selected, owner) = store.select(&pinned, false, period).unwrap();
        assert!(owner.is_none());
        assert!(Arc::ptr_eq(&selected, &monitor.0));
        assert_eq!(selected.read(&|| true).unwrap().0["cpu"], 52);
        drop(monitor);
        assert!(store.select(&pinned, false, period).is_none());
        assert!(retained.0.matches(&pinned, true));

        catalog.hosts[0].pinned = false;
        store.disable_background(&catalog);
        assert!(!retained.0.matches(&pinned, true));
    }

    #[test]
    fn concurrent_leases_share_a_worker_and_expire_with_the_transport() {
        let store = LiveMetrics::default();
        let login = login();
        let period = Duration::from_secs(3);
        let (slot, guard) = store.select(&login, true, period).unwrap();
        assert!(guard.is_some());
        let (again, duplicate) = store.select(&login, true, period).unwrap();
        assert!(duplicate.is_none() && Arc::ptr_eq(&slot, &again));
        assert!(store.select(&login, false, period).is_none());
        assert!(slot.read(&|| false).is_none());
        assert_eq!(slot.state.lock().unwrap().readers, 0);
        slot.publish(&json!({"cpu":12}));
        {
            let mut state = slot.state.lock().unwrap();
            state.sample.as_mut().unwrap().0 = Instant::now() - Duration::from_secs(6);
        }
        std::thread::scope(|scope| {
            let request = scope.spawn(|| slot.read(&|| true));
            let concurrent = scope.spawn(|| again.read(&|| true));
            let lock = slot.state.lock().unwrap();
            let (state, timeout) = slot
                .changed
                .wait_timeout_while(lock, Duration::from_secs(2), |s| s.readers < 2)
                .unwrap();
            assert!(!timeout.timed_out());
            drop(state);
            again.publish(&json!({"cpu":42}));
            let sample = request.join().unwrap().unwrap();
            assert_eq!(sample.0["cpu"], 42);
            assert_eq!(concurrent.join().unwrap().unwrap(), sample);
            assert_eq!(slot.state.lock().unwrap().readers, 0);
        });
        slot.state.lock().unwrap().expires = Instant::now();
        assert!(slot.read(&|| true).is_none());
        assert!(!slot.matches(&login, true));
        let (new, next) = store.select(&login, true, period).unwrap();
        assert!(next.is_some() && !Arc::ptr_eq(&new, &slot));
        store.disable_background(&Default::default());
        assert!(!new.matches(&login, true));
    }

    #[test]
    fn a_superseded_stream_cannot_publish_into_its_replacement() {
        let store = LiveMetrics::default();
        let login = login();
        let period = Duration::from_secs(5);
        let old = store.watch(&login, period).unwrap();
        let new = store.watch(&login, period).unwrap();
        old.0.publish(&json!({"cpu":23}));
        assert!(old.0.read(&|| true).is_none());
        new.0.publish(&json!({"cpu":35}));
        drop(old);
        assert_eq!(new.0.read(&|| true).unwrap().0["cpu"], 35);
    }

    #[test]
    fn detailed_metrics_ignore_resets_and_do_not_double_count_bridges() {
        let m = parse_metrics(
            "os=Linux\nhostname=test\nsample=100\n\
             ticks=cpu 100 10 20 100 0 0 0 0\nticks=cpu2 0 0 0 0 0 0 0 0\n\
             net=eth0 20 60\nnet=eth1 200 40\nnet=veth0 20 40\nsample=102\n\
             ticks=cpu 115 11 23 170 5 1 2 3\nticks=cpu2 10 0 5 85 0 0 0 0\n\
             net=eth0 2020 10\nnet=eth1 2200 2040\nnet=veth0 20000 30000\n\
             ram=1024\nramFree=256\nramCache=128\nswap=512\nswapFree=128\n\
             OutSegs=20\nRetransSegs=1\nload=0.4\nload5=0.2\nload15=0.1\n\
             disk=/dev/device 1024 512 512 50% /\ndisk=Disc A 256 64 192 25% /mnt/Work Files\n\
             disk=/dev/device 0 0 0 0% /system\ngpu=GPU, Model X, 9, 256, 8192, 60, [N/A]",
        )
        .unwrap();
        assert_eq!(m["cpu"], 25.);
        assert_eq!(m["cpuWait"], 5.);
        assert_eq!(m["cpuNice"], 1.);
        assert_eq!(m["cpuSteal"], 3.);
        assert_eq!(m["coreUsage"][0]["id"], 2);
        assert_eq!(m["coreUsage"][0]["usage"], 15.);
        assert_eq!(m["interfaces"][2]["name"], "veth0");
        assert_eq!(m["interfaces"][0]["up"], 0.);
        assert_eq!(m["networkDownBytesPerSecond"], 2000.);
        assert_eq!(m["networkUpBytesPerSecond"], 1000.);
        assert_eq!(m["rx"], 4220);
        assert_eq!(m["tx"], 2050);
        assert_eq!(m["memory"], 62.5);
        assert_eq!(m["ramUsed"], 640.);
        assert_eq!(m["swapUsed"], 384.);
        assert_eq!(m["tcpRetrans"], 5.);
        assert_eq!(m["load15"], 0.1);
        assert_eq!(m["disk"], 50);
        assert_eq!(m["disks"].as_array().unwrap().len(), 2);
        assert_eq!(m["disks"][1]["mount"], "/mnt/Work Files");
        assert_eq!(m["gpus"][0]["name"], "GPU, Model X");
        assert_eq!(m["gpus"][0]["utilization"], 9.);
        assert!(m["gpus"][0]["fan"].is_null());
    }

    #[test]
    fn malformed_samples_do_not_turn_missing_readings_into_numbers() {
        assert!(parse_metrics("os=Linux\ncpu=NaN\nram=inf\ndisk=invalid").is_err());
        let m = parse_metrics(
            "cpu=30\nload=NaN\nram=-1\nnet=unparsed\n\
          sample=20\nnet=en0 0 0\nsample=20\nnet=en0 100 200\ngpu=N/A\nOutSegs=0\nRetransSegs=0",
        )
        .unwrap();
        assert!(m["load"].is_null());
        assert!(m["memory"].is_null());
        assert!(m["tcpRetrans"].is_null());
        assert!(m["interfaces"][0]["up"].is_null());
        assert!(m["networkDownBytesPerSecond"].is_null());
        assert!(m["gpus"].as_array().unwrap().is_empty());
    }

    #[test]
    fn signals_require_one_pid_and_a_process_start_time() {
        let started = "Mon Jan 5 21:02:34 2026";
        let row = process(" 500  47.1   412 Mon Jan  5 21:02:34 2026 Worker name").unwrap();
        assert_eq!(row["name"], "Worker name");
        assert_eq!(row["started"], started);
        let force = |pid, start: &str| {
            action_command(&Action::Force {
                pid,
                started: start.into(),
            })
        };
        assert!(force(0, started).is_err());
        assert!(force(1, started).is_err());
        assert!(force(u32::MAX, started).is_err());
        for invalid in [
            "",
            "Mon Jan 5 21:02:34 2026'",
            "Mon Jan 5 21:02:34 ;foo",
            "Mon J'n 5 21:02:34 2026",
        ] {
            assert!(force(15, invalid).is_err());
        }
        let cmd = force(500, started).unwrap();
        assert!(cmd.contains("ps -p 500 -o lstart=") && cmd.contains(started));
        assert!(cmd.ends_with("kill -KILL 500"));
        assert!(action_command(&Action::Terminate {
            pid: 500,
            started: started.into()
        })
        .unwrap()
        .ends_with("kill -TERM 500"));
        assert!(serde_json::from_value::<Action>(
            json!({"kind":"force","pid":"-1","started":started})
        )
        .is_err());
        assert!(serde_json::from_value::<Action>(
            json!({"kind":"terminate","pid":3,"started":started,"signal":"OTHER"})
        )
        .is_err());
    }

    #[test]
    fn docker_only_accepts_full_ids_and_fixed_actions() {
        let id = "1234567890abcdef".repeat(4);
        let mut rows = containers(&format!(
            "{id}\tapp\tsite:1\trunning\tUp 5 hours\ninvalid\twrong\tv1\trunning\tUp"
        ));
        add_stats(&mut rows, &format!("{id}\t30%\t2 / 10\t3 / 6\t5 / 8"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["cpu"], "30%");
        for invalid in [
            "",
            "web",
            "-a",
            "123456789abc",
            &id.to_uppercase(),
            &format!("{id};"),
            &format!("{} ", &id[1..]),
        ] {
            assert!(action_command(&Action::Start { id: invalid.into() }).is_err());
            assert!(container_command(invalid, Mode::Shell).is_err());
            assert!(container_command(invalid, Mode::Logs).is_err());
        }
        assert_eq!(
            action_command(&Action::Restart { id: id.clone() }).unwrap(),
            format!("docker restart {id}")
        );
        assert_eq!(
            container_command(&id, Mode::Logs).unwrap(),
            format!("docker logs --follow --tail 200 {id}")
        );
        assert!(container_command(&id, Mode::Shell)
            .unwrap()
            .starts_with(&format!("docker exec -it {id} sh")));
        assert!(serde_json::from_value::<Action>(json!({"kind":"remove","id":id})).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn shell_samples_accept_synthetic_linux_and_darwin_utilities() {
        // Stub all machine-specific utilities and file reads. No host, Docker,
        // process or other local system state is inspected by this fixture.
        let fixture = r#"
uname() { if [ "$1" = "-n" ]; then echo test; else echo "$os"; fi; }
sleep() { second=1; }
df() { printf 'Filesystem size used available capacity mount\n/dev/root 100 20 80 20%% /\n'; }
nvidia_smi() { echo 'Model, 21, 321, 456, 65, 34'; }
top() { second=1; echo 'CPU usage: 14% user, 12% sys, 74% idle'; }
date() { echo 101; }
netstat() { printf 'Name Mtu Network Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll\nen0 1500 <Link#1> 0000 2 0 200 5 0 500 0\n'; }
sw_vers() { echo '14'; }
vm_stat() { printf 'Mach Virtual Memory Statistics: (page size of 4096 bytes)\nPages free: 1024.\nPages inactive: 2048.\n'; }
sysctl() {
 case "$2" in
 hw.ncpu) echo 8 ;;
 vm.loadavg) echo '{ 3.90 2.3 1.0 }' ;;
 kern.boottime) echo '{ sec = 20, usec = 0 }' ;;
 hw.memsize) echo 67108864 ;;
 vm.swapusage) echo 'total = 4.0G used = 1024.00M free = 3.0G' ;;
 esac
}
awk() {
 case "$2" in
 fixture/uptime) echo $((100+second)) | command awk "$1" ;;
 fixture/stat) echo "cpu $((second*25)) 0 0 $((second*75)) 0 0 0 0" | command awk "$1" ;;
 fixture/net/dev) printf 'headers\nheaders\neth0: 100 0 0 0 0 0 0 0 200 0\n' | command awk "$1" ;;
 fixture/loadavg) echo '0.2 0.3 0.4' | command awk "$1" ;;
 fixture/meminfo) printf 'MemTotal: 8192\nMemFree: 2048\nCached: 2048\n' | command awk "$1" ;;
 /dev/null) printf 'Tcp: RtoAlgorithm OutSegs RetransSegs ActiveOpens\nTcp: 0 10 1 30\n' | command awk "$1" ;;
 *) command awk "$@" ;;
 esac
}
"#;
        let stubbed = SAMPLE
            .replace("nvidia-smi", "nvidia_smi")
            .replace("/proc/net/snmp", "/dev/null")
            .replace("/proc/", "fixture/")
            .replace("/etc/os-release", "/dev/null");
        for os in ["Linux", "Darwin"] {
            let output = std::process::Command::new("/bin/sh")
                .args(["-c", &format!("os={os}; second=0\n{fixture}\n{stubbed}")])
                .output()
                .unwrap();
            assert!(
                output.status.success() && output.stderr.is_empty(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let m = parse_metrics(&String::from_utf8(output.stdout).unwrap()).unwrap();
            assert_eq!(m["disk"], 20);
            assert_eq!(m["gpus"][0]["temperature"], 65.);
            if os == "Linux" {
                assert_eq!(m["memory"], 50.);
                assert_eq!(m["cpu"], 25.);
                assert_eq!(m["tcpRetrans"], 10.);
                assert_eq!(m["tx"], 200);
            } else {
                assert_eq!(m["cpu"], 26.);
                assert_eq!(m["ramFree"], 4096.);
                assert_eq!(m["swapUsed"], 1048576.);
                assert_eq!(m["tx"], 500);
                assert_eq!(m["uptime"], 81.);
            }
        }
    }
}
