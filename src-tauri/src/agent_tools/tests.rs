use super::*;
use crate::store::{Auth, Credential, Edit};
use std::collections::HashSet;
use uuid::Uuid;

fn apply(v: &mut Vault, tool: &str, args: Value) -> Result<Value> {
    let plan = prepare(v, tool, &args)?;
    let Action::Change(mut change) = plan.action else {
        bail!("Expected a change");
    };
    change.prepare_keys()?;
    change.apply(v)
}

fn fixture() -> Result<Vault> {
    let mut v = Vault::default();
    for (name, address, group, tags) in [
        ("Web 1", "web.test", "Prod", vec!["Blue", "public"]),
        ("Web 2", "app.test", "Prod", vec!["Green"]),
        ("Cache", "cache.test", "Data", vec!["Blue", "internal"]),
    ] {
        apply(
            &mut v,
            "add_host",
            json!({"address":address,"name":name,"group":group,"tags":tags,"auth":"none"}),
        )?;
    }
    Ok(v)
}

#[test]
fn tool_catalog_and_strict_types() {
    let list = tools();
    let definitions = list["tools"].as_array().unwrap();
    assert_eq!(definitions.len(), 24);
    let names: HashSet<_> = definitions
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 24);
    for t in definitions {
        let schema = &t["inputSchema"];
        assert_eq!(schema["properties"]["task"]["type"], "string");
        assert!(schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .all(|key| { schema["properties"].get(key.as_str().unwrap()).is_some() }));
        assert!(t["annotations"]["readOnlyHint"].is_boolean());
        assert_eq!(
            t["annotations"]["destructiveHint"],
            t["name"].as_str().unwrap().starts_with("remove_")
        );
    }
    let v = Vault::default();
    for args in [
        json!({"address":"example.test","port":65536}),
        json!({"address":"example.test","port":-2}),
        json!({"address":"example.test","port":0}),
        json!({"address":"bad\nHost injected"}),
        json!({"address":"host.test","auth":"none","identity":"key"}),
        json!({"address":"host.test","password":"","auth":"none"}),
        json!({"address":"host.test","auth":"agent"}),
        json!({"address":"host.test","trustProxy":true}),
        json!({"address":"host.test","tags":["valid",1]}),
        json!({"address":"host.test","username":"\u{202e}hidden"}),
    ] {
        assert!(prepare(&v, "add_host", &args).is_err());
    }
    assert!(prepare(&v, "unknown", &json!({})).is_err());
    assert!(prepare(
        &v,
        "add_identity",
        &json!({"name":"key","private_key":"/example/key"})
    )
    .is_err());
    assert!(prepare(
        &v,
        "add_identity",
        &json!({"name":"key","generate":true,"private_key":"x"})
    )
    .is_err());
}

#[test]
fn query_intersection_target_union_and_ambiguity() -> Result<()> {
    let mut v = fixture()?;
    let list = prepare(
        &v,
        "list_hosts",
        &json!({"group":"PROD","tag":"blue","query":"WEB"}),
    )?;
    assert_eq!(list.host_names, ["Web 1"]);
    let args = json!({"targets":{"hosts":["app.test","Web 2"],"group":"prod","tag":"blue"},"command":"true","sudo":true,"timeout":7,"concurrency":2});
    let plan = prepare(&v, "run_command", &args)?;
    assert_eq!(plan.host_names, ["Web 2", "Web 1", "Cache"]);
    assert!(plan.detail.starts_with("sudo -n "));
    assert!(plan.summary.contains("7 s"));
    assert!(plan.targets[0].contains("root@app.test:22"));
    for bad in [
        json!({"targets":{},"command":"true"}),
        json!({"targets":{"hosts":["unknown"]},"command":"true"}),
        json!({"targets":{"all":true},"command":"  "}),
        json!({"targets":{"all":true},"command":"true","timeout":0}),
        json!({"targets":{"all":true},"command":"true","concurrency":33.5}),
        json!({"targets":{"all":true},"command":"true","sudo":"false"}),
        json!({"targets":{"all":true,"tags":["blue"]},"command":"true"}),
        json!({"targets":{"all":true},"command":"echo \u{202e}hidden"}),
    ] {
        assert!(prepare(&v, "run_command", &bad).is_err());
    }
    apply(
        &mut v,
        "add_host",
        json!({"name":"web 2","address":"other.test"}),
    )?;
    assert!(prepare(&v, "get_host", &json!({"host":"WEB 2"})).is_err());
    let id = &v.catalog.hosts[1].id;
    assert_eq!(prepare(&v, "get_host", &json!({"host":id}))?.hosts[0], *id);
    Ok(())
}

