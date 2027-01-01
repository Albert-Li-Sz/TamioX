//! Bind every request to concrete record IDs, commands and proposed changes
//! before it reaches the approval dialog. Only the host in agent.rs executes
//! a plan, after the user or a previously granted permission has allowed it.
mod changes;
mod history;
mod metrics;
mod records;
mod runner;
mod schema;
mod scope;
#[cfg(test)]
pub(crate) use runner::{check_loopback, run_audit_probe};
#[cfg(test)]
mod tests;

use crate::{
    agent::{readable, scrub},
    forward,
    store::{Host, Vault},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use tauri::AppHandle;

pub(crate) fn tools() -> Value {
    schema::tools()
}

fn field<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or_default()
}

fn strings<'a>(args: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    args[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

type Active<'a> = dyn Fn() -> bool + Sync + 'a;

enum Action {
    Hosts,
    Host {
        extended: bool,
    },
    Metrics {
        extended: bool,
    },
    Export,
    Run(runner::Command),
    Identities,
    Snippets(String),
    Forwards,
    Activity(usize),
    Audit {
        limit: usize,
        conversation_id: String,
        conversation_title: String,
        include_output: bool,
    },
    Report,
    Change(Box<changes::Change>),
    Switch {
        id: String,
        start: bool,
    },
}

pub(crate) struct Plan {
    pub(crate) hosts: Vec<String>,
    pub(crate) host_names: Vec<String>,
    pub(crate) targets: Vec<String>,
    pub(crate) summary: String,
    pub(crate) detail: String,
    pub(crate) require_once: bool,
    snippet_id: Option<String>,
    action: Action,
}

impl Plan {
    fn new(
        vault: &Vault,
        action: Action,
        hosts: &[&Host],
        summary: impl Into<String>,
        detail: impl Into<String>,
        require_once: bool,
    ) -> Result<Self> {
        let summary = summary.into();
        let detail = detail.into();
        ensure!(
            readable(&summary) && readable(&detail),
            "Invalid approval text"
        );
        let mut targets = Vec::new();
        let mut once = require_once;
        for h in hosts {
            let username = records::username(vault, h);
            let username = if username.is_empty() {
                "[auto]"
            } else {
                username
            };
            let mut label = format!("{} · {}@{}:{}", h.name, username, h.address, h.port);
            ensure!(
                readable(&label) && !label.contains(['\n', '\t']),
                "Invalid server label"
            );
            // A general grant is never authority to launch a local proxy.
            // The SSH layer also requires this route to have been trusted via
            // a separate manual edit in TamioX, independent of MCP permissions.
            if !h.proxy.is_empty() && action.opens_connection(vault) {
                ensure!(
                    readable(&h.proxy) && scrub(vault, h.proxy.clone()) == h.proxy,
                    "Unsafe proxy command"
                );
                once = true;
                label.push_str(&format!(" · ProxyCommand {}", h.proxy));
            }
            targets.push(label);
        }
        Ok(Self {
            hosts: hosts.iter().map(|h| h.id.clone()).collect(),
            host_names: hosts.iter().map(|h| h.name.clone()).collect(),
            targets,
            summary,
            detail,
            require_once: once,
            snippet_id: None,
            action,
        })
    }

