use super::*;
use std::fs;

// No test invokes the operating system Trash or touches a real server.
struct Fixture {
    _root: tempfile::TempDir,
    from: Pane,
    to: Pane,
    bin: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let folder = |name: &str| -> Result<Pane> {
            let path = root.path().join(name);
            fs::create_dir(&path)?;
            Pane::local(&path)
        };
        Ok(Self {
            from: folder("from")?,
            to: folder("to")?,
            bin: folder("trash")?.path,
            _root: root,
        })
    }

    fn trash(&self, paths: &[PathBuf]) -> Result<()> {
        for path in paths {
            local::rename(path, &self.bin.join(name_of(path)?))?;
        }
        Ok(())
    }

    fn transfer(&self, name: &str, collision: Collision, moving: bool) -> Result<Option<String>> {
        transfer::run(
            &self.from,
            &self.to,
            name,
            collision,
            moving,
            &|paths| self.trash(paths),
            &mut |_| Ok(()),
        )
    }

    fn assert_clean(&self) -> Result<()> {
        assert!(!self
            .to
            .listing()?
            .entries
            .iter()
            .any(|item| item.name.starts_with(".tamiox-transfer-")));
        Ok(())
    }
}

#[test]
fn names_modes_and_special_files() -> Result<()> {
    for bad in ["", ".", "..", "a/b", "a\\b", "a\0b"] {
        assert!(safe_name(bad).is_err());
    }
    assert_eq!(permissions(0o755, true, false), "drwxr-xr-x");
    assert_eq!(permissions(0o777, false, true), "lrwxrwxrwx");
    assert_eq!(permissions(0o7644, false, false), "-rwSr-Sr-T");
    assert_eq!(permissions(0o6755, false, false), "-rwsr-sr-x");
    let fx = Fixture::new()?;
    fs::write(fx.from.path.join(".配置"), "test")?;
    #[cfg(unix)]
    let _socket = std::os::unix::net::UnixListener::bind(fx.from.path.join("socket"))?;
    let listing = fx.from.listing()?;
    assert_eq!(listing.entries.len(), 1);
    let item = &listing.entries[0];
    assert!(item.hidden);
    assert_eq!(item.name, ".配置");
    assert_eq!(item.size, 4);
    assert_eq!(item.permissions.len(), 10);
    assert!(serde_json::to_value(item)?.get("stamp").is_none());
    Ok(())
}

#[test]
fn dropped_paths_use_canonical_parents_and_reject_relative_paths() -> Result<()> {
    let fx = Fixture::new()?;
    let file = fx.from.path.join("summary.txt");
    fs::write(&file, "hello")?;
    let path = fx.from.display(&file);
    let items = sources(vec![path.clone(), path])?;
    assert_eq!(items.len(), 1);
    assert!(items[0].from.host.is_none());
    assert_eq!(items[0].from.path, fx.from.display(&fx.from.path));
    assert_eq!(items[0].entry.name, "summary.txt");
    assert!(sources(vec!["relative/path".into()]).is_err());
    Ok(())
}

#[test]
fn batch_delete_checks_every_name_before_trashing_anything() -> Result<()> {
    let fx = Fixture::new()?;
    fs::write(fx.from.path.join("first"), "keep")?;
    fs::create_dir(fx.from.path.join("folder"))?;
    fs::write(fx.from.path.join("folder/inside"), "nested")?;
    let trash = |paths: &[PathBuf]| fx.trash(paths);
    let invalid = ["first".to_owned(), "../outside".to_owned()];
    let check = || Ok(());
    assert!(fx.from.delete(&invalid, &trash, &check).is_err());
    assert!(fx.from.path.join("first").exists());
    assert!(fx
        .from
        .delete(&["first".into(), "gone".into()], &trash, &check)
        .is_err());
    assert!(fx.from.path.join("first").exists());
    fx.from.delete(
        &["first".into(), "folder".into(), "first".into()],
        &trash,
        &check,
    )?;
    assert_eq!(fs::read(fx.bin.join("folder/inside"))?, b"nested");
    assert_eq!(fs::read(fx.bin.join("first"))?, b"keep");
    assert!(fx.from.listing()?.entries.is_empty());
    Ok(())
}

#[test]
fn default_and_skip_never_overwrite_and_keep_both_numbers_before_extension() -> Result<()> {
    let fx = Fixture::new()?;
    let name = "notes.txt";
    fs::write(fx.from.path.join(name), "new")?;
    fs::write(fx.to.path.join(name), "old")?;
    assert!(fx.transfer(name, Collision::Fail, false).is_err());
    assert!(fx.transfer(name, Collision::Skip, false)?.is_none());
    assert!(fx
        .from
        .rename(&fx.from.path.join(name), &fx.to.path.join(name))
        .is_err());
    for n in 2..=3 {
        let target = fx.transfer(name, Collision::KeepBoth, false)?.unwrap();
        assert_eq!(target, format!("notes {n}.txt"));
        assert_eq!(fs::read(fx.to.path.join(target))?, b"new");
    }
    assert_eq!(fs::read(fx.to.path.join(name))?, b"old");
    fx.assert_clean()
}