#[test]
fn more_than_one_worker_pool_of_servers_can_be_selected() -> Result<()> {
    let mut v = Vault::default();
    for i in 0..40 {
        apply(
            &mut v,
            "add_host",
            json!({"address":format!("host{i}.test")}),
        )?;
    }
    assert_eq!(
        prepare(
            &v,
            "run_command",
            &json!({"command":"true","targets":{"all":true}})
        )?
        .hosts
        .len(),
        40
    );
    assert_eq!(prepare(&v, "get_metrics", &json!({}))?.hosts.len(), 40);
    Ok(())
}

#[test]
fn partial_edits_and_secret_lifecycle() -> Result<()> {
    let mut v = Vault::default();
    let secret = Uuid::new_v4().to_string();
    let args =
        json!({"address":"test.example","password":secret,"group":"test","comment":"original"});
    let before = prepare(&v, "add_host", &args)?;
    assert!(before.require_once);
    assert!(!before.detail.contains(&secret));
    assert!(v.catalog.hosts.is_empty());
    let result = apply(&mut v, "add_host", args)?;
    assert!(!result.to_string().contains(&secret));
    assert_eq!(result["username"], "root");
    assert_eq!(result["port"], 22);
    let id = &v.catalog.hosts[0].id.clone();
    let update = apply(&mut v, "update_host", json!({"host":id,"name":"Renamed"}))?;
    assert_eq!(update["comment"], "original");
    assert_eq!(update["group"], "test");
    assert!(v.credentials[id].value == secret);
    assert!(prepare(
        &v,
        "run_command",
        &json!({"targets":{"all":true},"command":secret})
    )
    .is_err());
    let edit = prepare(
        &v,
        "update_host",
        &json!({"host":id,"address":"new.example"}),
    )?;
    assert!(edit.require_once);
    assert!(edit.detail.contains("keepExistingLoginForNewTarget"));
    let clear = apply(&mut v, "update_host", json!({"host":id,"auth":"none"}))?;
    assert_eq!(clear["auth"], "none");
    assert!(!v.credentials.contains_key(id));
    Ok(())
}

#[test]
fn host_protocol_capabilities_are_editable_after_creation() -> Result<()> {
    let mut v = Vault::default();
    let added = apply(
        &mut v,
        "add_host",
        json!({
            "address":"switch.test",
            "auth":"none",
            "protocol":"ssh",
            "protocols":["ssh","telnet"]
        }),
    )?;
    assert_eq!(added["protocol"], "ssh");
    assert_eq!(added["protocols"], json!(["ssh", "telnet"]));
    let changed = apply(
        &mut v,
        "update_host",
        json!({"host":"switch.test","protocols":["ssh","telnet","vnc"]}),
    )?;
    assert_eq!(changed["protocols"], json!(["ssh", "telnet", "vnc"]));
    assert!(prepare(
        &v,
        "update_host",
        &json!({"host":"switch.test","protocols":[]})
    )
    .is_err());
    Ok(())
}

