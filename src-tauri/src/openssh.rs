//! Static resolution is the default. Only a separately approved snapshot of
//! local files can be passed to the native OpenSSH resolver.
#[path = "openssh_native.rs"]
mod native;

use crate::{
    keys,
    store::{Auth, Credential, Edit, Host, Identity, Vault},
    tamio_import::Summary,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use glob::{MatchOptions, Pattern};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, OpenOptions},
    io::Read,
    net::Ipv6Addr,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

const SYNTAX: &str = "Check SSH configuration syntax, quoting and line lengths.";
const PATH: &str = "Choose a local, regular SSH configuration file.";
const INCLUDE: &str = "Only local Include paths inside the configuration folder are supported.";
const LIMIT: &str = "SSH configuration exceeds the file, size or nesting limit.";
const INVALID: &str = "Review the selected SSH servers and credentials again.";
const STALE: &str = "Saved servers or identities changed. Scan the configuration again.";
const PROXY: &str = "Unsupported proxy command or jump host. Check the route before importing.";
const CONDITION: &str = "This server depends on a Match condition that cannot be evaluated safely.";
const PUBLIC: &str = "Choose a valid local OpenSSH .pub file.";
const MATCH_INFO: &str =
    "Static scanning evaluates Match rules once without running commands or network checks.";
const EXEC_INFO: &str =
    "Static scanning skips Match exec. Servers that depend on it require trusted OpenSSH resolution.";
const JUMP_INFO: &str = "Static ProxyJump routes keep addresses, users and ports. Trusted resolution can preserve jump host IdentityFile and IdentityAgent settings.";
const MAX_FILE: usize = 1024 * 1024;
const MAX_TOTAL: usize = 4 * MAX_FILE;
const MAX_FILES: usize = 128;

#[derive(Default, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Scan {
    pub(crate) token: String,
    pub(crate) includes: BTreeSet<PathBuf>,
    pub(crate) native_files: BTreeSet<PathBuf>,
    pub(crate) native: bool,
    #[serde(skip)]
    snapshot: Option<Arc<native::Snapshot>>,
    #[serde(skip)]
    cancelled: Arc<AtomicBool>,
    warnings: BTreeSet<&'static str>,
    ignored: BTreeSet<String>,
    hosts: Vec<Candidate>,
    #[serde(skip)]
    source: String,
    #[serde(skip)]
    revision: [u8; 32],
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    alias: String,
    location: String,
    address: String,
    port: u16,
    username: String,
    proxy: String,
    identity_files: Vec<String>,
    selectable_keys: Vec<usize>,
    public_key_paths: Vec<String>,
    jump_credentials: bool,
    suggested_identity: Option<String>,
    agent_socket: Option<String>,
    existing: Option<Host>,
    warning: Option<&'static str>,
    error: Option<&'static str>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Selection {
    #[serde(default)]
    alias: String,
    #[serde(default)]
    replace_existing: bool,
    #[serde(default)]
    reviewed: bool,
    #[serde(default)]
    credential: String,
    #[serde(default)]
    identity_id: String,
    #[serde(default)]
    key_file: PathBuf,
    #[serde(default)]
    hint_index: Option<usize>,
    #[serde(default)]
    import_key: bool,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    agent_key: String,
    #[serde(default)]
    use_all_agent_keys: bool,
    #[serde(default)]
    approve_jump_credentials: bool,
}

impl Drop for Selection {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

enum Line {
    Host(Vec<String>),
    Match(Vec<String>),
    Include(Vec<Vec<Line>>),
    Option(String, String),
}

#[derive(Default)]
struct Scanner {
    snapshot: native::Snapshot,
    files: usize,
    bytes: usize,
    directives: usize,
    match_bytes: usize,
    entries: usize,
    aliases: Vec<(String, String)>,
    seen: HashSet<String>,
    active: HashSet<PathBuf>,
    approved: HashSet<PathBuf>,
    final_pass: bool,
    scan: Scan,
}

fn local_path(path: &Path) -> bool {
    // Opening even the metadata of a UNC path can initiate network authentication.
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return false;
        }
    }
    path.is_absolute()
        && !path.components().any(|p| p == Component::ParentDir)
        && path
            .to_str()
            .is_some_and(|s| !s.chars().any(char::is_control))
}

fn read_file(path: &Path) -> Result<Zeroizing<String>> {
    ensure!(local_path(path), PATH);
    let metadata = fs::symlink_metadata(path).map_err(|_| anyhow!(PATH))?;
    ensure!(metadata.is_file(), PATH);
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)
    };
    #[cfg(not(unix))]
    let file = OpenOptions::new().read(true).open(path);
    let file = file.map_err(|_| anyhow!(PATH))?;
    let info = file.metadata().map_err(|_| anyhow!(PATH))?;
    ensure!(info.is_file(), PATH);
    ensure!(info.len() <= MAX_FILE as u64, LIMIT);
    let mut text = Zeroizing::new(String::new());
    file.take(MAX_FILE as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| anyhow!(PATH))?;
    ensure!(text.len() <= MAX_FILE, LIMIT);
    Ok(text)
}

// Parse quotes only for arguments we understand. Keep ProxyCommand's shell
// quoting intact for review, including '#' inside quotes.
fn words(input: &str) -> Result<(Vec<String>, &str)> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = input.char_indices().peekable();
    let mut end = input.len();
    while let Some((i, ch)) = chars.next() {
        if ch == '\\' {
            let next = chars.peek().context(SYNTAX)?.1;
            if matches!(next, ' ' | '\t' | '\'' | '"' | '#' | '\\') {
                word.push(next);
                chars.next();
            } else {
                word.push(ch);
            }
        } else if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                word.push(ch);
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if ch == '#' && !started {
            end = i;
            break;
        } else if ch.is_ascii_whitespace() {
            if started {
                out.push(std::mem::take(&mut word));
                started = false;
            }
            continue;
        } else {
            word.push(ch);
        }
        started = true;
    }
    ensure!(quote.is_none(), SYNTAX);
    if started {
        out.push(word);
    }
    ensure!(!out.is_empty() && out.len() <= 1024, SYNTAX);
    Ok((out, input[..end].trim()))
}

fn safe_address(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
        && (!s.contains(':') || s.parse::<Ipv6Addr>().is_ok())
}

fn key_like(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    name.starts_with("id_")
        || matches!(
            name.as_str(),
            "authorized_keys" | "known_hosts" | "identity"
        )
        || [".pub", ".key", ".pem", ".p12", ".ppk", ".pfx"]
            .iter()
            .any(|ext| name.ends_with(ext))
}