#[test]
fn same_folder_keep_both_copies_dotfiles_and_dotted_folders() -> Result<()> {
    let fx = Fixture::new()?;
    fs::create_dir(fx.from.path.join("site.v2"))?;
    fs::write(fx.from.path.join("site.v2/post"), "new")?;
    fs::write(fx.from.path.join(".bashrc"), "test")?;
    for name in ["site.v2", ".bashrc"] {
        let copy = |mode| {
            transfer::run(
                &fx.from,
                &fx.from,
                name,
                mode,
                false,
                &|_| panic!(),
                &mut |_| Ok(()),
            )
        };
        assert!(copy(Collision::Replace).is_err());
        assert_eq!(copy(Collision::KeepBoth)?, Some(format!("{name} 2")));
    }
    assert_eq!(fs::read(fx.from.path.join("site.v2 2/post"))?, b"new");
    Ok(())
}

#[test]
fn recursive_merge_counts_bytes_and_preserves_unrelated_files() -> Result<()> {
    let fx = Fixture::new()?;
    let src = fx.from.path.join("project");
    let dst = fx.to.path.join("project");
    fs::create_dir_all(src.join("src/empty"))?;
    fs::create_dir_all(dst.join("src"))?;
    fs::write(src.join("src/main.rs"), "new")?;
    fs::write(src.join(".config"), "test")?;
    fs::write(dst.join("src/main.rs"), "old")?;
    fs::write(dst.join("src/extra"), "extra")?;
    let (mut total, mut sent) = (0, 0);
    transfer::run(
        &fx.from,
        &fx.to,
        "project",
        Collision::Merge,
        false,
        &|paths| fx.trash(paths),
        &mut |event| {
            match event {
                Pulse::Total(n) => total = n,
                Pulse::Bytes(n) => sent += n,
                _ => (),
            }
            Ok(())
        },
    )?;
    assert_eq!((total, sent), (7, 7));
    assert!(dst.join("src/empty").is_dir());
    assert_eq!(fs::read(dst.join(".config"))?, b"test");
    assert_eq!(fs::read(dst.join("src/main.rs"))?, b"new");
    assert_eq!(fs::read(dst.join("src/extra"))?, b"extra");
    assert_eq!(fs::read(fx.bin.join("main.rs"))?, b"old");
    fx.assert_clean()
}

#[test]
fn replace_across_kinds_and_move_whole_folder() -> Result<()> {
    let fx = Fixture::new()?;
    let src = fx.from.path.join("project");
    let dst = fx.to.path.join("project");
    fs::create_dir(&src)?;
    fs::write(src.join("test"), "payload")?;
    fs::write(&dst, "old file")?;
    assert!(fx.transfer("project", Collision::Merge, false).is_err());
    fx.transfer("project", Collision::Replace, true)?;
    assert!(!src.exists());
    assert_eq!(fs::read(dst.join("test"))?, b"payload");
    assert_eq!(fs::read(fx.bin.join("project"))?, b"old file");
    fx.assert_clean()
}