#[test]
fn identity_creation_import_and_removal() -> Result<()> {
    let mut v = fixture()?;
    let response = apply(
        &mut v,
        "add_identity",
        json!({"name":"Test key","generate":true}),
    )?;
    let id = response["id"].as_str().unwrap().to_owned();
    assert_eq!(response["kind"], "key");
    assert_eq!(response["keyType"], "ed25519");
    assert!(!response.to_string().contains("PRIVATE KEY"));
    let public = &response["publicKey"];
    let raw = v.credentials[&id].clone();
    assert!(!v.catalog.identities[0].automatic);
    let second = apply(
        &mut v,
        "add_identity",
        json!({"name":"Copy","private_key":raw.value,"public_key":public}),
    )?;
    assert_eq!(&second["publicKey"], public);
    let host = apply(
        &mut v,
        "update_host",
        json!({"host":"Web 1","identity":"TEST KEY"}),
    )?;
    assert_eq!(host["identity"], "Test key");
    assert_eq!(host["auth"], "key");
    let users = records::identity_info(&v, &v.catalog.identities[0]);
    assert_eq!(users["usedBy"], json!(["Web 1"]));
    let remove = prepare(&v, "remove_identity", &json!({"identity":id}))?;
    assert!(remove.require_once);
    assert_eq!(remove.host_names, ["Web 1"]);
    apply(&mut v, "remove_identity", json!({"identity":id}))?;
    assert!(v.catalog.hosts[0].auth == Auth::Pending);
    assert!(v.catalog.hosts[0].identity.is_empty());
    assert!(!v.credentials.contains_key(&id));
    assert!(v.login(&v.catalog.hosts[0].id).is_err());
    Ok(())
}

#[test]
fn startup_changes_and_proxy_use_require_individual_review() -> Result<()> {
    let mut v = fixture()?;
    let snippet = apply(
        &mut v,
        "add_snippet",
        json!({"name":"Inspect","code":"echo test","comment":"Diagnostic"}),
    )?;
    let id = snippet["id"].as_str().unwrap().to_owned();
    v.catalog.hosts[0].startup.clone_from(&id);
    let args = json!({"snippet":"INSPECT","code":"echo changed"});
    let change = prepare(&v, "update_snippet", &args)?;
    assert!(change.require_once);
    assert_eq!(change.host_names, ["Web 1"]);
    apply(&mut v, "update_snippet", args)?;
    assert_eq!(
        records::matching_snippets(&v, "diagnostic")[0]["code"],
        "echo changed"
    );
    let run = json!({"snippet":id,"targets":{"hosts":["web.test"]}});
    let initial = prepare(&v, "run_snippet", &run)?;
    assert_eq!(initial.detail, "sh -c 'echo changed'");
    apply(
        &mut v,
        "update_host",
        json!({"host":"web.test","proxy_command":"proxy %h %p"}),
    )?;
    let proxied = prepare(&v, "run_snippet", &run)?;
    assert!(proxied.require_once);
    assert!(proxied.targets[0].contains("ProxyCommand proxy %h %p"));
    assert!(v.login(&v.catalog.hosts[0].id).is_err());
    assert!(prepare(&v, "get_metrics", &json!({}))?.require_once);
    apply(&mut v, "remove_snippet", json!({"snippet":id}))?;
    assert!(v.catalog.hosts[0].startup.is_empty());
    Ok(())
}