    pub(crate) fn execute(
        self,
        app: &AppHandle,
        vault: &Vault,
        step_id: &str,
        args: &Value,
        active: &Active<'_>,
    ) -> Result<Value> {
        ensure!(active(), "Cancelled");
        if let Action::Change(change) = self.action {
            return change.commit(app, vault, args, active);
        }
        // Re-read device permissions as well as data after a potentially long
        // approval. A revoked proxy or forgotten host key must take effect.
        let approved = vault;
        let fresh;
        let vault = if matches!(
            self.action,
            Action::Host { .. } | Action::Metrics { .. } | Action::Run(_) | Action::Switch { .. }
        ) {
            fresh = crate::snapshot(app)?;
            scope::execution(vault, &fresh, &self)?;
            &fresh
        } else {
            vault
        };
        let hosts = self
            .hosts
            .iter()
            .map(|id| vault.host(id))
            .collect::<Result<Vec<_>>>()?;
        let batch = runner::Batch { app, vault, active };
        match self.action {
            Action::Hosts => Ok(Value::Array(
                hosts.iter().map(|h| records::host_info(vault, h)).collect(),
            )),
            Action::Host { extended } => {
                let h = hosts.first().context("Server not found")?;
                let mut result = records::host_info(vault, h);
                batch.add_status(approved, h, &mut result, extended)?;
                Ok(result)
            }
            Action::Metrics { extended } => batch.metrics_for(approved, &hosts, extended),
            Action::Export => records::export(vault, &hosts),
            Action::Run(command) => batch.run(&hosts, command),
            Action::Identities => Ok(Value::Array(
                vault
                    .catalog
                    .identities
                    .iter()
                    .map(|i| records::identity_info(vault, i))
                    .collect(),
            )),
            Action::Snippets(query) => Ok(records::matching_snippets(vault, &query)),
            Action::Forwards => {
                let statuses = forward::statuses(app);
                Ok(Value::Array(
                    vault
                        .catalog
                        .forwards
                        .iter()
                        .map(|f| {
                            records::forward_info(vault, f, statuses.iter().find(|s| s.id == f.id))
                        })
                        .collect(),
                ))
            }
            Action::Switch { id, start } => {
                let rule = records::forward(vault, &id)?;
                ensure!(active(), "Cancelled");
                let status = if start {
                    Some(forward::start_mcp(
                        app,
                        rule.clone(),
                        vault.ssh_login(&rule.host)?,
                    )?)
                } else {
                    forward::stop(app, &id)?;
                    None
                };
                Ok(records::forward_info(vault, rule, status.as_ref()))
            }
            Action::Activity(limit) => Ok(history::read(
                vault,
                self.hosts.first().map(String::as_str),
                limit,
            )),
            Action::Audit {
                limit,
                conversation_id,
                conversation_title,
                include_output,
            } => crate::audit::read_for_agent(
                crate::store(app)?,
                limit,
                &conversation_id,
                &conversation_title,
                include_output,
            ),
            Action::Report => Ok(json!({"recorded":step_id})),
            Action::Change(_) => unreachable!(),
        }
    }
}

impl Action {
    fn opens_connection(&self, vault: &Vault) -> bool {
        match self {
            Self::Host { .. } | Self::Metrics { .. } => crate::monitor::monitor_enabled(vault),
            Self::Run(_) | Self::Switch { start: true, .. } => true,
            Self::Change(c) => c.starts_forward(),
            _ => false,
        }
    }
}

