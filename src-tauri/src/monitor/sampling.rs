use crate::ssh;
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use ssh2::Session;
use std::collections::{HashMap, HashSet};

// Take two readings on the first round, then keep the last remote counters
// as the next baseline. Never evaluate os-release as code.
pub(crate) const SAMPLE: &str = r#"
export LC_ALL=C
if [ "$compact" != 1 ]; then printf 'hostname=%s\n' "$(uname -n)"; fi
case "$(uname -s)" in
Linux)
  printf 'os=Linux\n'
  if [ -r /etc/os-release ]; then
    awk '/^(PRETTY_NAME|NAME)=/{print}' /etc/os-release
  fi
  counters() {
    awk '{print "sample=" $1}' /proc/uptime
    awk '/^cpu[0-9]/ {n++; if (ENVIRON["compact"]==1) next}
         /^cpu[0-9]* / {print "ticks=" $1,$2,$3,$4,$5,$6,$7,$8,$9,$10}
         END {print "cores=" n+0}' /proc/stat
    awk 'NR>2 {sub(/:/," "); print "net=" $1,$2,$10}' /proc/net/dev
  }
  if [ "$warmup" = 1 ]; then counters; sleep 1; fi
  counters
  awk '{print "load=" $1 "\nload5=" $2 "\nload15=" $3}' /proc/loadavg
  awk '/^MemTotal:/ {print "ram=" $2}
       /^MemFree:/ {print "ramFree=" $2}
       /^(Buffers|Cached):/ {c+=$2}
       /^SwapTotal:/ {print "swap=" $2}
       /^SwapFree:/ {print "swapFree=" $2}
       END {printf "ramCache=%.0f\n",(c>0?c:0)}' /proc/meminfo
  if [ "$compact" != 1 ] && [ -r /proc/net/snmp ]; then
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
  if [ "$warmup" = 1 ]; then counters; fi
  top -l 2 -s 1 -n 0 | awk '/CPU usage/ {gsub(/%/,""); u=$3; s=$5; i=$7}
     END {if(i!="") print "cpuUser=" u "\ncpuSystem=" s "\ncpuIdle=" i "\ncpu=" 100-i}'
  counters
  sysctl -n vm.loadavg | awk '{print "load=" $2 "\nload5=" $3 "\nload15=" $4}'
  sysctl -n kern.boottime | awk -v now="$(date +%s)" '{print "uptime=" now-$4}'
  vm_stat | awk -v total="$(sysctl -n hw.memsize)" '
    NR==1 {p=$8}
    /^Pages free/ {f=$NF}
    /^Pages speculative/ {s=$NF}
    /^File-backed pages/ {c=$NF}
    END {if(p>0)printf "ram=%.0f\nramFree=%.0f\nramCache=%.0f\n", total/1024,(f+s)*p/1024,(c>s?c-s:0)*p/1024}'
  sysctl -n vm.swapusage | awk '
    function kb(x) {return x*(x~/G$/?1048576:x~/M$/?1024:1)}
    /total/ {printf "swap=%.0f\nswapUsed=%.0f\n",kb($3),kb($6)}'
  ;;
*) echo "Unsupported server OS"; exit 1 ;;
esac
df -Pk 2>/dev/null | awk 'NR>1 && $1!~/^(tmpfs|devtmpfs|devfs|shm|map|\/dev\/loop[0-9]+)$/ && ($1!="overlay" || $NF=="/") {print "disk=" $0}'
if [ "$compact" != 1 ] && command -v nvidia-smi >/dev/null 2>&1; then
  echo gpuAvailable=1
fi
"#;

// A hung driver must not prevent delivery of the core sample. Keep the GPU
// probe on a separate channel, with a remote deadline where available.
const GPU: &str = r#"
export LC_ALL=C
set -- nvidia-smi --query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,fan.speed --format=csv,noheader,nounits
if command -v timeout >/dev/null 2>&1; then
  exec timeout -k 1 2 "$@" 2>/dev/null
fi
exec "$@" 2>/dev/null
"#;

pub(super) fn number(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite() && *x >= 0.0 && *x <= u64::MAX as f64)
}

type Ticks = [u64; 9];