#[test]
fn deleting_a_server_keeps_its_rules_without_reconnecting() -> Result<()> {
    let mut v = fixture()?;
    let args = json!({"host":"cache.test","direction":"remote","bind_port":0,"target_host":"localhost","target_port":80});
    assert!(prepare(&v, "add_port_forward", &args)?.require_once);
    let record = apply(&mut v, "add_port_forward", args)?;
    assert_eq!(record["direction"], "remote");
    assert_eq!(record["running"], false);
    let arg = json!({"forward":record["id"]});
    let start = prepare(&v, "start_port_forward", &arg)?;
    assert!(start.require_once);
    assert!(start.detail.contains("from this computer"));
    let stop = prepare(&v, "stop_port_forward", &arg)?;
    assert_eq!(start.hosts, stop.hosts);
    let host_args = json!({"host":"Cache"});
    let remove = prepare(&v, "remove_host", &host_args)?;
    assert!(remove.detail.contains("localhost:80"));
    assert!(remove.require_once);
    let removed = apply(&mut v, "remove_host", host_args)?;
    assert_eq!(v.catalog.hosts.len(), 2);
    assert_eq!(removed["retainedForwards"], json!([record["id"]]));
    assert_eq!(v.catalog.forwards.len(), 1);
    assert!(v.catalog.forwards[0].host.is_empty());
    apply(
        &mut v,
        "add_host",
        json!({"address":"cache.test","name":"Cache"}),
    )?;
    assert!(prepare(&v, "start_port_forward", &arg).is_err());
    assert!(prepare(&v, "remove_port_forward", &arg)?.require_once);
    apply(&mut v, "remove_port_forward", arg.clone())?;
    assert!(v.catalog.forwards.is_empty());
    assert!(prepare(&v, "remove_port_forward", &arg).is_err());
    Ok(())
}

#[test]
fn ssh_export_and_external_reports() -> Result<()> {
    let mut v = fixture()?;
    apply(
        &mut v,
        "update_host",
        json!({"host":"Web 2","proxy_command":"proxy %h %p","port":2200}),
    )?;
    let hosts = records::optional_hosts(&v, &json!({"hosts":["Web 2","Web 1"]}))?;
    let config = records::export(&v, &hosts)?;
    let text = config.as_str().unwrap();
    assert!(text.starts_with("Host web-2\n    HostName app.test\n    Port 2200\n    User root\n    ProxyCommand proxy %h %p"));
    assert!(text.contains("Host web-1"));
    let activity = prepare(
        &v,
        "log_activity",
        &json!({"hosts":["web.test","Cache"],"summary":"Maintenance","details":"External","commands":["echo one","echo two"]}),
    )?;
    assert_eq!(activity.summary, "Maintenance");
    assert_eq!(activity.detail, "External\n\n$ echo one\n$ echo two");
    assert_eq!(activity.host_names, ["Web 1", "Cache"]);
    v.catalog.hosts[0].proxy = "proxy\nHost injected".into();
    assert!(records::export(&v, &[&v.catalog.hosts[0]]).is_err());
    Ok(())
}

#[test]
fn approved_snapshot_cannot_overwrite_a_changed_destination_or_key() -> Result<()> {
    let v = fixture()?;
    let plan = prepare(&v, "get_host", &json!({"host":"Web 1"}))?;
    let mut target = v.clone();
    target.catalog.hosts[0].address = "other.test".into();
    assert!(scope::execution(&v, &target, &plan).is_err());
    let mut key = v.clone();
    key.credentials
        .insert(v.catalog.hosts[0].id.clone(), Credential::default());
    assert!(scope::execution(&v, &key, &plan).is_err());
    let mut trust = v.clone();
    trust.edit(
        Edit::Trust {
            username: None,
            id: v.catalog.hosts[0].id.clone(),
            endpoint: v.catalog.hosts[0].endpoint(),
            fingerprint: crate::keys::fingerprint(b"synthetic"),
        },
        None,
    )?;
    assert!(scope::execution(&v, &trust, &plan).is_err());
    Ok(())
}