pub(crate) fn prepare(vault: &Vault, tool: &str, args: &Value) -> Result<Plan> {
    let normalized = schema::validate(tool, args)?;
    if tool.starts_with("add_") || tool.starts_with("update_") {
        changes::check_fields(vault, args)?;
    }
    let original = args;
    let args = &normalized;
    match tool {
        "list_hosts" => {
            let hosts = records::matching_hosts(vault, args);
            Plan::new(
                vault,
                Action::Hosts,
                &hosts,
                "List servers",
                "Server details without credentials",
                false,
            )
        }
        "get_host" => {
            let h = records::host(vault, field(args, "host"))?;
            Plan::new(
                vault,
                Action::Host {
                    extended: args["extended"] == true,
                },
                &[h],
                "Get server details",
                metrics::description(vault),
                false,
            )
        }
        "get_metrics" | "export_ssh_config" => {
            let hosts = records::optional_hosts(vault, args)?;
            if tool == "get_metrics" {
                Plan::new(
                    vault,
                    Action::Metrics {
                        extended: args["extended"] == true,
                    },
                    &hosts,
                    "Read server metrics",
                    metrics::description(vault),
                    false,
                )
            } else {
                let proxy = hosts.iter().any(|h| !h.proxy.is_empty());
                Plan::new(
                    vault,
                    Action::Export,
                    &hosts,
                    "Export SSH configuration",
                    "Host blocks including any ProxyCommand, without keys",
                    proxy,
                )
            }
        }
        "run_command" | "run_snippet" => {
            let hosts = records::targets(vault, &args["targets"])?;
            let snippet = (tool == "run_snippet")
                .then(|| records::snippet(vault, field(args, "snippet")))
                .transpose()?;
            let source = snippet.map_or_else(|| field(original, "command"), |s| s.code.as_str());
            let command = runner::Command::new(args, snippet.map(|s| s.code.as_str()))?;
            let detail = command.detail();
            ensure!(
                crate::agent::safe_field(vault, original, source)
                    && scrub(vault, command.code.clone()) == command.code
                    && scrub(vault, detail.clone()) == detail,
                "A command containing a saved credential cannot be approved"
            );
            let sudo = if command.sudo { " with sudo" } else { "" };
            let count_label = if hosts.len() == 1 {
                "server"
            } else {
                "servers"
            };
            let summary = format!(
                "Run on {} {count_label}{sudo} · {} s · concurrency {}",
                hosts.len(),
                command.timeout,
                command.concurrency
            );
            let mut plan = Plan::new(vault, Action::Run(command), &hosts, summary, detail, false)?;
            plan.snippet_id = snippet.map(|s| s.id.clone());
            Ok(plan)
        }
        "list_identities" => Plan::new(
            vault,
            Action::Identities,
            &[],
            "List SSH identities",
            "Public keys and the servers using each identity",
            false,
        ),
        "list_snippets" => {
            let query = field(args, "query");
            Plan::new(
                vault,
                Action::Snippets(query.into()),
                &[],
                "List snippets",
                "Saved snippets including their code",
                false,
            )
        }
        "list_port_forwards" => {
            let hosts = vault
                .catalog
                .hosts
                .iter()
                .filter(|h| vault.catalog.forwards.iter().any(|f| f.host == h.id))
                .collect::<Vec<_>>();
            Plan::new(
                vault,
                Action::Forwards,
                &hosts,
                "List port forwards",
                "Saved port forwards and their running state",
                false,
            )
        }
        "get_activity" => {
            let name = field(args, "host");
            let hosts = if name.is_empty() {
                vec![]
            } else {
                vec![records::host(vault, name)?]
            };
            let limit = args["limit"].as_u64().unwrap_or(50) as usize;
            let detail = if hosts.is_empty() {
                "All servers"
            } else {
                "Tasks involving this server, including steps and outputs from other servers"
            };
            Plan::new(
                vault,
                Action::Activity(limit),
                &hosts,
                "Read agent activity",
                format!("{detail} · {limit} entries"),
                false,
            )
        }
        "get_audit" => Plan::new(
            vault,
            Action::Audit {
                limit: args["limit"].as_u64().unwrap_or(50) as usize,
                conversation_id: field(args, "conversation_id").to_owned(),
                conversation_title: field(args, "conversation_title").to_owned(),
                include_output: args["include_output"] == true,
            },
            &[],
            "Read MCP audit",
            "Redacted audit records filtered by conversation metadata",
            false,
        ),
        "log_activity" => {
            let hosts = records::targets(vault, args)?;
            let summary = field(args, "summary");
            ensure!(
                !summary.trim().is_empty() && !summary.contains(['\n', '\t']),
                "Supply a one-line summary"
            );
            let details = field(args, "details");
            let commands = strings(args, "commands")
                .map(|c| format!("$ {c}"))
                .collect::<Vec<_>>()
                .join("\n");
            let detail = [details, commands.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            Plan::new(vault, Action::Report, &hosts, summary, detail, false)
        }
        "add_host" | "update_host" | "remove_host" => changes::host(vault, tool, args),
        "add_identity" | "remove_identity" => changes::identity(vault, tool, args),
        "add_snippet" | "update_snippet" | "remove_snippet" => changes::snippet(vault, tool, args),
        "add_port_forward" | "start_port_forward" | "stop_port_forward" | "remove_port_forward" => {
            changes::port_forward(vault, tool, args)
        }
        _ => bail!("Unknown tool"),
    }
}