fn cpu_usage(before: &Ticks, after: &Ticks) -> Option<[f64; 9]> {
    let mut delta = [0.; 9];
    for (i, n) in delta.iter_mut().enumerate() {
        *n = after[i].saturating_sub(before[i]) as f64;
    }
    let total: f64 = delta.iter().sum();
    (total > 0.).then(|| delta.map(|n| n * 100. / total))
}

pub(crate) fn physical(name: &str) -> bool {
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

fn system_mount(device: &str, mount: &str) -> bool {
    if mount == "/System/Volumes/Data" {
        return false;
    }
    device.starts_with("/dev/loop")
        || matches!(
            device,
            "tmpfs"
                | "devtmpfs"
                | "udev"
                | "shm"
                | "overlay"
                | "none"
                | "nsfs"
                | "cgroup"
                | "cgroup2"
                | "efivarfs"
                | "squashfs"
                | "devfs"
                | "map auto_home"
                | "proc"
                | "sysfs"
                | "fusectl"
        )
        || mount.split('/').any(|part| part.starts_with('.'))
        || [
            "/var/lib/docker",
            "/var/lib/containerd",
            "/var/lib/containers",
            "/var/lib/kubelet",
            "/run",
            "/var/run",
            "/snap",
            "/var/snap",
            "/sys",
            "/proc",
            "/dev",
            "/System/Volumes",
            "/private/var",
            "/Library/Developer/CoreSimulator",
        ]
        .iter()
        .any(|prefix| {
            mount
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
        })
}

fn disk(line: &str) -> Option<(String, Value)> {
    // Both filesystem labels and mount points can contain spaces.
    let (left, mount) = line.match_indices('%').find_map(|(index, _)| {
        let (left, right) = line.split_at(index);
        let mount = right[1..].trim_start();
        mount.starts_with('/').then_some((left, mount))
    })?;
    let mut columns = left.split_ascii_whitespace().rev();
    let percent = columns.next()?.parse::<u32>().ok()?;
    let _available = columns.next()?.parse::<i64>().ok()?;
    let used = columns.next()?.parse::<u64>().ok()?;
    let size = columns.next()?.parse::<u64>().ok()?;
    let device = columns.rev().collect::<Vec<_>>().join(" ");
    if device.is_empty() || size == 0 || system_mount(&device, mount) {
        return None;
    }
    Some((
        device,
        json!({
            "mount":mount,"usedPercent":percent,"usedKiB":used,"sizeKiB":size,
            "used":human_size(used),"size":human_size(size)
        }),
    ))
}

fn os_name(text: &str) -> Option<&str> {
    let text = text.trim();
    let name = ['"', '\'']
        .into_iter()
        .find_map(|q| text.strip_prefix(q)?.strip_suffix(q))
        .unwrap_or(text)
        .trim();
    (!name.is_empty()).then_some(name)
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

#[derive(Default)]
struct Counters {
    time: Option<f64>,
    ticks: HashMap<String, Ticks>,
    net: HashMap<String, (u64, u64)>,
}

#[derive(Default)]
pub(crate) struct Sampler {
    last: Counters,
}

#[cfg(test)]
pub(super) fn parse_metrics(output: &str) -> Result<Value> {
    Sampler::default().parse(output)
}

impl Sampler {
    pub(super) fn read(&mut self, session: &Session, detailed: bool) -> Result<Value> {
        let warmup = u8::from(self.last.time.is_none());
        let compact = u8::from(!detailed);
        let output = ssh::exec(
            session,
            &format!("warmup={warmup}; export compact={compact}\n{SAMPLE}"),
        )?;
        let mut reading = self.parse(&output)?;
        if detailed && output.lines().any(|line| line == "gpuAvailable=1") {
            let timeout = session.timeout();
            session.set_timeout(4000);
            let devices = ssh::exec(session, GPU);
            session.set_timeout(timeout);
            add_devices(&mut reading, devices);
        }
        Ok(reading)
    }

    fn parse(&mut self, output: &str) -> Result<Value> {
        let mut data = json!({});
        let (mut disks, mut gpus, mut cores, mut interfaces) = (vec![], vec![], vec![], vec![]);
        let mut devices = HashSet::new();
        let (mut distro, mut pretty) = (None, None);
        let mut prior = Counters::default();
        let mut current = std::mem::take(&mut self.last);
        let (mut rx, mut tx, mut down, mut up) = (0u64, 0u64, 0., 0.);
        let mut has_rates = false;
        for (key, text) in output.lines().filter_map(|line| line.split_once('=')) {
            match key {
                "hostname" | "os" if !text.is_empty() => data[key] = json!(text),
                "NAME" => distro = os_name(text),
                "PRETTY_NAME" => pretty = os_name(text),
                "cpuUser" | "cpuSystem" | "cpuIdle" | "cpu" | "cores" | "uptime" | "load"
                | "load5" | "load15" | "ram" | "ramFree" | "ramCache" | "swap" | "swapFree"
                | "swapUsed" | "ActiveOpens" | "PassiveOpens" | "AttemptFails" | "OutSegs"
                | "RetransSegs" => {
                    if let Some(n) = number(text) {
                        data[key] = json!(n);
                    }
                }
                "sample" => {
                    prior = std::mem::take(&mut current);
                    current.time = number(text);
                }
                "ticks" => {
                    let mut cols = text.split_ascii_whitespace();
                    let Some(name) = cols.next() else { continue };
                    let mut now = [0u64; 9];
                    let mut valid = true;
                    for n in &mut now[..8] {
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
                    // The guest column is absent on older kernels.
                    now[8] = cols.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    current.ticks.insert(name.to_owned(), now);
                    let Some(parts) = prior.ticks.get(name).and_then(|prev| cpu_usage(prev, &now))
                    else {
                        continue;
                    };
                    let used = (parts[0] + parts[1] + parts[2] + parts[4]).clamp(0., 100.);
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
                    current.net.insert(name.to_owned(), (received, sent));
                    let (Some(start), Some(end)) = (prior.time, current.time) else {
                        continue;
                    };
                    let rates =
                        prior
                            .net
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
                    }
                    if let Some((r, t)) = rates {
                        has_rates = true;
                        down += r;
                        up += t;
                    }
                    interfaces.push(json!({
                        "name":name,"rx":received,"tx":sent,
                        "down":rates.map(|v|v.0),"up":rates.map(|v|v.1)
                    }));
                }
                "disk" => {
                    if let Some(entry) = disk(text) {
                        disks.push(entry);
                    }
                }
                "gpu" => gpus.extend(gpu(text)),
                _ => {}
            }
        }
        if let Some(name) = pretty.or(distro) {
            data["os"] = json!(name);
        }
        if !current.ticks.is_empty() {
            data["uptime"] = json!(current.time);
            if !data["cores"].is_number() {
                data["cores"] = json!(current.ticks.keys().filter(|k| *k != "cpu").count());
            }
        }
        disks.sort_by(|a, b| a.1["mount"].as_str().cmp(&b.1["mount"].as_str()));
        let disks: Vec<_> = disks
            .into_iter()
            .filter_map(|(device, row)| devices.insert(device).then_some(row))
            .collect();
        if let Some(row) = disks
            .iter()
            .find(|row| row["mount"] == "/")
            .or_else(|| disks.iter().max_by_key(|row| row["usedPercent"].as_u64()))
        {
            data["capacity"] = row["sizeKiB"].clone();
            data["disk"] = row["usedPercent"].clone();
            data["diskUsed"] = row["usedKiB"].clone();
        }
        interfaces.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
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
        if let (Some(sent), Some(resent)) = (data["OutSegs"].as_f64(), data["RetransSegs"].as_f64())
        {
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
        self.last = current;
        Ok(data)
    }
}

fn add_devices(reading: &mut Value, output: Result<String>) {
    if let Ok(lines) = output {
        reading["gpus"] = Value::Array(lines.lines().filter_map(gpu).collect());
    }
}

pub(crate) fn metrics(session: &Session) -> Result<Value> {
    Sampler::default().read(session, true)
}

// The compact stream deliberately omits detailed fields such as hostname,
// interface names and mount paths. Both streams use the same calculations.
pub(super) fn summary(reading: &Value) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    if let Some(name) = reading["os"].as_str() {
        let _ = writeln!(out, "os={}", name.replace(['\n', '\r'], " "));
    }
    for key in [
        "cpu",
        "memory",
        "cache",
        "ram",
        "ramUsed",
        "capacity",
        "disk",
        "diskUsed",
        "load",
        "load5",
        "load15",
        "uptime",
        "cores",
        "rx",
        "tx",
        "networkDownBytesPerSecond",
        "networkUpBytesPerSecond",
    ] {
        if reading[key].is_number() {
            let field = match key {
                "networkDownBytesPerSecond" => "down",
                "networkUpBytesPerSecond" => "up",
                _ => key,
            };
            let _ = writeln!(out, "{field}={}", reading[key]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_intervals_use_entire_counter_deltas_with_iowait_and_guest() {
        let mut sampler = Sampler::default();
        let first = sampler
            .parse(
                "sample=1\nticks=cpu 0 0 0 0 0 0 0 0 0\nnet=eth0 10 20\n\
             sample=2\nticks=cpu 20 0 0 50 30 0 0 0 0\nnet=eth0 30 50",
            )
            .unwrap();
        assert_eq!(first["cpu"], 50.);
        assert_eq!(first["networkUpBytesPerSecond"], 30.);
        let next = sampler
            .parse("sample=32\nticks=cpu 620 0 0 1550 630 0 0 0 300\nnet=eth0 6030 9050")
            .unwrap();
        assert_eq!(next["cpu"], 40.);
        assert_eq!(next["networkDownBytesPerSecond"], 200.);
        assert_eq!(next["networkUpBytesPerSecond"], 300.);
        let compact = summary(&next);
        assert!(compact.contains("down=200.0\n"));
        assert!(compact.contains("up=300.0\n"));
    }

    #[test]
    fn disk_summary_uses_actual_blocks_and_falls_back_to_the_busiest_visible_device() {
        let mounts = "disk=/dev/full 2048 2000 0 100% /var/full\n\
            disk=/dev/a 4096 4 4092 1% /mnt/A\n\
            disk=/dev/a 4096 4 4092 1% /mnt/B\n\
            disk=/dev/b 256 55 201 22% /System/Volumes/Data\n\
            disk=overlay 10 10 0 100% /var/lib/docker/layer\n\
            disk=/dev/c 42 42 0 100% /mnt/.hidden/data\n\
            disk=/dev/d 42 42 0 100% /run/user/1000\n\
            disk=/dev/loop3 42 42 0 100% /snap/other\n";
        let fallback = parse_metrics(mounts).unwrap();
        assert_eq!(fallback["disks"].as_array().unwrap().len(), 3);
        assert_eq!(fallback["disks"][0]["mount"], "/System/Volumes/Data");
        assert_eq!(fallback["disks"][1]["mount"], "/mnt/A");
        assert_eq!(fallback["disk"], 100);
        assert_eq!(fallback["diskUsed"], 2000);
        let root =
            parse_metrics(&format!("{mounts}disk=/dev/root 1000000 17 999983 1% /")).unwrap();
        assert_eq!(root["disk"], 1);
        assert_eq!(root["capacity"], 1000000);
        assert!(summary(&root).contains("diskUsed=17\n"));
    }

    #[test]
    fn optional_gpu_failure_preserves_core_readings_and_a_later_probe_recovers() {
        let mut report = parse_metrics("cpu=42\nram=2048\nramFree=1024\nramCache=512").unwrap();
        let initial = report.clone();
        add_devices(
            &mut report,
            Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into()),
        );
        assert_eq!(report, initial);
        add_devices(&mut report, Ok("Model, 21, 321, 456, 65, 34".into()));
        assert_eq!(report["gpus"][0]["temperature"], 65.);
        assert_eq!(report["ramUsed"], 512.);
        assert_eq!(report["cpu"], 42.);
    }

    #[test]
    fn distribution_name_is_data_and_falls_back_to_name() {
        let os = |fields: &str| {
            parse_metrics(&format!("os=Linux\ncpu=0\n{fields}")).unwrap()["os"].clone()
        };
        assert_eq!(os("NAME='My distro'"), "My distro");
        assert_eq!(os("PRETTY_NAME=\"My OS 1\"\nNAME='My distro'"), "My OS 1");
        assert_eq!(os("NAME=Fallback\nPRETTY_NAME=''"), "Fallback");
        assert_eq!(os("NAME='$(uname)'"), "$(uname)");
        assert_eq!(os("NAME='unpaired"), "'unpaired");
    }
}
