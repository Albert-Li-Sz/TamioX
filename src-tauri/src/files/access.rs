// A folder shown in the UI belongs to a particular verified SSH account.
// Reusing a catalog ID must never redirect an old selection or queued job.
use super::{Browsers, Location};
use crate::{
    file_backends,
    ssh::{self, Login},
    store::{Auth, Catalog, Host, Protocol, Vault},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use ssh2::Sftp;
use std::sync::Arc;

const CHANGED: &str = "The server or its trusted key changed. Reconnect before continuing.";

fn protocol_binding(host: &Host) -> String {
    match host.protocol {
        Protocol::Ssh => String::new(),
        Protocol::Telnet => "protocol:telnet".into(),
        Protocol::Serial => "protocol:serial".into(),
        Protocol::Vnc => "protocol:vnc".into(),
        Protocol::Rdp => "protocol:rdp".into(),
        Protocol::Ftp => "protocol:ftp".into(),
        Protocol::Smb => "protocol:smb".into(),
        Protocol::Webdav => "protocol:webdav".into(),
        Protocol::Nfs => "protocol:nfs".into(),
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
pub(super) struct Binding {
    host: String,
    endpoint: String,
    username: String,
    fingerprint: String,
    session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protocol: Option<Protocol>,
}

impl Binding {
    fn matches(&self, host: &Host, catalog: &Catalog) -> bool {
        self.host == host.id
            && self.endpoint == host.endpoint()
            && self.username == host.username
            && !self.fingerprint.is_empty()
            && if host.protocol == Protocol::Ssh {
                catalog.known.get(&self.endpoint) == Some(&self.fingerprint)
            } else {
                self.fingerprint == protocol_binding(host)
            }
    }
}

// Sessions retain only catalog metadata and the authenticated username, never
// a password or key. They outlive the short-lived pooled SFTP transport.
pub(super) struct Target {
    configured: Host,
    binding: Binding,
}

impl Target {
    fn current(&self, catalog: &Catalog) -> bool {
        catalog.hosts.iter().any(|host| {
            ssh::same_connection(host, &self.configured)
                && self.binding.matches(host, catalog)
                && self
                    .binding
                    .account
                    .as_deref()
                    .is_some_and(|account| account_available(host, account, catalog))
        })
    }
}

fn account_available(host: &Host, account: &str, catalog: &Catalog) -> bool {
    if account.trim().is_empty() {
        return false;
    }
    if !host.username.trim().is_empty() {
        return host.username == account;
    }
    catalog.identities.iter().any(|identity| {
        identity.username == account
            && match host.auth {
                Auth::Identity => identity.id == host.identity,
                Auth::Auto => identity.automatic,
                _ => false,
            }
    })
}

pub(super) struct Remote {
    pub(super) login: Login,
    pub(super) account: Option<String>,
}

impl Remote {
    pub(super) fn connect(&self) -> Result<(Arc<Sftp>, String)> {
        let (session, account) = self.login.connect_as(self.account.as_deref())?;
        Ok((Arc::new(session.sftp()?), account))
    }

    pub(super) fn connect_generic(&self) -> Result<(file_backends::Shared, String)> {
        let account = self
            .account
            .clone()
            .unwrap_or_else(|| self.login.host.username.clone());
        let client = file_backends::connect(&self.login.host, &self.login.secret)?;
        Ok((client, account))
    }
}

impl Browsers {
    pub(crate) fn reconcile(&self, catalog: &Catalog) {
        let mut pool = self.0.lock().unwrap();
        let count = pool.targets.len();
        pool.targets.retain(|_, target| target.current(catalog));
        if pool.targets.len() == count {
            return;
        }
        pool.generation = pool.generation.wrapping_add(1);
        let super::Pool {
            idle,
            generic,
            targets,
            ..
        } = &mut *pool;
        let stale: Vec<_> = idle
            .extract_if(.., |item| !targets.contains_key(&item.host))
            .collect();
        let stale_generic: Vec<_> = generic
            .extract_if(.., |item| !targets.contains_key(&item.host.id))
            .collect();
        drop(pool);
        if !stale.is_empty() || !stale_generic.is_empty() {
            std::thread::spawn(move || {
                drop(stale);
                drop(stale_generic);
            });
        }
    }

    pub(super) fn transfer_logins(
        &self,
        vault: Option<&Vault>,
        from: &Location,
        to: &Location,
    ) -> Result<(Option<Remote>, Option<Remote>)> {
        // Validate both sides against one snapshot before opening either,
        // including two locations sharing one SSH transport.
        if let Some(vault) = vault {
            self.reconcile(&vault.catalog);
        }
        let source = self.authorize(vault, from, false)?;
        let target = self.authorize(vault, to, false)?;
        Ok((source, target))
    }

    pub(super) fn authorize(
        &self,
        vault: Option<&Vault>,
        location: &Location,
        initial_read: bool,
    ) -> Result<Option<Remote>> {
        let Some(id) = location.host.as_deref() else {
            ensure!(location.binding.is_none(), CHANGED);
            return Ok(None);
        };
        let vault = vault.context(CHANGED)?;
        let binding = location.binding.as_ref().context(CHANGED)?;
        let base = vault.host(id).map_err(|_| anyhow::anyhow!(CHANGED))?;
        let selected = location
            .protocol
            .map(|protocol| base.for_protocol(protocol))
            .unwrap_or_else(|| base.clone());
        let selected_protocol = selected.protocol;
        ensure!(binding.matches(&selected, &vault.catalog), CHANGED);
        let account = if initial_read && binding.session.is_none() {
            // A terminal may request its own account when opening Files.
            // This can only narrow the candidates used by connect_as.
            if let Some(required) = &binding.account {
                ensure!(
                    account_available(&selected, required, &vault.catalog),
                    CHANGED
                );
            }
            binding.account.clone()
        } else {
            let pool = self.0.lock().unwrap();
            let target = pool.targets.get(id).context(CHANGED)?;
            ensure!(
                binding == &target.binding && target.current(&vault.catalog),
                CHANGED
            );
            target.binding.account.clone()
        };
        let mut login = vault.login_for_protocol(id, selected_protocol)?;
        // Login resolution may replace an identity reference with the actual
        // authentication method and account. Apply the selected protocol's
        // endpoint without discarding those resolved credentials.
        let resolved = login.host;
        let mut configured = selected;
        configured.auth = resolved.auth;
        configured.username = resolved.username;
        configured.identity = resolved.identity;
        configured.agent_socket = resolved.agent_socket;
        configured.agent_key = resolved.agent_key;
        login.host = configured;
        ensure!(login.host.id == id, CHANGED);
        if selected_protocol == Protocol::Ssh {
            ensure!(login.pin.as_ref() == Some(&binding.fingerprint), CHANGED);
        } else {
            ensure!(
                binding.fingerprint == protocol_binding(&login.host),
                CHANGED
            );
        }
        if let Some(user) = &account {
            ensure!(
                login.host.username.is_empty() || login.host.username == *user,
                CHANGED
            );
        }
        Ok(Some(Remote { login, account }))
    }

    // Check again after waiting for network I/O. A refresh or mutation cannot
    // issue a replacement session for a stale listing.
    pub(super) fn bind(
        &self,
        host: &Host,
        catalog: &Catalog,
        location: &Location,
        account: &str,
    ) -> Result<Binding> {
        let mut binding = location.binding.clone().context(CHANGED)?;
        binding.protocol = (host.protocol != Protocol::Ssh).then_some(host.protocol);
        ensure!(
            location.host.as_deref() == Some(&host.id)
                && binding.matches(host, catalog)
                && binding
                    .account
                    .as_deref()
                    .is_none_or(|user| user == account),
            CHANGED
        );
        let mut pool = self.0.lock().unwrap();
        if let Some(existing) = pool.targets.get(&host.id) {
            if existing.current(catalog)
                && existing.binding.account.as_deref() == Some(account)
                && ssh::same_connection(&existing.configured, host)
            {
                ensure!(
                    binding.session.is_none() || binding == existing.binding,
                    CHANGED
                );
                return Ok(existing.binding.clone());
            }
        }
        ensure!(binding.session.is_none(), CHANGED);
        // Only the account returned by the authenticated transport is authoritative.
        binding.account = Some(account.to_owned());
        binding.session = Some(uuid::Uuid::new_v4().to_string());
        let target = Target {
            configured: host.clone(),
            binding: binding.clone(),
        };
        ensure!(target.current(catalog), CHANGED);
        pool.targets.insert(host.id.clone(), target);
        Ok(binding)
    }

    pub(super) fn check(&self, location: &Location) -> Result<()> {
        match (&location.host, &location.binding) {
            (None, None) => Ok(()),
            (Some(id), Some(binding)) => self.check_session(id, binding),
            _ => anyhow::bail!(CHANGED),
        }
    }

    pub(super) fn check_session(&self, id: &str, binding: &Binding) -> Result<()> {
        let pool = self.0.lock().unwrap();
        let target = pool.targets.get(id).context(CHANGED)?;
        ensure!(binding == &target.binding, CHANGED);
        Ok(())
    }
}