#[test]
fn cancellation_during_copy_and_commit_leaves_the_original_in_place() -> Result<()> {
    for during_copy in [true, false] {
        let fx = Fixture::new()?;
        let name = "data";
        let src = fx.from.path.join(name);
        let dst = fx.to.path.join(name);
        fs::write(&src, vec![0x45; 512 * 1024])?;
        fs::write(&dst, "original")?;
        let result = transfer::run(
            &fx.from,
            &fx.to,
            name,
            Collision::Replace,
            false,
            &|_| panic!(),
            &mut |event| {
                if (during_copy && matches!(event, Pulse::Bytes(_)))
                    || (!during_copy && !dst.exists())
                {
                    bail!("Cancelled");
                }
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err().to_string(), "Cancelled");
        assert_eq!(fs::read(&dst)?, b"original");
        assert_eq!(src.metadata()?.len(), 512 * 1024);
        fx.assert_clean()?;
    }
    Ok(())
}

#[test]
fn cancellation_halfway_through_a_merge_restores_every_old_item() -> Result<()> {
    let fx = Fixture::new()?;
    let src = fx.from.path.join("folder");
    let dst = fx.to.path.join("folder");
    fs::create_dir(&src)?;
    fs::create_dir(&dst)?;
    for name in ["one", "two", "three"] {
        fs::write(src.join(name), "incoming")?;
        fs::write(dst.join(name), "original")?;
    }
    let result = transfer::run(
        &fx.from,
        &fx.to,
        "folder",
        Collision::Merge,
        false,
        &|_| panic!(),
        &mut |_| {
            for item in fs::read_dir(&dst)? {
                if fs::read(item?.path())? == b"incoming" {
                    bail!("Cancelled");
                }
            }
            Ok(())
        },
    );
    assert_eq!(result.unwrap_err().to_string(), "Cancelled");
    for name in ["one", "two", "three"] {
        assert_eq!(fs::read(dst.join(name))?, b"original");
    }
    fx.assert_clean()
}

#[cfg(windows)]
#[test]
fn rollback_accepts_a_tunneled_creation_time() -> Result<()> {
    use std::os::windows::fs::FileTimesExt;
    let fx = Fixture::new()?;
    let dst = fx.to.path.join("item");
    fs::write(&dst, "original")?;
    fs::write(fx.from.path.join("item"), "incoming")?;
    let result = transfer::run(
        &fx.from,
        &fx.to,
        "item",
        Collision::Replace,
        false,
        &|_| panic!(),
        &mut |_| {
            if dst.exists() && fs::read(&dst)? == b"incoming" {
                // Force the timestamp change even if the volume's tunnel cache is disabled.
                let file = fs::OpenOptions::new().write(true).open(&dst)?;
                file.set_times(fs::FileTimes::new().set_created(std::time::UNIX_EPOCH))?;
                bail!("Cancelled");
            }
            Ok(())
        },
    );
    assert_eq!(result.unwrap_err().to_string(), "Cancelled");
    assert_eq!(fs::read(&dst)?, b"original");
    fx.assert_clean()
}

#[test]
fn rollback_preserves_a_replacement_with_matching_size_and_timestamps() -> Result<()> {
    let fx = Fixture::new()?;
    let dst = fx.to.path.join("item");
    let previous = fx.to.path.join("moved");
    fs::write(&dst, "original")?;
    fs::write(fx.from.path.join("item"), "incoming")?;
    let result = transfer::run(
        &fx.from,
        &fx.to,
        "item",
        Collision::Replace,
        false,
        &|_| panic!(),
        &mut |_| {
            if dst.exists() && fs::read(&dst)? == b"incoming" {
                let metadata = fs::metadata(&dst)?;
                let times = fs::FileTimes::new().set_modified(metadata.modified()?);
                #[cfg(windows)]
                let times = {
                    use std::os::windows::fs::FileTimesExt;
                    times.set_created(metadata.created()?)
                };
                fs::rename(&dst, &previous)?;
                fs::write(&dst, "external")?;
                fs::OpenOptions::new()
                    .write(true)
                    .open(&dst)?
                    .set_times(times)?;
                bail!("Cancelled");
            }
            Ok(())
        },
    );
    let stage = fx
        .to
        .listing()?
        .entries
        .into_iter()
        .find(|entry| entry.name.starts_with(".tamiox-transfer-"))
        .context("Missing recovery folder")?
        .name;
    assert!(result.unwrap_err().to_string().contains(&stage));
    assert_eq!(fs::read(&dst)?, b"external");
    assert_eq!(fs::read(&previous)?, b"incoming");
    assert_eq!(
        fs::read(fx.to.path.join(stage).join("old-0/item"))?,
        b"original"
    );
    Ok(())
}

#[test]
fn changed_target_aborts_replace_without_trashing_the_new_file() -> Result<()> {
    let fx = Fixture::new()?;
    let name = "project";
    let dst = fx.to.path.join(name);
    fs::write(fx.from.path.join(name), "incoming")?;
    fs::write(&dst, "before")?;
    let result = transfer::run(
        &fx.from,
        &fx.to,
        name,
        Collision::Replace,
        false,
        &|_| panic!(),
        &mut |event| {
            if let Pulse::Bytes(_) = event {
                fs::write(&dst, "created by another program")?;
            }
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(&dst)?, b"created by another program");
    fx.assert_clean()
}

#[test]
fn failed_trash_operation_preserves_the_backup() -> Result<()> {
    let fx = Fixture::new()?;
    fs::write(fx.from.path.join("item"), "incoming")?;
    fs::write(fx.to.path.join("item"), "old")?;
    let result = transfer::run(
        &fx.from,
        &fx.to,
        "item",
        Collision::Replace,
        false,
        &|_| bail!("Trash unavailable"),
        &mut |_| Ok(()),
    );
    let stage = fs::read_dir(&fx.to.path)?
        .filter_map(Result::ok)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".tamiox-transfer-")
        })
        .context("Missing recovery folder")?
        .path();
    assert!(result
        .unwrap_err()
        .to_string()
        .contains(&fx.to.display(&stage)));
    assert_eq!(fs::read(stage.join("old-0/item"))?, b"old");
    assert_eq!(fs::read(fx.to.path.join("item"))?, b"incoming");
    Ok(())
}

#[test]
fn simultaneous_copies_never_clobber_each_other() -> Result<()> {
    let fx = Fixture::new()?;
    let name = "notes.txt";
    fs::write(fx.from.path.join(name), "incoming")?;
    fs::write(fx.to.path.join(name), "original")?;
    std::thread::scope(|scope| {
        let copies = (0..5)
            .map(|_| scope.spawn(|| fx.transfer(name, Collision::KeepBoth, false)))
            .collect::<Vec<_>>();
        for copy in copies {
            copy.join().unwrap().unwrap();
        }
    });
    assert_eq!(fs::read(fx.to.path.join(name))?, b"original");
    for n in 2..=6 {
        assert_eq!(
            fs::read(fx.to.path.join(format!("notes {n}.txt")))?,
            b"incoming"
        );
    }
    fx.assert_clean()
}