impl Scanner {
    fn includes(&mut self, base: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
        ensure!(
            !pattern.is_empty() && !pattern.contains(['%', '$']) && pattern.len() <= 4096,
            INCLUDE
        );
        let path = Path::new(pattern);
        let expanded = match path.strip_prefix("~") {
            Ok(suffix) => std::env::home_dir().context(INCLUDE)?.join(suffix),
            Err(_) => base.join(path),
        };
        ensure!(local_path(&expanded), INCLUDE);
        let relative = expanded.strip_prefix(base).map_err(|_| anyhow!(INCLUDE))?;
        let mut paths = vec![base.to_owned()];
        for component in relative.components() {
            let Component::Normal(part) = component else {
                bail!(INCLUDE)
            };
            let part = part.to_str().context(INCLUDE)?;
            ensure!(
                !part.contains(':') && part.len() <= 255 && part.matches('*').count() <= 2,
                INCLUDE
            );
            let mut next = Vec::new();
            for parent in paths {
                if part.contains(['*', '?', '[']) {
                    let matcher = Pattern::new(part).map_err(|_| anyhow!(INCLUDE))?;
                    let options = MatchOptions {
                        case_sensitive: !cfg!(windows),
                        require_literal_leading_dot: true,
                        require_literal_separator: true,
                    };
                    for entry in fs::read_dir(&parent).map_err(|_| anyhow!(INCLUDE))? {
                        self.entries += 1;
                        ensure!(self.entries <= 16_384, LIMIT);
                        let entry = entry.map_err(|_| anyhow!(INCLUDE))?;
                        if matcher
                            .matches_with(entry.file_name().to_str().context(INCLUDE)?, options)
                        {
                            next.push(entry.path());
                        }
                    }
                } else {
                    let item = parent.join(part);
                    match fs::symlink_metadata(&item) {
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(_) => bail!(INCLUDE),
                        Ok(_) => next.push(item),
                    }
                }
                ensure!(next.len() <= MAX_FILES, LIMIT);
            }
            // Reject symlinks before walking into any directory outside the selected folder.
            for path in &next {
                let metadata = fs::symlink_metadata(path).map_err(|_| anyhow!(INCLUDE))?;
                ensure!(metadata.is_dir() || metadata.is_file(), INCLUDE);
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    ensure!(metadata.file_attributes() & 0x400 == 0, INCLUDE);
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    ensure!(metadata.is_dir() || metadata.nlink() == 1, INCLUDE);
                }
            }
            next.sort();
            paths = next;
        }
        ensure!(paths.iter().all(|p| !key_like(p) && p.is_file()), INCLUDE);
        Ok(paths)
    }

    fn visit(
        &mut self,
        path: &Path,
        base: &Path,
        depth: usize,
        collect: bool,
    ) -> Result<Vec<Line>> {
        ensure!(depth <= 16 && self.files < MAX_FILES, LIMIT);
        ensure!(
            self.active.insert(path.to_owned()),
            "The SSH configuration contains an Include cycle."
        );
        self.files += 1;
        self.snapshot.begin();
        self.scan.native_files.insert(path.to_owned());
        let contents = read_file(path)?;
        let lines = self.parse(&contents, Some((path, base)), depth, collect)?;
        self.active.remove(path);
        Ok(lines)
    }

    fn parse(
        &mut self,
        text: &str,
        paths: Option<(&Path, &Path)>,
        depth: usize,
        collect: bool,
    ) -> Result<Vec<Line>> {
        self.bytes += text.len();
        ensure!(text.len() <= MAX_FILE && self.bytes <= MAX_TOTAL, LIMIT);
        ensure!(!text.contains("PRIVATE KEY-----"), SYNTAX);
        let mut lines = Vec::new();
        let file = self.files.checked_sub(1);
        for (offset, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            ensure!(
                line.len() <= 32768 && !line.chars().any(|c| c.is_control() && c != '\t'),
                SYNTAX
            );
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            self.directives += 1;
            ensure!(self.directives <= 32768, LIMIT);
            let split = line.find([' ', '\t', '=']).context(SYNTAX)?;
            let key = line[..split].to_ascii_lowercase();
            ensure!(
                !key.is_empty()
                    && key.len() <= 64
                    && key.bytes().all(|b| b.is_ascii_alphanumeric()),
                SYNTAX
            );
            let rest = line[split..].trim_start();
            let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
            let (args, raw) = words(rest)?;
            if let Some(index) = file.filter(|_| key != "include") {
                self.snapshot.push(index, line);
            }
            if matches!(key.as_str(), "host" | "match") {
                self.match_bytes += raw.len();
            }
            match key.as_str() {
                "include" => {
                    let (_, base) = paths
                        .context("Choose the configuration file to inspect Include directives.")?;
                    let mut children = Vec::new();
                    for argument in args {
                        let paths = self.includes(base, &argument)?;
                        if paths.is_empty() {
                            self.scan
                                .warnings
                                .insert("An Include pattern did not match any files.");
                        }
                        for path in paths {
                            ensure!(
                                !self.active.contains(&path),
                                "The SSH configuration contains an Include cycle."
                            );
                            if self.approved.contains(&path) {
                                self.snapshot.include(file.context(INCLUDE)?, self.files);
                                children.push(self.visit(&path, base, depth + 1, collect)?);
                            } else {
                                self.scan.includes.insert(path);
                                ensure!(self.scan.includes.len() <= MAX_FILES, LIMIT);
                            }
                        }
                    }
                    lines.push(Line::Include(children));
                }
                "host" => {
                    if collect {
                        for name in &args {
                            if name.starts_with('!') || name.contains(['*', '?', '[', ']']) {
                                continue;
                            }
                            if !safe_address(name) {
                                self.scan
                                    .warnings
                                    .insert("An invalid SSH alias was skipped.");
                            } else if self.seen.insert(name.to_ascii_lowercase()) {
                                ensure!(
                                    self.aliases.len() < 512,
                                    "Import up to 512 SSH aliases at once."
                                );
                                let location = paths
                                    .map(|(p, _)| p.display().to_string())
                                    .unwrap_or_default();
                                self.aliases
                                    .push((name.clone(), format!("{}:{}", location, offset + 1)));
                            }
                        }
                    }
                    lines.push(Line::Host(args));
                }
                "match" => {
                    self.final_pass |= args.iter().any(|s| s.eq_ignore_ascii_case("final"));
                    self.scan.warnings.insert(MATCH_INFO);
                    if args
                        .iter()
                        .any(|arg| arg.trim_start_matches('!').eq_ignore_ascii_case("exec"))
                    {
                        self.scan.warnings.insert(EXEC_INFO);
                    }
                    lines.push(Line::Match(args));
                }
                "proxycommand" => lines.push(Line::Option(key, raw.to_owned())),
                "hostname"
                | "user"
                | "port"
                | "identityfile"
                | "identityagent"
                | "proxyjump"
                | "proxyusefdpass"
                | "certificatefile"
                | "pkcs11provider"
                | "securitykeyprovider" => {
                    ensure!(args.len() == 1 && !args[0].is_empty(), SYNTAX);
                    if key == "proxyjump" && !args[0].eq_ignore_ascii_case("none") {
                        self.scan.warnings.insert(JUMP_INFO);
                    }
                    lines.push(Line::Option(key, args.into_iter().next().unwrap()));
                }
                _ => {
                    ensure!(self.scan.ignored.len() < 256, LIMIT);
                    self.scan.ignored.insert(key);
                }
            }
        }
        Ok(lines)
    }
}