#[test]
fn credentials_stay_out_of_public_fields() -> Result<()> {
    let mut v = fixture()?;
    let secret = Uuid::new_v4().to_string();
    for args in [
        json!({"address":"host.test","password":secret,"name":secret}),
        json!({"address":"host.test","password":secret,"tags":["blue",secret]}),
        json!({"address":"host.test","password":secret,"proxy_command":format!("helper {secret}")}),
    ] {
        assert!(prepare(&v, "add_host", &args).is_err());
    }
    assert!(prepare(
        &v,
        "add_identity",
        &json!({"name":"Key","generate":true,"group":secret,"passphrase":secret})
    )
    .is_err());
    apply(
        &mut v,
        "add_host",
        json!({"address":"host.test","password":secret}),
    )?;
    assert!(prepare(
        &v,
        "add_snippet",
        &json!({"name":"Test","code":"echo ok","comment":secret})
    )
    .is_err());
    assert!(prepare(&v, "update_host", &json!({"host":"Cache","name":secret})).is_err());
    Ok(())
}

#[test]
fn auto_login_never_claims_to_be_root() -> Result<()> {
    let mut v = fixture()?;
    v.catalog.hosts[0].auth = Auth::Auto;
    v.catalog.hosts[0].username.clear();
    let h = &v.catalog.hosts[0];
    let export = records::export(&v, &[h])?;
    assert!(!export.as_str().unwrap().contains("User root"));
    let request = prepare(&v, "get_host", &json!({"host":"Web 1"}))?;
    assert!(request.targets[0].contains("[auto]@web.test"));
    let update = apply(&mut v, "update_host", json!({"host":"Web 1","auth":"none"}))?;
    assert_eq!(update["username"], "root");
    Ok(())
}

#[test]
fn forwarding_reviews_the_ssh_endpoint_of_a_multi_protocol_host() -> Result<()> {
    use crate::store::{HostConnection, Protocol};
    let mut v = fixture()?;
    let h = v
        .catalog
        .hosts
        .iter_mut()
        .find(|h| h.address == "web.test")
        .unwrap();
    h.protocol = Protocol::Ftp;
    h.port = 21;
    h.protocols = vec![Protocol::Ftp, Protocol::Ssh];
    h.connections = vec![HostConnection {
        protocol: Protocol::Ssh,
        port: 2222,
        username: Some("tunnel".into()),
        ..Default::default()
    }];
    let plan = prepare(
        &v,
        "add_port_forward",
        &json!({
            "host":"web.test", "bind_port":0, "target_host":"app.test","target_port":80
        }),
    )?;
    assert!(plan.targets[0].contains("tunnel@web.test:2222"));
    Ok(())
}

#[test]
fn forward_status_reports_only_live_listeners() -> Result<()> {
    let mut v = fixture()?;
    let rule = apply(
        &mut v,
        "add_port_forward",
        json!({"host":"web.test","bind_port":0,"target_host":"app.test","target_port":80}),
    )?;
    let selected = records::forward(&v, rule["id"].as_str().unwrap())?;
    let mut status = forward::Status {
        id: selected.id.clone(),
        state: forward::Stage::Running,
        port: Some(10022),
        error: None,
    };
    let running = records::forward_info(&v, selected, Some(&status));
    assert_eq!(running["bindPort"], 10022);
    assert_eq!(running["configuredBindPort"], 0);
    assert_eq!(running["running"], true);
    status.state = forward::Stage::Stopping;
    let stopping = records::forward_info(&v, selected, Some(&status));
    assert_eq!(stopping["running"], false);
    assert_eq!(stopping["state"], "stopping");
    apply(&mut v, "remove_port_forward", json!({"forward":rule["id"]}))?;
    assert!(v.catalog.forwards.is_empty());
    Ok(())
}

#[test]
fn timestamps_and_indexes_do_not_trust_malformed_data() {
    assert_eq!(records::timestamp(0), None);
    assert_eq!(records::timestamp(u64::MAX), None);
    assert_eq!(
        records::timestamp(1000).as_deref(),
        Some("1970-01-01T00:00:01Z")
    );
    let vault = Vault::default();
    assert!(prepare(&vault, "list_snippets", &Value::Null).is_err());
    assert!(prepare(
        &vault,
        "add_snippet",
        &json!({"name":"A\nB","code":"echo ok"})
    )
    .is_err());
    assert!(prepare(
        &vault,
        "add_host",
        &json!({"address":"test.example","tags":["A\nB"]})
    )
    .is_err());
}