#[test]
fn no_recursive_self_copy_or_ancestor_replacement() -> Result<()> {
    let fx = Fixture::new()?;
    let nested = fx.from.path.join("a/nested");
    fs::create_dir_all(&nested)?;
    fs::write(nested.join("a"), "payload")?;
    let inner = Pane::local(&nested)?;
    assert!(transfer::run(
        &inner,
        &fx.from,
        "a",
        Collision::Replace,
        false,
        &|_| panic!(),
        &mut |_| Ok(())
    )
    .is_err());
    assert!(transfer::run(
        &fx.from,
        &inner,
        "a",
        Collision::KeepBoth,
        false,
        &|_| panic!(),
        &mut |_| Ok(())
    )
    .is_err());
    assert_eq!(fs::read(nested.join("a"))?, b"payload");
    Ok(())
}

#[cfg(unix)]
#[test]
fn symlinks_are_not_followed_for_merge_copy_delete_or_parent_replacement() -> Result<()> {
    use std::os::unix::fs::symlink;
    let fx = Fixture::new()?;
    let src = fx.from.path.join("project");
    let dst = fx.to.path.join("project");
    fs::create_dir(&src)?;
    fs::create_dir(&dst)?;
    fs::write(fx.bin.join("outside"), "original")?;
    fs::write(src.join("item"), "incoming")?;
    symlink(fx.bin.join("outside"), dst.join("item"))?;
    assert!(fx.transfer("project", Collision::Merge, false).is_err());
    assert_eq!(fs::read(fx.bin.join("outside"))?, b"original");
    assert!(dst.join("item").is_symlink());
    symlink(&fx.bin, src.join("link"))?;
    assert!(fx.transfer("project", Collision::Replace, false).is_err());
    assert!(sources(vec![fx.from.display(&src.join("link"))]).is_err());
    // Replacing the selected folder itself must not redirect later writes.
    fs::rename(&dst, fx.to.path.join("old"))?;
    symlink(&fx.bin, &dst)?;
    assert!(fx.to.mkdir(&dst.join("new")).is_err());
    assert!(fx.to.lookup(&dst.join("outside")).is_err());
    assert!(Pane::local(&dst)?
        .check_folder(&fx.to.display(&dst))
        .is_err());
    fx.to.remove_tree(&dst, 0)?;
    assert_eq!(fs::read(fx.bin.join("outside"))?, b"original");
    fx.assert_clean()
}

#[cfg(unix)]
#[test]
fn a_source_replaced_by_a_symlink_after_scan_is_never_read() -> Result<()> {
    use std::os::unix::fs::symlink;
    let fx = Fixture::new()?;
    let path = fx.from.path.join("report");
    fs::write(&path, "data")?;
    fs::write(fx.bin.join("other"), "more")?;
    let result = transfer::run(
        &fx.from,
        &fx.to,
        "report",
        Collision::Fail,
        false,
        &|_| panic!(),
        &mut |pulse| {
            if let Pulse::File(_) = pulse {
                fs::remove_file(&path)?;
                symlink(fx.bin.join("other"), &path)?;
            }
            Ok(())
        },
    );
    assert!(result.is_err());
    assert!(fx.to.listing()?.entries.is_empty());
    Ok(())
}

#[cfg(windows)]
#[test]
fn dropped_paths_reject_network_and_reserved_components_before_io() {
    for invalid in [
        r"\\server\share\file",
        r"\\?\C:\file",
        r"C:\name:stream\file",
        r"C:\..\file",
        r"C:\aux.txt",
        r"C:\NUL\file",
        r"C:\folder.\file",
        r"C:\com1.txt",
    ] {
        assert!(validate_drop(Path::new(invalid)).is_err());
    }
    assert!(validate_drop(Path::new(r"C:\dir\notes.txt")).is_ok());
}

