//! Approval covers concrete records. Compare those records and the links
//! that determine the effect of a write, without rejecting independent edits.
use super::{changes::Change, records, Action, Plan};
use crate::{
    agent::scrub,
    store::{Auth, Forward, Host, Vault},
};
use anyhow::{ensure, Result};

const CHANGED: &str = "Saved configuration changed. Review the request again.";

fn identity(a: &Vault, b: &Vault, id: &str) -> Result<()> {
    ensure!(
        a.catalog.identities.iter().find(|i| i.id == id)
            == b.catalog.identities.iter().find(|i| i.id == id)
            && a.credentials.get(id) == b.credentials.get(id),
        CHANGED
    );
    Ok(())
}

fn login(a: &Vault, b: &Vault, h: &Host) -> Result<()> {
    let endpoint = h.endpoint();
    ensure!(
        a.catalog.known.get(&endpoint) == b.catalog.known.get(&endpoint)
            && a.credentials.get(&h.id) == b.credentials.get(&h.id),
        CHANGED
    );
    match h.auth {
        Auth::Identity => identity(a, b, &h.identity)?,
        Auth::Auto => {
            // A newly enabled automatic identity changes which account may
            // be used even when the server itself did not change.
            let enabled = a.catalog.identities.iter().filter(|i| i.automatic);
            ensure!(
                enabled
                    .clone()
                    .eq(b.catalog.identities.iter().filter(|i| i.automatic)),
                CHANGED
            );
            for i in enabled {
                ensure!(
                    a.credentials.get(&i.id) == b.credentials.get(&i.id),
                    CHANGED
                );
            }
        }
        _ => {}
    }
    Ok(())
}

fn server(a: &Vault, b: &Vault, id: &str) -> Result<()> {
    let h = a.host(id)?;
    let current = b.host(id)?;
    ensure!(
        h.name == current.name
            && h.group == current.group
            && h.tags == current.tags
            && crate::ssh::same_connection(h, current)
            && a.login(id).ok() == b.login(id).ok(),
        CHANGED
    );
    login(a, b, h)
}

fn snippet(a: &Vault, b: &Vault, id: &str) -> Result<()> {
    ensure!(
        a.catalog.snippets.iter().find(|s| s.id == id)
            == b.catalog.snippets.iter().find(|s| s.id == id),
        CHANGED
    );
    Ok(())
}

pub(super) fn forward(a: &Vault, b: &Vault, expected: &Forward) -> Result<()> {
    ensure!(records::forward(b, &expected.id)? == expected, CHANGED);
    // Deleting an orphan is safe only while it is still an orphan.
    if a.host(&expected.host).is_err() {
        ensure!(b.host(&expected.host).is_err(), CHANGED);
        return Ok(());
    }
    forward_server(a, b, &expected.host)
}

fn forward_server(a: &Vault, b: &Vault, id: &str) -> Result<()> {
    server(a, b, id)?;
    let h = a.host(id)?;
    if h.enabled_protocols().contains(&crate::store::Protocol::Ssh) {
        ensure!(a.ssh_login(id).ok() == b.ssh_login(id).ok(), CHANGED);
        login(a, b, &h.for_protocol(crate::store::Protocol::Ssh))?;
    }
    Ok(())
}

pub(super) fn execution(a: &Vault, b: &Vault, plan: &Plan) -> Result<()> {
    for id in &plan.hosts {
        server(a, b, id)?;
    }
    if let Some(id) = &plan.snippet_id {
        snippet(a, b, id)?;
    }
    match &plan.action {
        Action::Switch { id, .. } => forward(a, b, records::forward(a, id)?)?,
        Action::Run(command) => {
            // The command must still be safe if a new secret was saved
            // between presenting the review and receiving the decision.
            ensure!(
                scrub(b, command.code.clone()) == command.code
                    && scrub(b, plan.detail.clone()) == plan.detail,
                CHANGED
            );
        }
        _ => {}
    }
    Ok(())
}

fn linked_servers(a: &Vault, b: &Vault, linked: impl Fn(&Host) -> bool) -> Result<()> {
    let old = a.catalog.hosts.iter().filter(|h| linked(h));
    let new = b.catalog.hosts.iter().filter(|h| linked(h));
    ensure!(old.clone().map(|h| &h.id).eq(new.map(|h| &h.id)), CHANGED);
    for h in old {
        server(a, b, &h.id)?;
    }
    Ok(())
}