// A nonrecursive wildcard matcher avoids exponential backtracking on a hostile file.
fn wildcard(pattern: &str, value: &str, fold: bool) -> bool {
    let (p, v) = (pattern.as_bytes(), value.as_bytes());
    let (mut i, mut j, mut star, mut resume) = (0, 0, None, 0);
    while j < v.len() {
        if p.get(i) == Some(&b'*') {
            i += 1;
            star = Some(i);
            resume = j;
        } else if i < p.len()
            && (p[i] == b'?' || p[i] == v[j] || fold && p[i].eq_ignore_ascii_case(&v[j]))
        {
            i += 1;
            j += 1;
        } else if let Some(idx) = star {
            resume += 1;
            j = resume;
            i = idx;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|ch| *ch == b'*')
}

fn matches_patterns<'a>(patterns: impl Iterator<Item = &'a str>, value: &str, fold: bool) -> bool {
    let mut matched = false;
    for pattern in patterns {
        if let Some(excluded) = pattern.strip_prefix('!') {
            if wildcard(excluded, value, fold) {
                return false;
            }
        } else if !matched && wildcard(pattern, value, fold) {
            matched = true;
        }
    }
    matched
}

#[derive(Default)]
struct Options<'a> {
    first: HashMap<&'a str, &'a str>,
    files: Vec<&'a str>,
    error: Option<&'static str>,
}

struct Config {
    sources: Vec<Vec<Line>>,
    local_user: String,
    final_pass: bool,
    resolutions: Cell<usize>,
}

fn parse_jump(hop: &str) -> Result<(&str, Option<&str>, Option<&str>)> {
    let (user, server) = hop
        .split_once('@')
        .map_or((None, hop), |(u, s)| (Some(u), s));
    let (alias, port) = if let Some(v6) = server.strip_prefix('[') {
        let (host, suffix) = v6.split_once(']').context(PROXY)?;
        ensure!(host.parse::<Ipv6Addr>().is_ok(), PROXY);
        let port = if suffix.is_empty() {
            None
        } else {
            Some(suffix.strip_prefix(':').context(PROXY)?)
        };
        (host, port)
    } else {
        server
            .split_once(':')
            .map_or((server, None), |(h, p)| (h, Some(p)))
    };
    ensure!(safe_address(alias), PROXY);

    ensure!(
        user.is_none_or(|u| safe_address(u) && !u.contains(':')),
        PROXY
    );
    ensure!(
        port.is_none_or(
            |p| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0)
        ),
        PROXY
    );
    Ok((alias, user, port))
}

impl Config {
    fn resolve(&self, alias: &str) -> Options<'_> {
        let mut result = Options::default();
        let Some(left) = self.resolutions.get().checked_sub(1) else {
            result.error = Some(LIMIT);
            return result;
        };
        self.resolutions.set(left);
        for pass in 0..=usize::from(self.final_pass) {
            for source in &self.sources {
                result.apply(source, alias, &self.local_user, pass == 1);
            }
        }
        result
    }

    fn proxy(&self, options: &Options<'_>, address: &str) -> Result<String> {
        if let Some(command) = options.get("proxycommand") {
            if command.eq_ignore_ascii_case("none") {
                return Ok(String::new());
            }
            ensure!(valid_proxy(command, address), PROXY);
            return Ok(command.into());
        }
        let Some(jumps) = options
            .get("proxyjump")
            .filter(|s| !s.eq_ignore_ascii_case("none"))
        else {
            return Ok(String::new());
        };
        let hops: Vec<_> = jumps.split(',').collect();
        ensure!(hops.len() <= 32, PROXY);
        let mut route = Vec::new();
        for hop in hops {
            let (alias, user, port) = parse_jump(hop)?;
            let jump = self.resolve(alias);
            ensure!(
                jump.error.is_none() && !jump.enabled("proxycommand") && !jump.enabled("proxyjump"),
                PROXY
            );
            let host = jump.address(alias);
            ensure!(safe_address(&host), PROXY);
            let user = user.or(jump.get("user"));
            ensure!(
                user.is_none_or(|u| safe_address(u) && !u.contains(':')),
                PROXY
            );
            let port = port.or(jump.get("port"));
            ensure!(
                port.is_none_or(|p| p.bytes().all(|b| b.is_ascii_digit())
                    && p.parse::<u16>().is_ok_and(|n| n > 0)),
                PROXY
            );
            route.push((user, host, port));
        }
        // Do not pass the imported config back to ssh. A later edit could add
        // Match exec, LocalCommand or a key file that was never reviewed.
        let (user, last, port) = route.pop().context(PROXY)?;
        let mut command = format!(
            "{} -F none -o BatchMode=yes -o StrictHostKeyChecking=yes -W ",
            native::proxy_binary()?
        );
        command.push_str(if address.contains(':') {
            r#""[%h]:%p""#
        } else {
            "%h:%p"
        });
        if !route.is_empty() {
            command.push_str(" -J \"");
            for (idx, (user, host, port)) in route.iter().enumerate() {
                if idx != 0 {
                    command.push(',');
                }
                if let Some(user) = user {
                    command.push_str(user);
                    command.push('@');
                }
                if host.contains(':') {
                    command.push('[');
                    command.push_str(host);
                    command.push(']');
                } else {
                    command.push_str(host);
                }
                if let Some(port) = port {
                    command.push(':');
                    command.push_str(port);
                }
            }
            command.push('"');
        }
        if let Some(user) = user {
            command.push_str(" -l ");
            command.push_str(user);
        }
        if let Some(port) = port {
            command.push_str(" -p ");
            command.push_str(port);
        }
        command.push_str(" -- ");
        command.push_str(&last);
        ensure!(valid_proxy(&command, address), PROXY);
        Ok(command)
    }
}

pub(crate) fn valid_proxy(command: &str, address: &str) -> bool {
    if command.trim().is_empty()
        || command.len() > 32768
        || command.contains(['\0', '\n', '\r'])
        || command.contains("PRIVATE KEY-----")
        || !safe_address(address)
    {
        return false;
    }
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        if c == '%' && !matches!(chars.next(), Some('h' | 'p' | '%')) {
            return false;
        }
    }
    true
}

impl<'a> Options<'a> {
    fn get(&self, key: &str) -> Option<&'a str> {
        self.first.get(key).copied()
    }

    fn enabled(&self, key: &str) -> bool {
        self.get(key).is_some_and(|s| {
            !matches!(
                s.to_ascii_lowercase().as_str(),
                "no" | "none" | "0" | "false" | ""
            )
        })
    }

    fn address(&self, alias: &str) -> String {
        let raw = self.get("hostname").unwrap_or(alias);
        let raw = raw
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(raw);
        if raw.len() > 255 {
            return String::new();
        }
        let expanded = raw.replace("%h", alias);
        if expanded.len() > 255 {
            String::new()
        } else {
            expanded
        }
    }

    fn condition(
        &self,
        args: &[String],
        alias: &str,
        local: &str,
        final_pass: bool,
    ) -> Option<bool> {
        let mut iter = args.iter();
        while let Some(condition) = iter.next() {
            let name = condition.trim_start_matches('!').to_ascii_lowercase();
            let positive = match name.as_str() {
                "all" => true,
                "final" => final_pass,
                "user" | "localuser" | "host" | "originalhost" => {
                    let address = self.address(alias);
                    let target = match name.as_str() {
                        "user" => self.get("user").unwrap_or(local),
                        "localuser" => local,
                        "host" => &address,
                        _ => alias,
                    };
                    matches_patterns(iter.next()?.split(','), target, name.ends_with("host"))
                }
                _ => return None,
            };
            if positive == condition.starts_with('!') {
                return Some(false);
            }
        }
        Some(true)
    }

    fn apply(&mut self, lines: &'a [Line], alias: &str, local: &str, final_pass: bool) {
        let mut active = Some(true);
        for line in lines {
            match line {
                Line::Host(patterns) => {
                    let address = final_pass.then(|| self.address(alias));
                    let name = address.as_deref().unwrap_or(alias);
                    active = Some(matches_patterns(
                        patterns.iter().map(String::as_str),
                        name,
                        true,
                    ));
                }
                Line::Match(args) => active = self.condition(args, alias, local, final_pass),
                _ if active == Some(false) => {}
                _ if active.is_none() => self.error = Some(CONDITION),
                Line::Include(files) => {
                    for file in files {
                        // An Include restores the caller's active Host/Match section.
                        self.apply(file, alias, local, final_pass);
                    }
                }
                Line::Option(key, value) => match key.as_str() {
                    "identityfile" => {
                        if !value.eq_ignore_ascii_case("none")
                            && !self.files.contains(&value.as_str())
                        {
                            if self.files.len() < 64 {
                                self.files.push(value);
                            } else {
                                self.error = Some(LIMIT);
                            }
                        }
                    }
                    "proxycommand" | "proxyjump"
                        if self.get("proxycommand").is_some()
                            || self.get("proxyjump").is_some() => {}
                    _ => {
                        self.first.entry(key).or_insert(value);
                    }
                },
            }
        }
    }
}