#[cfg(unix)]
#[test]
#[ignore = "requires an isolated SFTP server, temporary keys and a preverified pin"]
fn sftp_fixture() -> Result<()> {
    use crate::store::{Auth, Credential, Host, Vault};
    use std::{env, os::unix::fs::symlink};

    let host = Host {
        id: uuid::Uuid::new_v4().to_string(),
        address: "127.0.0.1".into(),
        username: env::var("TAMIOX_FILE_USER")?,
        port: env::var("TAMIOX_FILE_PORT")?.parse()?,
        auth: Auth::Key,
        ..Default::default()
    };
    ensure!(host.port > 1024, "Temporary fixture port required");
    let mut vault = Vault::default();
    vault
        .catalog
        .known
        .insert(host.endpoint(), env::var("TAMIOX_FILE_PIN")?);
    vault.credentials.insert(
        host.id.clone(),
        Credential {
            value: fs::read_to_string(env::var("TAMIOX_FILE_KEY")?)?,
            passphrase: String::new(),
        },
    );
    vault.catalog.hosts.push(host.clone());
    let login = vault.login(&host.id)?;
    let base = fs::canonicalize(env::var("TAMIOX_FILE_ROOT")?)?;
    let work = tempfile::tempdir_in(&base)?;
    let path = work.path().to_str().context("Invalid fixture path")?;
    let browsers = Browsers::default();
    let location = first_location(&host, &vault);
    let authorized = browsers.authorize(Some(&vault), &location, true)?.unwrap();
    let listing = browsers.browse(authorized, true, |sftp, account| {
        let mut listing = Pane::remote(sftp, path, "")?.listing()?;
        listing.binding = Some(browsers.bind(&host, &vault.catalog, &location, account)?);
        Ok(listing)
    })?;
    assert!(listing.entries.is_empty());
    assert_eq!(
        serde_json::to_value(&listing)?["binding"]["account"],
        host.username
    );
    let location = Location {
        binding: listing.binding,
        ..location
    };
    let connection = browsers.0.lock().unwrap().idle[0].sftp.clone();
    let authorized = browsers.authorize(Some(&vault), &location, false)?.unwrap();
    browsers.browse(authorized, true, |sftp, account| {
        assert!(Arc::ptr_eq(&connection, &sftp));
        assert_eq!(account, host.username);
        Pane::remote(sftp, path, "")?.listing()
    })?;
    let mut untrusted = login.clone();
    untrusted.pin = None;
    let reject = |login| {
        browsers.browse(
            Remote {
                login,
                account: None,
            },
            true,
            |_, _| panic!(),
        )
    };
    assert!(reject(untrusted.clone()).is_err());
    untrusted.pin = Some("SHA256:wrong".into());
    assert!(reject(untrusted).is_err());
    browsers.disconnect(Some("unrelated"));
    assert_eq!(browsers.0.lock().unwrap().idle.len(), 1);
    browsers.disconnect(Some(&host.id));
    assert!(browsers.0.lock().unwrap().idle.is_empty());
    let reconnect = browsers.authorize(Some(&vault), &location, false)?.unwrap();
    assert_eq!(reconnect.connect()?.1, host.username);
    browsers.browse(reconnect, true, |sftp, _| {
        Pane::remote(sftp, path, "")?.listing()
    })?;
    assert_eq!(browsers.0.lock().unwrap().idle.len(), 1);
    let mut revoked = vault.catalog.clone();
    revoked.known.clear();
    browsers.reconcile(&revoked);
    assert!(browsers.0.lock().unwrap().idle.is_empty());
    assert!(browsers.authorize(Some(&vault), &location, false).is_err());
    browsers.clear();
    assert!(browsers.check(&location).is_err());

    let fx = Fixture::new()?;
    let remote = Pane::remote(connection.clone(), path, "")?;
    let protected = remote.path.join("protected");
    fs::write(&protected, "keep")?;
    assert!(remote
        .delete(&["protected".into()], &|_| panic!(), &|| browsers
            .check(&location))
        .is_err());
    assert_eq!(fs::read(&protected)?, b"keep");
    fs::remove_file(&protected)?;
    let second = remote.path.join("second");
    remote.mkdir(&second)?;
    let peer = Pane::remote(connection, second.to_str().unwrap(), "")?;
    let relay = Pane::remote(
        Arc::new(login.connect()?.sftp()?),
        second.to_str().unwrap(),
        "",
    )?;
    let copy = |from: &Pane, to: &Pane, mode, moving| {
        transfer::run(
            from,
            to,
            "project",
            mode,
            moving,
            &|paths| fx.trash(paths),
            &mut |_| Ok(()),
        )
    };
    let local = fx.from.path.join("project");
    fs::create_dir_all(local.join("子目录/empty"))?;
    fs::write(local.join("子目录/file"), vec![0x41; 400_000])?;
    fs::write(local.join(".dot"), "first")?;
    copy(&fx.from, &remote, Collision::Fail, false)?;
    let uploaded = remote.path.join("project");
    assert_eq!(fs::read(uploaded.join(".dot"))?, b"first");
    fs::write(uploaded.join("old"), "retained")?;
    fs::write(local.join(".dot"), "new")?;
    copy(&fx.from, &remote, Collision::Merge, false)?;
    assert_eq!(fs::read(uploaded.join(".dot"))?, b"new");
    assert_eq!(fs::read(uploaded.join("old"))?, b"retained");
    let aborted = transfer::run(
        &fx.from,
        &remote,
        "project",
        Collision::Replace,
        false,
        &|_| panic!(),
        &mut |pulse| {
            ensure!(!matches!(pulse, Pulse::Bytes(_)), "Cancelled");
            Ok(())
        },
    );
    assert_eq!(aborted.unwrap_err().to_string(), "Cancelled");
    assert_eq!(fs::read(uploaded.join("old"))?, b"retained");
    copy(&remote, &relay, Collision::Fail, false)?;
    copy(&relay, &fx.to, Collision::Fail, false)?;
    assert_eq!(
        fs::read(fx.to.path.join("project/子目录/file"))?,
        vec![0x41; 400_000]
    );
    assert!(fx.to.path.join("project/子目录/empty").is_dir());
    assert_eq!(
        copy(&remote, &peer, Collision::KeepBoth, true)?,
        Some("project 2".into())
    );
    assert!(!uploaded.exists());
    symlink(&fx.bin, second.join("project/link"))?;
    fs::write(fx.bin.join("outside"), "safe")?;
    peer.delete(
        &["project".into(), "project 2".into()],
        &|_| panic!(),
        &|| Ok(()),
    )?;
    assert_eq!(fs::read(fx.bin.join("outside"))?, b"safe");
    assert!(peer.listing()?.entries.is_empty());
    assert_eq!(remote.listing()?.entries.len(), 1);
    Ok(())
}