#[test]
fn legacy_selectors_are_bound_and_checked_before_approval() -> Result<()> {
    let v = fixture()?;
    let plan = prepare(
        &v,
        "run_command",
        &json!({
            "hosts":"web.test","tag":"blue","command":"echo hello\r\necho world",
            "timeout":"120","concurrency":"55"
        }),
    )?;
    assert_eq!(plan.host_names, ["Web 1", "Cache"]);
    assert_eq!(plan.detail, "sh -c 'echo hello\necho world'");
    assert!(plan.summary.contains("120 s · concurrency 32"));
    let one = prepare(
        &v,
        "run_command",
        &json!({
            "targets":{"host":["Web 2","Cache"],"hosts":"Cache"},"command":"true","concurrency":-1
        }),
    )?;
    assert_eq!(one.host_names, ["Cache", "Web 2"]);
    assert!(one.summary.ends_with("concurrency 1"));
    for bad in [
        json!({"host":"Cache","targets":{"all":true},"command":"true"}),
        json!({"host":"Cache","command":"a\rb"}),
        json!({"host":"Cache","command":"true","timeout":"0"}),
        json!({"host":"Cache","command":"true","timeout":"86401"}),
        json!({"host":"Cache","command":"true","concurrency":"8.0"}),
        json!({"targets":{"host":false,"all":true},"command":"true"}),
        json!({"targets":{"host":"Web 2","typo":"Cache"},"command":"true"}),
    ] {
        assert!(prepare(&v, "run_command", &bad).is_err());
    }
    let metrics = prepare(&v, "get_metrics", &json!({"hosts":"Cache"}))?;
    assert_eq!(metrics.host_names, ["Cache"]);
    let report = prepare(
        &v,
        "log_activity",
        &json!({"hosts":"Web 2","summary":"Ok","commands":"echo x\r\necho y"}),
    )?;
    assert_eq!(report.detail, "$ echo x\necho y");
    assert!(prepare(&v, "get_metrics", &json!({"hosts":false})).is_err());
    Ok(())
}

#[test]
fn snippet_drafts_windows_lines_and_script_limits() -> Result<()> {
    let mut v = fixture()?;
    let run = json!({"snippet":"Draft","host":"Cache"});
    apply(&mut v, "add_snippet", json!({"name":"Draft","code":""}))?;
    assert!(prepare(&v, "run_snippet", &run).is_err());
    let code = format!("# {}\r\necho ok\r\n", "注".repeat(50000));
    let saved = apply(
        &mut v,
        "update_snippet",
        json!({"snippet":"Draft","code":code}),
    )?;
    assert_eq!(saved["code"], code.replace("\r\n", "\n"));
    v.catalog.snippets[0].code = code;
    let plan = prepare(&v, "run_snippet", &run)?;
    assert!(plan.detail.ends_with("\necho ok\n"));
    assert!(!plan.detail.contains('\r'));
    let over = "x".repeat(schema::SCRIPT_LIMIT + 1);
    assert!(prepare(&v, "run_command", &json!({"host":"Cache","command":over})).is_err());
    assert!(prepare(
        &v,
        "update_snippet",
        &json!({"snippet":"Draft","code":over})
    )
    .is_err());
    apply(
        &mut v,
        "update_snippet",
        json!({"snippet":"Draft","code":" \t"}),
    )?;
    assert!(prepare(&v, "run_snippet", &run).is_err());
    Ok(())
}