fn revision(vault: &Vault) -> Result<[u8; 32]> {
    // A credential can change without changing its public identity. Compare
    // both during review without retaining a second plaintext credential set.
    let data = Zeroizing::new(serde_json::to_vec(&(
        &vault.catalog.hosts,
        &vault.catalog.identities,
        &vault.credentials,
    ))?);
    Ok(Sha256::digest(&*data).into())
}

fn agent_socket(value: &str) -> Option<String> {
    match value {
        "SSH_AUTH_SOCK" | "$SSH_AUTH_SOCK" | "${SSH_AUTH_SOCK}" => Some(String::new()),
        "~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock"
        | "~/.1password/agent.sock" => Some("1password".into()),
        v if v.contains(['%', '$']) || v.chars().any(char::is_control) => None,
        v if v.starts_with("~/")
            || local_path(Path::new(v))
            || (cfg!(windows) && v.starts_with(r"\\.\pipe\")) =>
        {
            Some(v.into())
        }
        _ => None,
    }
}

// Expand only the documented path tokens we can derive from this review.
// Never stat or canonicalize a path supplied in IdentityFile.
fn identity_hint(
    raw: &str,
    host: &str,
    alias: &str,
    user: &str,
    port: u16,
    local: &str,
) -> Option<String> {
    if raw.contains('$') || raw.len() > 4096 {
        return None;
    }
    let home = std::env::home_dir();
    let mut result = String::new();
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            match chars.next()? {
                '%' => result.push('%'),
                'd' => result.push_str(home.as_ref()?.to_str()?),
                'h' => result.push_str(host),
                'n' => result.push_str(alias),
                'r' => result.push_str(user),
                'p' => result.push_str(&port.to_string()),
                'u' => result.push_str(local),
                _ => return None,
            }
        } else {
            result.push(ch);
        }
        if result.len() > 4096 {
            return None;
        }
    }
    if let Ok(relative) = Path::new(&result).strip_prefix("~") {
        return Some(home?.join(relative).to_str()?.into());
    }
    Some(result)
}

pub(crate) fn remember_key_source(vault: &mut Vault, id: &str, path: &str) {
    if !local_path(Path::new(path)) || path.len() > 4096 {
        return;
    }
    let Some(key) = vault
        .catalog
        .identities
        .iter()
        .find(|i| i.id == id && i.auth == Auth::Key)
    else {
        return;
    };
    vault.local.insert(
        format!("openssh:{id}"),
        serde_json::json!({"keyPath":path,"publicKey":key.public_key}),
    );
}

pub(crate) fn remember_source(
    vault: &mut Vault,
    id: &str,
    source: &str,
    alias: &str,
    location: &str,
) {
    vault.local.insert(
        format!("openssh:{id}"),
        serde_json::json!({
            "path": source, "alias": alias, "location": location,
        }),
    );
}

impl Candidate {
    fn plan(config: &Config, alias: String, location: String, source: &str, vault: &Vault) -> Self {
        let options = config.resolve(&alias);
        let mut error = options.error;
        let mut warning = None;
        let address = options.address(&alias);
        let username = options.get("user").unwrap_or(&config.local_user).to_owned();
        let port = options
            .get("port")
            .unwrap_or("22")
            .parse::<u16>()
            .unwrap_or_default();
        if !safe_address(&address)
            || username.trim().is_empty()
            || username.len() > 255
            || username.chars().any(char::is_control)
            || port == 0
        {
            error = Some("Check the address, port and username");
        }
        let proxy = config.proxy(&options, &address).unwrap_or_else(|_| {
            error = Some(PROXY);
            String::new()
        });
        if options.enabled("proxyusefdpass") {
            error = Some(PROXY);
        }
        if options.enabled("certificatefile")
            || options.enabled("pkcs11provider")
            || options.enabled("securitykeyprovider")
                && options.get("securitykeyprovider") != Some("internal")
            || options.files.iter().any(|f| f.ends_with("-cert.pub"))
        {
            error = Some("SSH certificates and external key providers are unsupported.");
        }
        let agent_socket = options.get("identityagent").filter(|s| !s.eq_ignore_ascii_case("none")).and_then(|s| {
            let socket = agent_socket(s);
            if socket.is_none() {
                warning = Some("Choose an agent identity manually. This socket uses unsupported expansion.");
            }
            socket
        });
        let mut selectable_keys = Vec::new();
        let mut public_key_paths = Vec::new();
        let identity_files: Vec<_> = options
            .files
            .into_iter()
            .enumerate()
            .map(|(index, raw)| {
                let hint =
                    identity_hint(raw, &address, &alias, &username, port, &config.local_user);
                if !source.is_empty()
                    && hint
                        .as_deref()
                        .is_some_and(|path| local_path(Path::new(path)))
                {
                    let path = hint.as_deref().unwrap();
                    if path.ends_with(".pub") {
                        public_key_paths.push(path.to_string());
                    } else {
                        selectable_keys.push(index);
                        public_key_paths.push(format!("{path}.pub"));
                    }
                }
                hint.unwrap_or_else(|| raw.into())
            })
            .collect();
        // A remembered path is only a hint. The user still selects the login.
        let suggested_identity = if let [path] = identity_files.as_slice() {
            let mut matching = vault.catalog.identities.iter().filter(|i| {
                i.auth == Auth::Key
                    && vault
                        .local
                        .get(&format!("openssh:{}", i.id))
                        .is_some_and(|m| {
                            m["keyPath"].as_str() == Some(path) && m["publicKey"] == i.public_key
                        })
            });
            matching
                .next()
                .filter(|_| matching.next().is_none())
                .map(|i| i.id.clone())
        } else {
            None
        };
        let mut existing: Vec<_> = vault
            .catalog
            .hosts
            .iter()
            .filter(|h| {
                vault
                    .local
                    .get(&format!("openssh:{}", h.id))
                    .is_some_and(|v| {
                        v["path"] == source
                            && v["alias"]
                                .as_str()
                                .is_some_and(|s| s.eq_ignore_ascii_case(&alias))
                    })
            })
            .collect();
        if existing.is_empty() {
            existing = vault
                .catalog
                .hosts
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case(&alias))
                .collect();
        }
        if existing.len() > 1 {
            error = Some("Several saved servers match this alias. Resolve the duplicates first.");
        }
        Self {
            alias,
            location,
            address,
            port,
            username,
            proxy,
            identity_files,
            selectable_keys,
            public_key_paths,
            jump_credentials: false,
            suggested_identity,
            agent_socket,
            existing: existing.first().copied().cloned(),
            warning,
            error,
        }
    }
}