#[test]
fn a_new_item_at_rollback_time_does_not_get_overwritten() -> Result<()> {
    let fx = Fixture::new()?;
    fs::write(fx.from.path.join("item"), "incoming")?;
    let dst = fx.to.path.join("item");
    fs::write(&dst, "old")?;
    let result = transfer::run(
        &fx.from,
        &fx.to,
        "item",
        Collision::Replace,
        false,
        &|_| panic!(),
        &mut |_| {
            if !dst.exists() {
                fs::write(&dst, "concurrent")?;
                bail!("Cancelled");
            }
            Ok(())
        },
    );
    let stage = fx
        .to
        .listing()?
        .entries
        .into_iter()
        .find(|item| item.name.starts_with(".tamiox-transfer-"))
        .context("Missing recovery folder")?
        .name;
    assert!(result.unwrap_err().to_string().contains(&stage));
    assert_eq!(fs::read(&dst)?, b"concurrent");
    assert_eq!(fs::read(fx.to.path.join(stage).join("old-0/item"))?, b"old");
    Ok(())
}

#[test]
fn cleanup_never_recurses_into_unexpected_temporary_items() -> Result<()> {
    let fx = Fixture::new()?;
    fs::write(fx.from.path.join("item"), "incoming")?;
    let mut marker = None;
    let result = transfer::run(
        &fx.from,
        &fx.to,
        "item",
        Collision::Fail,
        false,
        &|_| panic!(),
        &mut |pulse| {
            if let Pulse::Bytes(_) = pulse {
                let stage = fx
                    .to
                    .listing()?
                    .entries
                    .into_iter()
                    .find(|item| item.name.starts_with(".tamiox-transfer-"))
                    .context("Missing temporary folder")?
                    .name;
                let unknown = fx.to.path.join(stage).join("other");
                fs::write(&unknown, "retain me")?;
                marker = Some(unknown);
                bail!("Cancelled");
            }
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(marker.context("Missing marker")?)?, b"retain me");
    assert!(!fx.to.path.join("item").exists());
    Ok(())
}

#[test]
fn move_rechecks_source_before_replacing_destination() -> Result<()> {
    let fx = Fixture::new()?;
    let source = fx.from.path.join("note");
    let target = fx.to.path.join("note");
    fs::write(&source, "incoming")?;
    fs::write(&target, "original")?;
    let result = transfer::run(
        &fx.from,
        &fx.to,
        "note",
        Collision::Replace,
        true,
        &|_| panic!(),
        &mut |_| {
            if !target.exists() {
                fs::write(&source, "other content")?;
            }
            Ok(())
        },
    );
    assert_eq!(result.unwrap_err().to_string(), "Source changed");
    assert_eq!(fs::read(source)?, b"other content");
    assert_eq!(fs::read(target)?, b"original");
    fx.assert_clean()
}

fn first_location(host: &crate::store::Host, vault: &crate::store::Vault) -> Location {
    serde_json::from_value(serde_json::json!({
        "host": host.id,
        "path": "/folder",
        "binding": {
            "host": host.id,
            "endpoint": host.endpoint(),
            "username": host.username,
            "fingerprint": vault.catalog.known.get(&host.endpoint()).unwrap()
        }
    }))
    .unwrap()
}

fn add_synthetic_host(vault: &mut crate::store::Vault, id: &str) -> crate::store::Host {
    let host = crate::store::Host {
        id: id.into(),
        address: format!("{id}.example.invalid"),
        port: 2222,
        username: "owner".into(),
        auth: crate::store::Auth::None,
        ..Default::default()
    };
    vault.catalog.hosts.push(host.clone());
    vault
        .catalog
        .known
        .insert(host.endpoint(), format!("synthetic-{id}"));
    host
}

fn listed_location(
    browsers: &Browsers,
    host: &crate::store::Host,
    vault: &crate::store::Vault,
) -> Result<Location> {
    let mut location = first_location(host, vault);
    location.binding = Some(browsers.bind(host, &vault.catalog, &location, &host.username)?);
    Ok(location)
}

#[test]
fn first_read_requires_exact_server_binding_and_cannot_authorize_a_write() -> Result<()> {
    assert!(serde_json::from_value::<Location>(serde_json::json!({"path": "/folder"})).is_err());
    let local: Location =
        serde_json::from_value(serde_json::json!({"host": null, "path": "/folder"}))?;
    let browsers = Browsers::default();
    browsers.check(&local)?;
    let mut vault = crate::store::Vault::default();
    let host = add_synthetic_host(&mut vault, "a");
    let first = first_location(&host, &vault);
    assert!(browsers.authorize(Some(&vault), &first, true)?.is_some());
    assert!(browsers.authorize(Some(&vault), &first, false).is_err());
    let listed = listed_location(&browsers, &host, &vault)?;
    let again = listed_location(&browsers, &host, &vault)?;
    assert!(again.binding == listed.binding);
    assert!(browsers.authorize(Some(&vault), &listed, false)?.is_some());
    for field in [
        "host",
        "endpoint",
        "username",
        "fingerprint",
        "session",
        "account",
    ] {
        let mut value = serde_json::to_value(&listed)?;
        value["binding"][field] = "changed".into();
        let altered = serde_json::from_value(value)?;
        assert!(browsers.authorize(Some(&vault), &altered, true).is_err());
        assert!(browsers.authorize(Some(&vault), &altered, false).is_err());
    }
    for account in ["", " ", "Owner", "owner ", "not-configured"] {
        let mut value = serde_json::to_value(&first)?;
        value["binding"]["account"] = account.into();
        let altered = serde_json::from_value(value)?;
        assert!(browsers.authorize(Some(&vault), &altered, true).is_err());
    }
    for invalid in [
        Location {
            binding: None,
            ..listed.clone()
        },
        Location {
            host: None,
            ..listed.clone()
        },
    ] {
        assert!(browsers.authorize(Some(&vault), &invalid, true).is_err());
        assert!(browsers.check(&invalid).is_err());
    }
    Ok(())
}

#[test]
fn deleted_replaced_or_untrusted_hosts_invalidate_old_listing_and_queued_jobs() -> Result<()> {
    let local = Location {
        host: None,
        path: String::new(),
        binding: None,
    };
    for mutation in [
        "delete", "address", "port", "username", "forget", "pin", "proxy",
    ] {
        let browsers = Browsers::default();
        let mut vault = crate::store::Vault::default();
        let a = add_synthetic_host(&mut vault, "a");
        let b = add_synthetic_host(&mut vault, "b");
        let from = listed_location(&browsers, &a, &vault)?;
        let to = listed_location(&browsers, &b, &vault)?;
        let mut changed = vault.clone();
        match mutation {
            "delete" => {
                changed.catalog.hosts.remove(0);
            }
            "address" => changed.catalog.hosts[0].address = "replacement.example.invalid".into(),
            "port" => changed.catalog.hosts[0].port += 1,
            "username" => changed.catalog.hosts[0].username = "other".into(),
            "forget" => {
                changed.catalog.known.remove(&a.endpoint());
            }
            "pin" => {
                changed
                    .catalog
                    .known
                    .insert(a.endpoint(), "different".into());
            }
            "proxy" => changed.catalog.hosts[0].proxy = "synthetic".into(),
            _ => unreachable!(),
        }
        if matches!(mutation, "address" | "port") {
            let endpoint = changed.catalog.hosts[0].endpoint();
            changed
                .catalog
                .known
                .insert(endpoint, vault.catalog.known[&a.endpoint()].clone());
        }
        assert!(browsers.authorize(Some(&changed), &from, false).is_err());
        // Changes during the SSH handshake invalidate the pending first read
        // just as they invalidate a request from an already populated pane.
        let pending = first_location(&a, &vault);
        assert!(browsers
            .bind(&a, &changed.catalog, &pending, &a.username)
            .is_err());
        assert!(browsers
            .bind(&a, &changed.catalog, &from, &a.username)
            .is_err());
        for (source, target) in [
            (&from, &local),
            (&local, &from),
            (&from, &to),
            (&to, &from),
            (&from, &from),
        ] {
            assert!(browsers
                .transfer_logins(Some(&changed), source, target)
                .is_err());
        }
        browsers.check(&to)?;
        assert!(browsers.check(&from).is_err());
        // Even a later re-import of the old record or re-approval of the same
        // pin cannot revive work queued for a now-invalidated listing.
        browsers.reconcile(&vault.catalog);
        assert!(browsers.authorize(Some(&vault), &from, true).is_err());
        assert!(browsers.transfer_logins(Some(&vault), &from, &to).is_err());
        let refreshed = listed_location(&browsers, &a, &vault)?;
        assert!(refreshed.binding != from.binding);
        assert!(browsers
            .transfer_logins(Some(&vault), &refreshed, &to)
            .is_ok());
        assert!(browsers
            .transfer_logins(Some(&vault), &refreshed, &from)
            .is_err());
    }
    Ok(())
}

fn automatic_host() -> Result<(crate::store::Host, crate::store::Vault)> {
    use crate::store::{Auth, Identity, Vault};
    let mut vault = Vault::default();
    let mut host = add_synthetic_host(&mut vault, "auto");
    host.auth = Auth::Auto;
    host.username.clear();
    vault.catalog.hosts[0] = host.clone();
    crate::ssh::permit_auto(&mut vault, &host)?;
    for username in ["first", "second", "disabled"] {
        vault.catalog.identities.push(Identity {
            id: username.into(),
            name: username.into(),
            username: username.into(),
            auth: Auth::Agent,
            automatic: username != "disabled",
            ..Default::default()
        });
    }
    Ok((host, vault))
}

#[test]
fn automatic_login_stays_bound_to_the_authenticated_user() -> Result<()> {
    let browsers = Browsers::default();
    let (host, mut vault) = automatic_host()?;
    let mut location = first_location(&host, &vault);
    location.binding = Some(browsers.bind(&host, &vault.catalog, &location, "second")?);
    let value = serde_json::to_value(&location)?;
    assert_eq!(value["binding"]["username"], "");
    assert_eq!(value["binding"]["account"], "second");
    let authorized = browsers.authorize(Some(&vault), &location, false)?.unwrap();
    assert_eq!(authorized.account.as_deref(), Some("second"));
    for altered in [serde_json::Value::Null, "first".into(), "".into()] {
        let mut value = value.clone();
        value["binding"]["account"] = altered;
        let forged = serde_json::from_value(value)?;
        assert!(browsers.authorize(Some(&vault), &forged, true).is_err());
        assert!(browsers.authorize(Some(&vault), &forged, false).is_err());
        assert!(browsers.check(&forged).is_err());
        assert!(browsers
            .bind(&host, &vault.catalog, &forged, "second")
            .is_err());
        assert!(browsers
            .transfer_logins(Some(&vault), &forged, &location)
            .is_err());
    }
    assert!(browsers
        .bind(&host, &vault.catalog, &location, "first")
        .is_err());
    vault.catalog.hosts[0].name = "new display name".into();
    vault.catalog.hosts[0].last_used = 12345;
    browsers.reconcile(&vault.catalog);
    browsers.check(&location)?;
    vault.catalog.identities[1].username = "third".into();
    browsers.reconcile(&vault.catalog);
    assert!(browsers.check(&location).is_err());
    assert!(browsers.authorize(Some(&vault), &location, false).is_err());
    Ok(())
}

#[test]
fn a_terminal_can_restrict_first_browse_but_cannot_issue_its_own_session() -> Result<()> {
    let browsers = Browsers::default();
    let (host, vault) = automatic_host()?;
    let request = |account: &str| -> Result<Location> {
        let mut value = serde_json::to_value(first_location(&host, &vault))?;
        value["binding"]["account"] = account.into();
        Ok(serde_json::from_value(value)?)
    };
    for account in ["disabled", "missing", "", "First"] {
        assert!(browsers
            .authorize(Some(&vault), &request(account)?, true)
            .is_err());
    }
    let mut first = request("first")?;
    let mut second = request("second")?;
    first.binding = Some(browsers.bind(&host, &vault.catalog, &first, "first")?);
    let login = browsers.authorize(Some(&vault), &second, true)?.unwrap();
    assert_eq!(login.account.as_deref(), Some("second"));
    assert!(browsers.authorize(Some(&vault), &second, false).is_err());
    assert!(browsers
        .bind(&host, &vault.catalog, &second, "first")
        .is_err());
    browsers.check(&first)?;
    second.binding = Some(browsers.bind(&host, &vault.catalog, &second, "second")?);
    browsers.check(&second)?;
    assert!(browsers.check(&first).is_err());
    assert!(browsers
        .transfer_logins(Some(&vault), &first, &second)
        .is_err());
    assert!(browsers.authorize(Some(&vault), &first, true).is_err());
    Ok(())
}

#[test]
fn a_saved_identity_resolves_the_account_without_replacing_the_configured_username() -> Result<()> {
    let browsers = Browsers::default();
    let (mut host, mut vault) = automatic_host()?;
    host.auth = crate::store::Auth::Identity;
    host.identity = "second".into();
    vault.catalog.hosts[0] = host.clone();
    let mut value = serde_json::to_value(first_location(&host, &vault))?;
    value["binding"]["account"] = "first".into();
    let wrong = serde_json::from_value(value.clone())?;
    assert!(browsers.authorize(Some(&vault), &wrong, true).is_err());
    value["binding"]["account"] = "second".into();
    let mut location = serde_json::from_value(value)?;
    let login = browsers.authorize(Some(&vault), &location, true)?.unwrap();
    assert_eq!(login.account.as_deref(), Some("second"));
    assert_eq!(login.login.host.username, "second");
    location.binding = Some(browsers.bind(&host, &vault.catalog, &location, "second")?);
    let value = serde_json::to_value(&location)?;
    assert_eq!(value["binding"]["username"], "");
    assert_eq!(value["binding"]["account"], "second");
    browsers.check(&location)?;
    vault.catalog.identities[1].username = "third".into();
    browsers.reconcile(&vault.catalog);
    assert!(browsers.check(&location).is_err());
    Ok(())
}

#[test]
fn revoked_session_stops_a_running_copy_and_keeps_the_destination_intact() -> Result<()> {
    let fx = Fixture::new()?;
    let browsers = Browsers::default();
    let mut vault = crate::store::Vault::default();
    let host = add_synthetic_host(&mut vault, "active");
    let location = listed_location(&browsers, &host, &vault)?;
    fs::write(fx.from.path.join("item"), vec![1; 400_000])?;
    fs::write(fx.to.path.join("item"), "original")?;
    let result = transfer::run(
        &fx.from,
        &fx.to,
        "item",
        Collision::Replace,
        false,
        &|_| panic!(),
        &mut |event| {
            if let Pulse::Bytes(_) = event {
                vault.catalog.known.clear();
                browsers.reconcile(&vault.catalog);
            }
            browsers.check(&location)
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(fx.to.path.join("item"))?, b"original");
    fx.assert_clean()
}