pub(super) fn change(a: &Vault, b: &Vault, change: &Change) -> Result<()> {
    match change {
        Change::Host(h, _) => {
            if let Ok(old) = a.host(&h.id) {
                // A host edit writes back the whole row, including its
                // startup selection. Do not overwrite concurrent changes.
                ensure!(old == b.host(&h.id)?, CHANGED);
                server(a, b, &h.id)?;
                snippet(a, b, &old.startup)?;
            } else {
                b.check_new_id(&h.id)?;
            }
            login(a, b, h)?;
        }
        Change::DeleteHost(id) => {
            server(a, b, id)?;
            ensure!(
                a.catalog.forwards.iter().filter(|f| f.host == *id).eq(b
                    .catalog
                    .forwards
                    .iter()
                    .filter(|f| f.host == *id)),
                CHANGED
            );
        }
        Change::Identity(i, _) => b.check_new_id(&i.id)?,
        Change::DeleteIdentity(id) => {
            identity(a, b, id)?;
            let automatic = records::identity(a, id)?.automatic;
            linked_servers(a, b, |h| {
                (h.auth == Auth::Identity && h.identity == *id)
                    || (automatic && h.auth == Auth::Auto)
            })?;
        }
        Change::Snippet(s) => {
            snippet(a, b, &s.id)?;
            if !a.catalog.snippets.iter().any(|old| old.id == s.id) {
                b.check_new_id(&s.id)?;
            }
            linked_servers(a, b, |h| h.startup == s.id)?;
        }
        Change::DeleteSnippet(id) => {
            snippet(a, b, id)?;
            linked_servers(a, b, |h| h.startup == *id)?;
        }
        Change::Forward(f, _) => {
            b.check_new_id(&f.id)?;
            forward_server(a, b, &f.host)?;
        }
        Change::DeleteForward(id) => forward(a, b, records::forward(a, id)?)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent_tools::prepare,
        store::{Credential, Snippet},
    };
    use serde_json::json;

    fn fixture() -> Vault {
        let mut v = Vault::default();
        for name in ["web", "other"] {
            v.catalog.hosts.push(Host {
                id: name.into(),
                name: name.into(),
                address: format!("{name}.test"),
                port: 22,
                username: "test".into(),
                auth: Auth::None,
                ..Default::default()
            });
            v.catalog.snippets.push(Snippet {
                id: format!("{name}-id"),
                name: name.into(),
                code: "true".into(),
                ..Default::default()
            });
        }
        v
    }

    #[test]
    fn unrelated_edits_survive_approval_but_the_selected_script_and_secret_are_checked(
    ) -> Result<()> {
        let a = fixture();
        let plan = prepare(
            &a,
            "run_snippet",
            &json!({"targets":{"hosts":["web"]},"snippet":"web"}),
        )?;
        let mut b = a.clone();
        b.catalog.hosts[1].username = "new".into();
        b.catalog.snippets[1].code = "false".into();
        b.credentials.insert("other".into(), Credential::default());
        b.catalog.hosts[0].last_used = 123;
        execution(&a, &b, &plan)?;
        b.catalog.snippets[0].code = "false".into();
        assert!(execution(&a, &b, &plan).is_err());
        b.catalog.snippets[0].code = "true".into();
        b.credentials.get_mut("other").unwrap().value = "true".into();
        assert!(execution(&a, &b, &plan).is_err());
        Ok(())
    }

    #[test]
    fn a_new_startup_link_or_tunnel_requires_another_review() -> Result<()> {
        let a = fixture();
        let mut b = a.clone();
        let script = Change::DeleteSnippet("web-id".into());
        let host = Change::DeleteHost("web".into());
        b.catalog.snippets[1].name = "unrelated".into();
        change(&a, &b, &script)?;
        change(&a, &b, &host)?;
        b.catalog.hosts[1].startup = "web-id".into();
        assert!(change(&a, &b, &script).is_err());
        b.catalog.forwards.push(Forward {
            host: "web".into(),
            ..Default::default()
        });
        assert!(change(&a, &b, &host).is_err());
        Ok(())
    }
}