pub(crate) fn scan(
    path: Option<PathBuf>,
    text: String,
    approved: Vec<PathBuf>,
    system: bool,
    vault: &Vault,
) -> Result<Scan> {
    ensure!(approved.len() <= MAX_FILES, LIMIT);
    let mut scanner = Scanner {
        approved: approved.into_iter().collect(),
        ..Default::default()
    };
    let mut sources = Vec::new();
    if let Some(path) = path {
        let path = match path.strip_prefix("~") {
            Ok(relative) => std::env::home_dir().context(PATH)?.join(relative),
            Err(_) => path,
        };
        ensure!(local_path(&path) && !key_like(&path), PATH);
        let base = path.parent().context(PATH)?;
        scanner.scan.source = path.to_str().context(PATH)?.to_owned();
        sources.push(scanner.visit(&path, base, 0, true)?);
        if system {
            #[cfg(windows)]
            let system = PathBuf::from(std::env::var_os("ProgramData").context(PATH)?)
                .join("ssh/ssh_config");
            #[cfg(not(windows))]
            let system = PathBuf::from("/etc/ssh/ssh_config");
            if local_path(&system) && system.is_file() {
                scanner.snapshot.push(0, "Match all");
                scanner.snapshot.include(0, scanner.files);
                sources.push(scanner.visit(&system, system.parent().context(PATH)?, 0, false)?);
            } else {
                scanner
                    .scan
                    .warnings
                    .insert("System SSH defaults were unavailable.");
            }
        }
    } else {
        ensure!(!system && scanner.approved.is_empty(), INVALID);
        sources.push(scanner.parse(&text, None, 0, true)?);
    }
    if !scanner.scan.includes.is_empty() {
        // List the exact paths for approval before opening even the first file.
        return Ok(scanner.scan);
    }
    ensure!(
        !scanner.aliases.is_empty(),
        "No literal Host aliases were found."
    );
    // Each alias and each ProxyJump hop can revisit every Host and Match.
    // Bound the combined work as well as each individual input file.
    let cost = (scanner.directives * 8 + scanner.match_bytes).max(1)
        * (1 + usize::from(scanner.final_pass));
    let config = Config {
        resolutions: Cell::new(256 * 1024 * 1024 / cost),
        sources,
        local_user: std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" })
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "root".to_owned()),
        final_pass: scanner.final_pass,
    };
    let mut size = 0;
    for (alias, location) in scanner.aliases {
        ensure!(config.resolutions.get() > 0, LIMIT);
        let item = Candidate::plan(&config, alias, location, &scanner.scan.source, vault);
        size += serde_json::to_vec(&item)?.len();
        ensure!(size <= MAX_TOTAL, LIMIT);
        scanner.scan.hosts.push(item);
    }
    scanner.scan.revision = revision(vault)?;
    scanner.scan.token = Uuid::new_v4().to_string();
    if !scanner.scan.source.is_empty() {
        scanner.scan.snapshot = Some(Arc::new(scanner.snapshot));
    }
    Ok(scanner.scan)
}

impl Selection {
    fn import_private_key(
        &mut self,
        item: &Candidate,
        dest: &mut Vault,
        counts: &mut Summary,
    ) -> Result<String> {
        // Resolve a selected IdentityFile against the frozen review, never
        // against an updated configuration or a path supplied by a pasted host.
        if let Some(index) = self.hint_index {
            ensure!(
                self.key_file.as_os_str().is_empty() && item.selectable_keys.contains(&index),
                INVALID
            );
            self.key_file = PathBuf::from(item.identity_files.get(index).context(INVALID)?);
        }
        ensure!(
            self.import_key && local_path(&self.key_file),
            "Choose and approve a private key file first."
        );
        let mut text =
            read_file(&self.key_file).map_err(|_| anyhow!("Invalid private key file"))?;
        ensure!(
            text.starts_with("-----BEGIN ") && text.contains("PRIVATE KEY-----"),
            "Invalid private key file"
        );
        if !text.ends_with('\n') {
            text.push('\n');
        }
        let secret = Credential {
            value: std::mem::take(&mut *text),
            passphrase: std::mem::take(&mut self.secret),
        };
        if let Some(identity) = dest
            .catalog
            .identities
            .iter()
            .find(|id| id.auth == Auth::Key && dest.credentials.get(&id.id) == Some(&secret))
        {
            return Ok(identity.id.clone());
        }
        let public_key = keys::identity_public_key(&secret, "")?;
        // Comments, passphrases and private key encodings can differ for the
        // same key. Only reuse an identity that already owns a private key.
        if let Some(identity) = dest.catalog.identities.iter().find(|id| {
            id.auth == Auth::Key
                && dest.credentials.contains_key(&id.id)
                && id
                    .public_key
                    .split_whitespace()
                    .take(2)
                    .eq(public_key.split_whitespace().take(2))
        }) {
            return Ok(identity.id.clone());
        }
        let id = Uuid::new_v4().to_string();
        let identity = Identity {
            id: id.clone(),
            auth: Auth::Key,
            public_key,
            name: self
                .key_file
                .file_name()
                .context(INVALID)?
                .to_string_lossy()
                .to_string(),
            ..Default::default()
        };
        dest.edit_generated(identity, secret, false)?;
        remember_key_source(dest, &id, self.key_file.to_str().context(INVALID)?);
        counts.identities += 1;
        Ok(id)
    }

    fn login(
        &mut self,
        item: &Candidate,
        host: &mut Host,
        dest: &mut Vault,
        counts: &mut Summary,
    ) -> Result<Option<Credential>> {
        let mut secret = None;
        match self.credential.as_str() {
            "keep" => {
                ensure!(item.existing.is_some(), INVALID);
            }
            "pending" => host.auth = Auth::Pending,
            "none" => host.auth = Auth::None,
            "identity" => {
                ensure!(
                    dest.catalog
                        .identities
                        .iter()
                        .any(|v| v.id == self.identity_id),
                    STALE
                );
                host.auth = Auth::Identity;
                host.identity.clone_from(&self.identity_id);
            }
            "password" => {
                ensure!(!self.secret.is_empty(), "Enter a password or private key");
                host.auth = Auth::Password;
                secret = Some(Credential {
                    value: std::mem::take(&mut self.secret),
                    passphrase: String::new(),
                });
            }
            "key" => {
                host.auth = Auth::Identity;
                host.identity = self.import_private_key(item, dest, counts)?;
            }
            "agent" | "system" => {
                let socket = if self.credential == "agent" {
                    item.agent_socket.as_deref().context(INVALID)?
                } else {
                    ""
                };
                ensure!(
                    !self.agent_key.contains("PRIVATE KEY-----")
                        && (!self.agent_key.trim().is_empty() || self.use_all_agent_keys),
                    INVALID
                );
                let existing = dest.catalog.identities.iter().find(|i| {
                    i.auth == Auth::Agent
                        && i.agent_socket == socket
                        && (i.agent_key == self.agent_key
                            || !self.agent_key.is_empty()
                                && crate::ssh::key_fingerprint(&self.agent_key)
                                    .ok()
                                    .flatten()
                                    .is_some_and(|fp| {
                                        crate::ssh::key_fingerprint(&i.agent_key)
                                            .ok()
                                            .flatten()
                                            .as_ref()
                                            == Some(&fp)
                                    }))
                        && (socket.is_empty() || !crate::ssh::agent_permitted(dest, &i.id, socket))
                });
                host.auth = Auth::Identity;
                if let Some(identity) = existing {
                    host.identity.clone_from(&identity.id);
                } else {
                    let identity = Identity {
                        id: Uuid::new_v4().to_string(),
                        name: format!("{} · SSH Agent", item.alias),
                        auth: Auth::Agent,
                        agent_socket: socket.into(),
                        agent_key: std::mem::take(&mut self.agent_key),
                        ..Default::default()
                    };
                    host.identity.clone_from(&identity.id);
                    dest.edit(Edit::Identity(identity), None)?;
                    counts.identities += 1;
                    counts.custom_agents += usize::from(!socket.is_empty());
                }
            }
            _ => bail!(INVALID),
        }
        Ok(secret)
    }
}