#[test]
fn host_compatibility_does_not_silently_switch_authentication() -> Result<()> {
    let mut v = fixture()?;
    let edited = apply(
        &mut v,
        "update_host",
        json!({
            "host":"Cache","address":"","username":"demo_legacy","tags":"one, two， three, ","port":"2022"
        }),
    )?;
    assert_eq!(edited["address"], "cache.test");
    assert_eq!(edited["port"], 2022);
    assert_eq!(edited["tags"], json!(["one", "two", "three"]));
    assert!(prepare(&v, "list_hosts", &json!({"query":"demo_legacy"}))?
        .hosts
        .is_empty());
    assert_eq!(
        prepare(
            &v,
            "list_hosts",
            &json!({"query":"demo_legacy","include_username":true})
        )?
        .host_names,
        ["Cache"]
    );
    assert!(prepare(&v, "add_host", &json!({"address":"","port":"22"})).is_err());
    assert!(prepare(&v, "add_host", &json!({"address":"test","port":"65536"})).is_err());
    assert!(prepare(
        &v,
        "update_host",
        &json!({"host":"Cache","identity":"key","password":"x"})
    )
    .is_err());
    apply(
        &mut v,
        "add_host",
        json!({"name":"Other","address":"CACHE.test"}),
    )?;
    assert_eq!(records::host(&v, "cache.test")?.name, "Cache");
    assert_eq!(records::host(&v, "CACHE.test")?.name, "Other");
    assert!(records::host(&v, "Cache.Test").is_err());
    Ok(())
}

#[test]
fn key_type_can_be_inferred_without_returning_a_saved_private_key() -> Result<()> {
    let mut v = fixture()?;
    apply(
        &mut v,
        "add_identity",
        json!({"name":"Legacy","generate":true}),
    )?;
    apply(
        &mut v,
        "update_host",
        json!({"host":"Cache","identity":"Legacy"}),
    )?;
    v.catalog.identities[0].public_key.clear();
    let identity = &v.catalog.identities[0];
    let secret = v.credentials[&identity.id].clone();
    let info = records::identity_info(&v, identity);
    assert_eq!(info["keyType"], "ed25519");
    assert!(info["publicKey"].is_null());
    assert!(!info.to_string().contains("PRIVATE KEY"));
    let linked = records::host_info(&v, records::host(&v, "Cache")?);
    assert_eq!(linked["keyType"], "ed25519");
    v.catalog.hosts[0].auth = Auth::Key;
    v.credentials.insert(v.catalog.hosts[0].id.clone(), secret);
    let direct = records::host_info(&v, &v.catalog.hosts[0]);
    assert_eq!(direct["keyType"], "ed25519");
    assert!(!direct.to_string().contains("PRIVATE KEY"));
    Ok(())
}

#[test]
fn identity_import_rejects_mismatch_and_discards_comments() -> Result<()> {
    let mut v = Vault::default();
    let (secret, public) = crate::keys::generate_ed25519(String::new())?;
    let (_, unrelated) = crate::keys::generate_ed25519(String::new())?;
    let mut args = json!({"name":"Import","private_key":secret.value,"public_key":unrelated});
    assert!(apply(&mut v, "add_identity", args.clone()).is_err());
    assert!(v.catalog.identities.is_empty() && v.credentials.is_empty());
    args["public_key"] = json!(format!("{public} untrusted-comment"));
    let info = apply(&mut v, "add_identity", args)?;
    assert_eq!(info["publicKey"], public);
    assert!(!info.to_string().contains("PRIVATE KEY"));
    assert!(!info.to_string().contains("untrusted-comment"));
    Ok(())
}

#[test]
fn export_uses_distinct_aliases_for_the_same_display_name() -> Result<()> {
    let mut v = fixture()?;
    v.catalog.hosts[1].name = "Web 1".into();
    let hosts = records::optional_hosts(&v, &json!({"hosts":["web.test","app.test","web.test"]}))?;
    let config = records::export(&v, &hosts)?;
    let config = config.as_str().unwrap();
    assert_eq!(config.matches("Host ").count(), 2);
    assert!(config.contains("Host web-1-2\n    HostName app.test"));
    Ok(())
}