#[derive(Serialize)]
pub(crate) struct PublicMatch {
    fingerprint: String,
    identities: Vec<String>,
}

impl Scan {
    pub(crate) fn cancel_token(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn match_public_key(
        &self,
        vault: &Vault,
        alias: &str,
        hint_index: Option<usize>,
        selected: Option<PathBuf>,
        approved: bool,
    ) -> Result<PublicMatch> {
        ensure!(approved && !self.cancelled.load(Ordering::Acquire), PUBLIC);
        ensure!(self.revision == revision(vault)?, STALE);
        let item = self
            .hosts
            .iter()
            .find(|item| item.alias == alias && item.error.is_none())
            .context(INVALID)?;
        let path = match (hint_index, selected) {
            (Some(index), None) if !self.source.is_empty() => {
                PathBuf::from(item.public_key_paths.get(index).context(PUBLIC)?)
            }
            (None, Some(path)) => path,
            _ => bail!(PUBLIC),
        };
        ensure!(
            local_path(&path) && path.extension().is_some_and(|e| e == "pub"),
            PUBLIC
        );
        let body = read_file(&path).map_err(|_| anyhow!(PUBLIC))?;
        ensure!(
            body.len() <= 64 * 1024 && body.trim().lines().count() == 1,
            PUBLIC
        );
        let public = keys::validate_public_key(&body).map_err(|_| anyhow!(PUBLIC))?;
        let fingerprint = crate::ssh::key_fingerprint(&public)?.context(PUBLIC)?;
        let identities = vault
            .catalog
            .identities
            .iter()
            .filter(|i| {
                let key = match i.auth {
                    Auth::Key => &i.public_key,
                    Auth::Agent => &i.agent_key,
                    _ => return false,
                };
                crate::ssh::key_fingerprint(key).ok().flatten().as_ref() == Some(&fingerprint)
            })
            .map(|i| i.id.clone())
            .collect();
        Ok(PublicMatch {
            fingerprint,
            identities,
        })
    }

    pub(crate) fn merge(&self, selections: Vec<Selection>, dest: &mut Vault) -> Result<Summary> {
        ensure!(revision(dest)? == self.revision, STALE);
        ensure!(
            !selections.is_empty() && selections.len() <= self.hosts.len(),
            INVALID
        );
        let mut aliases = HashSet::new();
        let mut ids = HashSet::new();
        let mut counts = Summary::default();
        for mut selection in selections {
            let item = self
                .hosts
                .iter()
                .find(|i| i.alias == selection.alias)
                .context(INVALID)?;
            ensure!(item.error.is_none() && aliases.insert(&item.alias), INVALID);
            ensure!(
                !item.jump_credentials || selection.approve_jump_credentials,
                "Review the jump host’s key and agent settings first."
            );
            ensure!(
                selection.reviewed,
                "Review the selected servers, credentials and warnings."
            );
            let mut host = if let Some(saved) = &item.existing {
                ensure!(
                    selection.replace_existing,
                    "Approve each replacement before importing."
                );
                counts.updated += 1;
                saved.clone()
            } else {
                counts.hosts += 1;
                Host {
                    id: Uuid::new_v4().to_string(),
                    name: item.alias.clone(),
                    ..Default::default()
                }
            };
            ensure!(
                ids.insert(host.id.clone()),
                "Two aliases would replace the same server."
            );
            if host.address != item.address
                || host.port != item.port
                || host.username != item.username
                || host.proxy != item.proxy
            {
                counts.disabled_startup += usize::from(!host.startup.is_empty());
                host.startup.clear();
                host.last_used = 0;
                host.banner.clear();
            }
            host.address.clone_from(&item.address);
            host.port = item.port;
            host.username.clone_from(&item.username);
            host.proxy.clone_from(&item.proxy);
            let secret = selection.login(item, &mut host, dest, &mut counts)?;
            counts.pending_auth += usize::from(host.auth == Auth::Pending);
            counts.proxies += usize::from(!host.proxy.is_empty());
            counts.auto_auth += usize::from(host.auth == Auth::Auto);
            let id = host.id.clone();
            dest.edit(Edit::Host(host), secret)?;
            remember_source(dest, &id, &self.source, &item.alias, &item.location);
        }
        Ok(counts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pasted(text: &str, vault: &Vault) -> Result<Scan> {
        scan(None, text.to_owned(), vec![], false, vault)
    }

    fn choose(alias: &str, credential: &str) -> Selection {
        let mut choice = Selection::default();
        choice.alias = alias.into();
        choice.credential = credential.into();
        choice.reviewed = true;
        choice
    }

    #[test]
    fn combines_aliases_wildcards_negation_and_first_values() -> Result<()> {
        let text = r#"
            Host = "edge-us" edge-eu
              HostName = %h.example.test
              Port=2201
              IdentityFile "~/keys/work key"
            Host EDGE-US
              Port 9999
            Host edge-?? !edge-eu
              User deploy
            Match originalhost edge-eu
              User ops
            Host *
              User fallback
              Port 22
              IdentityFile ~/keys/default
            Host -obad *.example ?host
        "#;
        let result = pasted(text, &Vault::default())?;
        assert_eq!(result.hosts.len(), 2);
        assert_eq!(result.hosts[0].address, "edge-us.example.test");
        assert_eq!(result.hosts[0].port, 2201);
        assert_eq!(result.hosts[0].username, "deploy");
        assert_eq!(result.hosts[1].username, "ops");
        assert_eq!(result.hosts[1].identity_files.len(), 2);
        assert!(result.hosts[0].identity_files[0].ends_with("work key"));
        assert!(result.hosts.iter().all(|item| item.error.is_none()));
        Ok(())
    }

    #[test]
    fn included_files_need_path_approval_and_restore_the_outer_section() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path();
        let path = base.join("config");
        let directory = base.join("included files");
        fs::create_dir(&directory)?;
        let first = directory.join("10-first.conf");
        let second = directory.join("20-second.conf");
        let nested = directory.join("nested");
        fs::write(
            &first,
            "Include included\\ files/nested\nHost beta\n Port 2250\n",
        )?;
        fs::write(&second, "Host alpha\n Port 2251\n")?;
        fs::write(&nested, "Host alpha\n Port 2249\n")?;
        fs::write(
            &path,
            "Host alpha beta\n Include \"included files/*.conf\"\n User ops\nHost *\n Port 22",
        )?;
        let mut v = Vault::default();
        let read = |approved| scan(Some(path.clone()), String::new(), approved, false, &v);
        let pending = read(vec![])?;
        assert!(pending.hosts.is_empty() && pending.token.is_empty());
        assert_eq!(
            pending.includes,
            BTreeSet::from([first.clone(), second.clone()])
        );
        let confirm = read(vec![first.clone(), second.clone()])?;
        assert_eq!(confirm.includes, BTreeSet::from([nested.clone()]));
        let frozen = read(vec![first, second, nested.clone()])?;
        assert_eq!(frozen.hosts.len(), 2);
        assert_eq!(frozen.hosts[0].port, 2249);
        assert_eq!(frozen.hosts[1].port, 2250);
        assert_eq!(frozen.hosts[1].username, "ops");
        fs::write(nested, "Host alpha\n Port 65534")?;
        frozen.merge(vec![choose("alpha", "pending")], &mut v)?;
        assert_eq!(v.catalog.hosts[0].port, 2249);
        Ok(())
    }

    #[test]
    fn include_filters_escape_cycles_keys_and_non_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config");
        let child = dir.path().join("child");
        fs::write(&child, "Include config\n")?;
        fs::write(dir.path().join("id_ed25519"), "Host unrelated")?;
        let v = Vault::default();
        for pattern in [
            "../outside",
            "/etc/passwd",
            "id_ed25519",
            "child",
            "%h",
            "${HOME}",
            "config",
        ] {
            fs::write(&path, format!("Host alpha\n Include {pattern}\n"))?;
            assert!(scan(
                Some(path.clone()),
                String::new(),
                vec![child.clone()],
                false,
                &v
            )
            .is_err());
        }
        assert!(pasted("Host alpha\n Include elsewhere.conf", &v).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&child, dir.path().join("symlink"))?;
            fs::write(&path, "Include symlink")?;
            assert!(scan(Some(path), String::new(), vec![], false, &v).is_err());
        }
        Ok(())
    }

    #[test]
    fn no_execution_no_fallback_and_limits_on_untrusted_input() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let marker = dir.path().join("not-executed");
        let v = Vault::default();
        let text = format!("Host a\nHostName a.example\nMatch !exec \"touch {}\"\n ProxyCommand nc %h %p\nHost b\nLocalCommand ignored", marker.display());
        let review = pasted(&text, &v)?;
        assert!(!marker.exists());
        assert!(review
            .hosts
            .iter()
            .all(|item| item.error == Some(CONDITION)));
        assert!(review.ignored.contains("localcommand"));
        assert!(!serde_json::to_string(&review)?.contains("touch"));
        for bad in [
            "Host \"unterminated",
            "Host h\0ost",
            "Host x\nPort 22 23",
            "Host *\nUser x",
        ] {
            assert!(pasted(bad, &v).is_err());
        }
        let large: String = (0..513).map(|i| format!("Host srv-{i}\n")).collect();
        assert!(pasted(&large, &v).is_err());
        assert!(pasted(&"x".repeat(MAX_FILE + 1), &v).is_err());
        Ok(())
    }

    #[test]
    fn jump_aliases_and_ipv6_are_resolved_without_reopening_configuration() -> Result<()> {
        let v = Vault::default();
        let config = pasted("Host first\n HostName bastion.test\n User alice\n Port 2201\nHost prod\n HostName 2001:db8::1\n ProxyJump first,bob@[::1]:2202\n ProxyCommand ignored\nHost x\n ProxyCommand nc '%h' '%p' # comment", &v)?;
        assert_eq!(config.hosts[1].proxy, format!("{} -F none -o BatchMode=yes -o StrictHostKeyChecking=yes -W \"[%h]:%p\" -J \"alice@bastion.test:2201\" -l bob -p 2202 -- ::1", native::proxy_binary()?));
        assert_eq!(config.hosts[2].proxy, "nc '%h' '%p'");
        for invalid in [
            "-oProxyCommand=bad",
            "jump,",
            "jump:0",
            "jump;touch",
            "a@@b",
            "me@host:65536",
        ] {
            let result = pasted(&format!("Host web\n ProxyJump {invalid}"), &v)?;
            assert_eq!(result.hosts[0].error, Some(PROXY));
        }
        for invalid in [
            "ProxyCommand nc %r",
            "ProxyUseFdpass yes",
            "CertificateFile foo",
            "Port -1",
            "HostName -oBad",
        ] {
            assert!(pasted(&format!("Host web\n {invalid}"), &v)?.hosts[0]
                .error
                .is_some());
        }
        Ok(())
    }

    #[test]
    fn source_metadata_finds_renamed_hosts_but_replacement_is_opt_in() -> Result<()> {
        let mut v = Vault::default();
        let source = "Host one two\n HostName same.test\n User ops";
        let new = pasted(source, &v)?;
        new.merge(
            vec![choose("one", "pending"), choose("two", "none")],
            &mut v,
        )?;
        assert_eq!(v.catalog.hosts.len(), 2);
        let saved = &mut v.catalog.hosts[0];
        let original = saved.id.clone();
        saved.name = "Renamed".into();
        saved.group = "Group".into();
        saved.comment = "Preserve".into();
        saved.startup = Uuid::new_v4().to_string();
        let update = pasted("Host one\nHostName new.test\nUser ops", &v)?;
        assert_eq!(update.hosts[0].existing.as_ref().unwrap().name, "Renamed");
        assert!(update.merge(vec![choose("one", "keep")], &mut v).is_err());
        let mut selection = choose("one", "keep");
        selection.replace_existing = true;
        let counts = update.merge(vec![selection], &mut v)?;
        assert_eq!((counts.updated, counts.disabled_startup), (1, 1));
        let saved = v.host(&original)?;
        assert_eq!(saved.address, "new.test");
        assert_eq!(saved.comment, "Preserve");
        assert_eq!(saved.group, "Group");
        assert!(saved.startup.is_empty());
        assert!(update
            .merge(vec![choose("one", "pending")], &mut v)
            .is_err());
        Ok(())
    }

    #[test]
    fn file_identity_paths_require_review_and_match_verified_public_keys() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("config");
        let key = directory.path().join("web.example-web-alice-2022-%");
        let template = directory.path().join("%h-%n-%r-%p-%%");
        let config = format!("Host web\n HostName %h.example\n User alice\n Port 2022\n IdentityFile \"{}\"\n IdentityFile \"%x\"\n", template.display());
        fs::write(&file, &config)?;
        let mut v = Vault::default();
        let scanned = scan(Some(file.clone()), String::new(), vec![], false, &v)?;
        assert_eq!(scanned.hosts[0].identity_files[0], key.to_string_lossy());
        assert_eq!(scanned.hosts[0].selectable_keys, [0]);
        assert_eq!(
            identity_hint("%u", "", "", "", 22, "local").as_deref(),
            Some("local")
        );
        assert!(identity_hint("${SECRET}", "", "", "", 22, "local").is_none());
        let select = |index, approved| {
            let mut choice = choose("web", "key");
            choice.hint_index = Some(index);
            choice.import_key = approved;
            choice
        };
        let (generated, _) = keys::generate_ed25519(String::new())?;
        fs::write(&key, &generated.value)?;
        let pasted = pasted(&config, &v)?;
        assert!(pasted.hosts[0].selectable_keys.is_empty());
        assert!(pasted.merge(vec![select(0, true)], &mut v).is_err());
        assert!(scanned.merge(vec![select(1, true)], &mut v).is_err());
        assert!(scanned.merge(vec![select(0, false)], &mut v).is_err());
        assert!(v.credentials.is_empty());
        let counts = scanned.merge(vec![select(0, true)], &mut v)?;
        assert_eq!((counts.identities, counts.hosts), (1, 1));
        let mut copy = ssh_key::PrivateKey::from_openssh(&generated.value)?;
        copy.set_comment("copied");
        let encoded = copy.to_openssh(ssh_key::LineEnding::LF)?;
        fs::write(&key, encoded.as_bytes())?;
        fs::write(
            &file,
            format!(
                "Host db\n IdentityFile \"{}\"",
                key.to_string_lossy().replace('%', "%%")
            ),
        )?;
        let next = scan(Some(file), String::new(), vec![], false, &v)?;
        assert_eq!(
            next.hosts[0].suggested_identity.as_ref(),
            Some(&v.catalog.identities[0].id)
        );
        let mut choice = select(0, true);
        choice.alias = "db".into();
        let counts = next.merge(vec![choice], &mut v)?;
        assert_eq!((counts.identities, counts.hosts), (0, 1));
        assert_eq!(v.catalog.hosts[0].identity, v.catalog.hosts[1].identity);
        assert!(v.credentials.values().next().unwrap().value == generated.value);
        assert!(!serde_json::to_string(&next)?.contains("PRIVATE KEY-----"));
        Ok(())
    }

    #[test]
    fn key_hints_are_never_opened_and_explicit_keys_are_deduplicated() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let key = directory.path().join("explicit");
        let (generated, _) = keys::generate_ed25519(String::new())?;
        fs::write(&key, &generated.value)?;
        let mut v = Vault::default();
        let scan = pasted("Host web db\n IdentityFile /missing\n User alice", &v)?;
        assert!(scan.merge(vec![choose("web", "key")], &mut v).is_err());
        let choices = ["web", "db"].map(|alias| {
            let mut choice = choose(alias, "key");
            choice.import_key = true;
            choice.key_file = key.clone();
            choice
        });
        let counts = scan.merge(choices.into(), &mut v)?;
        assert_eq!((counts.hosts, counts.identities), (2, 1));
        assert_eq!(v.credentials.len(), 1);
        assert_eq!(v.catalog.hosts[0].identity, v.catalog.hosts[1].identity);
        assert!(!v.catalog.identities[0].automatic);
        assert!(!serde_json::to_string(&v.catalog)?.contains("PRIVATE KEY-----"));
        assert!(!serde_json::to_string(&scan)?.contains("PRIVATE KEY-----"));
        Ok(())
    }

    #[test]
    fn stale_credentials_abort_and_invalid_selection_is_atomic() -> Result<()> {
        let store = crate::store::Store::memory_store()?;
        let scan = pasted("Host one two\n User alice", &store.snapshot()?)?;
        let mut denied = choose("two", "pending");
        denied.reviewed = false;
        assert!(store
            .prepare(|v| scan.merge(vec![choose("one", "pending"), denied], v))
            .is_err());
        assert!(store.snapshot()?.catalog.hosts.is_empty());
        assert!(store
            .prepare(|v| scan.merge(vec![choose("one", "pending"), choose("one", "pending")], v))
            .is_err());
        let mut auth = choose("one", "password");
        auth.secret = Uuid::new_v4().to_string();
        let (_, update) = store.prepare(|v| scan.merge(vec![auth], v))?;
        assert!(store.snapshot()?.catalog.hosts.is_empty());
        store.commit(update)?;
        let mut v = store.snapshot()?;
        let update = pasted("Host one\n User alice", &v)?;
        v.credentials.values_mut().next().unwrap().value = Uuid::new_v4().to_string();
        let mut auth = choose("one", "keep");
        auth.replace_existing = true;
        assert_eq!(
            update.merge(vec![auth], &mut v).err().unwrap().to_string(),
            STALE
        );
        Ok(())
    }

    #[test]
    fn adjacent_public_keys_require_consent_and_return_only_scoped_matches() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config");
        let key = dir.path().join("identity");
        let sidecar = dir.path().join("identity.pub");
        let config = format!("Host dev\n IdentityFile \"{}\"\n", key.display());
        fs::write(&path, &config)?;
        let (secret, public) = keys::generate_ed25519(String::new())?;
        let mut v = Vault::default();
        let id = Uuid::new_v4().to_string();
        let saved = Identity {
            auth: Auth::Key,
            id: id.clone(),
            name: "synthetic".into(),
            public_key: public.clone(),
            ..Default::default()
        };
        v.edit_generated(saved, secret, false)?;
        let inspected = scan(Some(path), String::new(), vec![], false, &v)?;
        assert_eq!(
            inspected.hosts[0].public_key_paths[0],
            sidecar.to_string_lossy()
        );
        fs::write(&sidecar, format!("{public} synthetic-comment\n"))?;
        assert!(inspected
            .match_public_key(&v, "dev", Some(0), None, false)
            .is_err());
        assert!(inspected
            .match_public_key(&v, "dev", Some(0), Some(sidecar.clone()), true)
            .is_err());
        assert!(pasted(&config, &v)?
            .match_public_key(&v, "dev", Some(0), None, true)
            .is_err());
        let result = inspected.match_public_key(&v, "dev", Some(0), None, true)?;
        assert_eq!(result.identities, [id]);
        assert!(result.fingerprint.starts_with("SHA256:"));
        let json = serde_json::to_string(&result)?;
        assert!(!json.contains("synthetic-comment") && !json.contains(&public));
        fs::write(&sidecar, "invalid")?;
        assert!(inspected
            .match_public_key(&v, "dev", None, Some(sidecar), true)
            .is_err());
        assert!(inspected
            .match_public_key(&v, "dev", None, Some(key), true)
            .is_err());
        Ok(())
    }

    #[test]
    fn agent_and_proxy_options_never_grant_execution() -> Result<()> {
        let mut v = Vault::default();
        let config = pasted(
            "Host dev\n IdentityAgent ~/agent.sock\n ProxyCommand nc %h %p",
            &v,
        )?;
        let mut selection = choose("dev", "agent");
        assert!(config.merge(vec![choose("dev", "agent")], &mut v).is_err());
        selection.use_all_agent_keys = true;
        let counts = config.merge(vec![selection], &mut v)?;
        assert!(counts.requires_review());
        assert_eq!(counts.proxies, 1);
        assert_eq!(counts.custom_agents, 1);
        let host = &v.catalog.hosts[0];
        assert!(v.login(&host.id).is_err());
        assert!(!crate::ssh::proxy_permitted(&v, host));
        assert!(!crate::ssh::agent_permitted(
            &v,
            &host.identity,
            "~/agent.sock"
        ));
        Ok(())
    }
}
