use super::*;

const DATA: &[u8] = b"synthetic release package";
const MSI: &str = "TamioX_0.10.0_x64_en-US.msi";
const DMG: &str = "TamioX_0.10.0_aarch64.dmg";
const DEB: &str = "TamioX_0.10.0_amd64.deb";
const IMAGE: &str = "TamioX_0.10.0_amd64.AppImage";

fn file(name: &str, data: &[u8]) -> Asset {
    Asset {
        name: name.to_owned(),
        state: "uploaded".to_owned(),
        size: data.len() as u64,
        browser_download_url: format!("{ASSETS}/v0.10.0/{name}"),
        digest: Some(format!("sha256:{}", hex(&Sha256::digest(data)))),
    }
}

fn latest() -> GitHubRelease {
    GitHubRelease {
        tag_name: "v0.10.0".to_owned(),
        draft: false,
        prerelease: false,
        body: Some("What changed".to_owned()),
        assets: [MSI, DMG, DEB, IMAGE].map(|name| file(name, DATA)).into(),
    }
}

fn select(data: GitHubRelease, os: &str, arch: &str, appimage: bool) -> Result<Update> {
    select_release(
        data,
        &Version::new(0, 9, 9),
        packages(os, arch, appimage),
        None,
        |_| panic!("API digests must not require an extra request"),
    )?
    .ok_or_else(|| anyhow!("expected an update"))
}

#[test]
fn picks_only_the_expected_package_and_architecture() {
    for (os, arch, appimage, expected) in [
        ("windows", "x86_64", false, vec![MSI]),
        ("macos", "aarch64", false, vec![DMG]),
        ("linux", "x86_64", false, vec![DEB, IMAGE]),
        ("linux", "x86_64", true, vec![IMAGE, DEB]),
        ("macos", "x86_64", false, vec![]),
        ("windows", "aarch64", false, vec![]),
        ("linux", "aarch64", false, vec![]),
        ("linux", "x86", false, vec![]),
    ] {
        let update = select(latest(), os, arch, appimage).unwrap();
        assert_eq!(update.version, "0.10.0");
        assert_eq!(update.notes, "What changed");
        assert!(!update.notes_truncated);
        assert_eq!(
            update
                .packages
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        assert!(update.packages.iter().all(|p| !p.ready));
    }
}

#[test]
fn indicates_when_the_release_notes_preview_omits_text() {
    let mut release = latest();
    release.body = Some("测".repeat(32_769));
    let update = select(release, "macos", "aarch64", false).unwrap();
    assert!(update.notes_truncated);
    assert_eq!(update.notes.chars().count(), 32_768);
}

#[test]
fn requires_a_newer_stable_semantic_version() {
    for current in ["0.10.0", "1.0.0", "0.10.0+build"] {
        let current = Version::parse(current).unwrap();
        assert!(
            select_release(latest(), &current, vec![], None, |_| unreachable!())
                .unwrap()
                .is_none()
        );
    }
    for tag in [
        "preview",
        "v0.11.0-rc.1",
        "v2.0.0+experimental",
        "v1.2.3/../",
        "v01.0.0",
    ] {
        let mut data = latest();
        data.tag_name = tag.to_owned();
        assert!(select(data, "macos", "aarch64", false).is_err());
    }
    let mut data = latest();
    data.draft = true;
    assert!(select(data, "windows", "x86_64", false).is_err());
}

#[test]
fn only_release_downloads_may_redirect_to_github_asset_hosts_over_https() {
    let source = Url::parse(&format!("{ASSETS}/v0.10.0/{DMG}")).unwrap();
    let storage = Url::parse("https://release-assets.githubusercontent.com/public/file").unwrap();
    assert!(allowed_redirect(std::slice::from_ref(&source), &storage));
    assert!(!allowed_redirect(&[Url::parse(LATEST).unwrap()], &storage));
    assert!(!allowed_redirect(
        &[Url::parse("https://github.com/unrelated/release").unwrap()],
        &storage
    ));
    assert!(!allowed_redirect(&vec![source.clone(); 4], &storage));
    for url in [
        "http://release-assets.githubusercontent.com/file",
        "https://release-assets.githubusercontent.com.example.org/file",
        "https://github.com/other-project/download",
        "https://objects.githubusercontent.com:8443/file",
        "https://someone@objects.githubusercontent.com/file",
        "https://127.0.0.1/file",
        "file:///tmp/update",
    ] {
        assert!(!allowed_redirect(
            std::slice::from_ref(&source),
            &Url::parse(url).unwrap()
        ));
    }
}

#[test]
fn rejects_wrong_urls_ambiguous_assets_and_invalid_digests() {
    for change in 0..9 {
        let mut data = latest();
        let item = &mut data.assets[0];
        match change {
            0 => item.browser_download_url = item.browser_download_url.replace("https:", "http:"),
            1 => item.browser_download_url = item.browser_download_url.replace("v0.10.0", "v0.9.8"),
            2 => {
                item.browser_download_url = item.browser_download_url.replace("TamioX/", "unknown/")
            }
            3 => item.size = 0,
            4 => item.size = MAX_PACKAGE + 1,
            5 => item.digest = Some(format!("sha512:{}", "a".repeat(64))),
            6 => item.digest = None,
            7 => item.state = "starter".to_owned(),
            _ => data.assets.push(file(MSI, DATA)),
        }
        assert!(select(data, "windows", "x86_64", false).is_err());
    }
}

#[test]
fn fallback_checks_the_checksum_file_and_requires_one_exact_entry() {
    let hash = hex(&Sha256::digest(DATA));
    let sums = format!("{hash}  {DEB}\r\n{hash} *{IMAGE}\r\n");
    let mut data = latest();
    data.assets[2].digest = None;
    data.assets[3].digest = None;
    data.assets.push(file("SHA256SUMS", sums.as_bytes()));
    let mut calls = 0;
    let update = select_release(
        data,
        &Version::new(0, 9, 0),
        packages("linux", "x86_64", false),
        None,
        |url| {
            calls += 1;
            assert_eq!(url, format!("{ASSETS}/v0.10.0/SHA256SUMS"));
            Ok(sums.as_bytes().to_owned())
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(update.packages.len(), 2);
    assert!(update.packages.iter().all(|p| p.sha256 == hash));
    for invalid in [
        format!("{hash}  ../{DEB}"),
        format!("{hash}  {DEB}.other"),
        format!("{hash}  {DEB}\n{hash} *./{DEB}"),
        format!("{}  {DEB}", "x".repeat(64)),
        format!("abc  {DEB}"),
    ] {
        assert!(checksum_for(&invalid, DEB).is_err());
    }
    let mut data = latest();
    data.assets[2].digest = None;
    data.assets.push(file("SHA256SUMS", sums.as_bytes()));
    let damaged = sums.replace(" *", "  ");
    assert!(select_release(
        data,
        &Version::new(0, 9, 0),
        packages("linux", "x86_64", false),
        None,
        |_| { Ok(damaged.as_bytes().to_owned()) }
    )
    .is_err());
}

#[test]
fn verifies_ed25519_signature_and_rejects_changes_without_a_private_key() {
    // RFC 8032 section 7.1, test 2. Only public test-vector data is needed.
    let unhex = |text: &str| -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    };
    let key = STANDARD.encode(unhex(concat!(
        "302a300506032b6570032100",
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
    )));
    let signature = unhex(concat!(
        "92a009a9f0d4cab8720e820b5f642540",
        "a2b27b5416503f8fb3762223ebdb69da",
        "085ac1e43e15996e458f3613d0f11d8c",
        "387b2eaeb4302aeeb00d291612bb0c00"
    ));
    verify_signature(&key, b"r", &signature).unwrap();
    assert!(verify_signature(&key, b"s", &signature).is_err());
    assert!(verify_signature(&key, b"r", &signature[..63]).is_err());
    assert!(verify_signature("", b"r", &signature).is_err());
}

#[test]
fn pinned_builds_never_fall_back_to_api_hashes_or_unsigned_checksums() {
    let sums = format!("{}  {DMG}\n", hex(&Sha256::digest(DATA)));
    for extra in 0..3 {
        let mut release = latest();
        if extra >= 1 {
            release.assets.push(file("SHA256SUMS", sums.as_bytes()));
        }
        if extra >= 2 {
            release.assets.push(file("SHA256SUMS.sig", &[1; 64]));
        }
        let result = select_release(
            release,
            &Version::new(0, 9, 9),
            packages("macos", "aarch64", false),
            Some("invalid"),
            |url| {
                Ok(if url.ends_with(".sig") {
                    vec![1; 64]
                } else {
                    sums.as_bytes().to_vec()
                })
            },
        );
        assert!(result.is_err());
    }
    let update = select(latest(), "macos", "aarch64", false).unwrap();
    assert!(!update.signed);
}

#[test]
fn staged_downloads_discard_truncated_oversized_corrupt_or_cancelled_input() {
    let dir = tempfile::tempdir().unwrap();
    let item = select(latest(), "linux", "x86_64", true)
        .unwrap()
        .packages
        .remove(0);
    let path = dir.path().join(IMAGE);
    for bad in [&DATA[1..], &[0; 150][..], &[7; DATA.len()][..]] {
        assert!(item.store(dir.path(), bad, |_| Ok(())).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    let cancelled = item.store(dir.path(), DATA, |total| {
        ensure!(total == 0, CANCELLED);
        Ok(())
    });
    assert_eq!(cancelled.unwrap_err().to_string(), CANCELLED);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    let mut progress = vec![];
    item.store(dir.path(), DATA, |total| {
        progress.push(total);
        Ok(())
    })
    .unwrap();
    assert_eq!(progress, [0, DATA.len() as u64]);
    let verified = item.verified(&path).unwrap();
    mark_download(&verified, &path).unwrap();
    drop(verified);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o177, 0);
    }
    fs::write(&path, [0; DATA.len()]).unwrap();
    assert!(item.verified(&path).is_err());
    fs::remove_file(&path).unwrap();
    assert!(item.verified(&path).is_err());
    #[cfg(unix)]
    {
        let other = dir.path().join("unrelated");
        fs::write(&other, DATA).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(item.verified(&path).is_err());
    }
}

#[test]
fn native_state_rejects_arbitrary_files_and_overlapping_operations() {
    let center = UpdateCenter::default();
    let mut active = center.lock().unwrap();
    assert!(center.lock().is_err());
    assert!(package(&mut active, DMG).is_err());
    *active = Some(select(latest(), "macos", "aarch64", false).unwrap());
    assert!(package(&mut active, MSI).is_err());
    assert!(package(&mut active, "../TamioX_0.10.0_aarch64.dmg").is_err());
    let (version, item) = package(&mut active, DMG).unwrap();
    assert_eq!(version, "0.10.0");
    assert!(!item.ready);
}

#[test]
fn serializes_the_expected_fields_and_verifies_large_streams_incrementally() {
    let data = vec![123_u8; 235_019];
    let mut release = latest();
    release.assets[3] = file(IMAGE, &data);
    let update = select(release, "linux", "x86_64", true).unwrap();
    let response = serde_json::to_value(&update).unwrap();
    assert_eq!(response["packages"][0]["format"], "appimage");
    assert_eq!(response["packages"][0]["name"], IMAGE);
    assert_eq!(response["packages"][0]["ready"], false);
    assert_eq!(response["packages"][1]["format"], "deb");
    let package = &update.packages[0];
    let mut progress = vec![];
    let mut output = Vec::new();
    package
        .copy_verified(&data[..], &mut output, |total| {
            progress.push(total);
            Ok(())
        })
        .unwrap();
    assert!(progress.len() > 3);
    assert!(progress.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(progress.last(), Some(&package.size));
    assert_eq!(data, output);
}

pub(super) fn signed_release() -> (Update, String) {
    // Exercise a complete in-memory test release. Nothing in this fixture
    // uses the distribution signing identity or writes a key to disk.
    let synthetic = PKey::generate_ed25519().unwrap();
    let key = STANDARD.encode(synthetic.public_key_to_der().unwrap());
    let checksums = format!("{}  {MSI}\n", hex(&Sha256::digest(DATA)));
    let signature = openssl::sign::Signer::new_without_digest(&synthetic)
        .unwrap()
        .sign_oneshot_to_vec(checksums.as_bytes())
        .unwrap();
    let mut data = latest();
    data.assets.push(file("SHA256SUMS", checksums.as_bytes()));
    data.assets.push(file("SHA256SUMS.sig", &signature));
    let update = select_release(
        data,
        &Version::new(0, 9, 9),
        packages("windows", "x86_64", false),
        Some(&key),
        |url| {
            Ok(if url.ends_with(".sig") {
                signature.clone()
            } else {
                checksums.as_bytes().to_vec()
            })
        },
    )
    .unwrap()
    .unwrap();
    (update, key)
}

#[test]
fn a_verified_selection_is_bound_to_the_approved_file_and_publisher() {
    let (mut update, key) = signed_release();
    let expected = update.packages[0].sha256.clone();
    assert!(update.signed && !update.packages[0].can_install);
    assert!(update.verified_selection(MSI, None, Some(&key)).is_err());
    update.packages[0].ready = true;
    assert!(update
        .verified_selection(MSI, Some(&expected), Some(&key))
        .is_ok());
    assert!(update.verified_selection(MSI, None, None).is_err());
    assert!(update
        .verified_selection(MSI, Some("changed"), Some(&key))
        .is_err());
    let mut changed = update.clone();
    changed.packages[0].sha256 = "b".repeat(64);
    assert!(changed.verified_selection(MSI, None, Some(&key)).is_err());
    assert!(update.verified_selection(IMAGE, None, Some(&key)).is_err());
    let status = serde_json::to_value(Status {
        current: "0.9.9".into(),
        automatic: true,
        can_install: true,
        release: Some(update.clone()),
        outcome: Some(InstallOutcome {
            version: "0.9.9".into(),
            state: InstallState::RestartFailed,
        }),
    })
    .unwrap();
    assert_eq!(status["outcome"]["state"], "restartFailed");
    assert_eq!(status["canInstall"], true);
    assert_eq!(status["release"]["packages"][0]["canInstall"], false);
    assert!(status["release"].get("manifest").is_none());
    update.manifest.as_mut().unwrap().signature[0] ^= 1;
    assert!(update.verified_selection(MSI, None, Some(&key)).is_err());
    update.manifest = None;
    assert!(update.verified_selection(MSI, None, Some(&key)).is_err());
}

#[test]
fn a_replaced_update_cache_is_never_an_installation_source() {
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("updates");
    assert!(!private_cache(&cache));
    fs::write(&cache, DATA).unwrap();
    assert!(!private_cache(&cache));
    fs::remove_file(&cache).unwrap();
    fs::create_dir(&cache).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&cache, &link).unwrap();
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(!private_cache(&cache));
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!private_cache(&link));
    }
    assert!(private_cache(&cache));
}

const ARCHIVE: &str = "TamioX_0.10.0_aarch64.tar.gz";

#[test]
fn mac_archive_is_preferred_only_with_a_signed_matching_manifest() {
    let signing = PKey::generate_ed25519().unwrap();
    let key = STANDARD.encode(signing.public_key_to_der().unwrap());
    let entry = |name: &str| {
        serde_json::json!({
            "name": name, "size": DATA.len(), "sha256": hex(&Sha256::digest(DATA)),
        })
    };
    let valid = serde_json::json!({
        "id": IDENTIFIER, "version": "0.10.0", "files": [entry(ARCHIVE), entry(DMG)],
    });
    let check = |value: serde_json::Value, corrupt: bool| {
        let mut release = latest();
        let json = serde_json::to_vec(&value).unwrap();
        let mut signature = openssl::sign::Signer::new_without_digest(&signing)
            .unwrap()
            .sign_oneshot_to_vec(&json)
            .unwrap();
        if corrupt {
            signature[0] ^= 1;
        }
        release.assets.extend([
            file(ARCHIVE, DATA),
            file("latest.json", &json),
            file("latest.json.sig", &signature),
        ]);
        select_release(
            release,
            &Version::new(0, 9, 0),
            packages("macos", "aarch64", false),
            Some(&key),
            |url| {
                Ok(if url.ends_with(".sig") {
                    signature.clone()
                } else {
                    json.clone()
                })
            },
        )
    };
    let mut update = check(valid.clone(), false).unwrap().unwrap();
    assert_eq!(
        update
            .packages
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        [ARCHIVE, DMG]
    );
    assert!(update.signed);
    update.packages[0].ready = true;
    assert!(update.verified_selection(ARCHIVE, None, Some(&key)).is_ok());
    update.packages[0].size += 1;
    assert!(update
        .verified_selection(ARCHIVE, None, Some(&key))
        .is_err());
    assert!(check(valid.clone(), true).is_err());
    for change in 0..6 {
        let mut bad = valid.clone();
        match change {
            0 => bad["id"] = "another.app".into(),
            1 => bad["version"] = "0.9.9".into(),
            2 => bad["files"][0]["name"] = "TamioX_0.10.0_x64.tar.gz".into(),
            3 => bad["files"][0]["size"] = 1.into(),
            4 => bad["files"][0]["sha256"] = "a".repeat(64).into(),
            _ => bad["files"][1] = entry(ARCHIVE),
        }
        assert!(check(bad, false).is_err());
    }
    let mut unpinned = latest();
    unpinned.assets.push(file(ARCHIVE, DATA));
    let manual = select(unpinned, "macos", "aarch64", false).unwrap();
    assert_eq!(manual.packages.len(), 1);
    assert_eq!(manual.packages[0].name, DMG);
}

#[test]
fn stable_never_tracks_prereleases_and_preview_does_not_downgrade() {
    let release = |tag: &str, pre: bool, draft: bool| {
        serde_json::json!({
            "tag_name":tag, "draft":draft, "prerelease":pre, "assets":[],
        })
    };
    let beta = release("v0.11.0-beta.2", true, false);
    assert!(channel_release(&serde_json::to_vec(&beta).unwrap(), false).is_err());
    let mut list = vec![
        release("v0.10.0", false, false),
        beta,
        release("v0.11.0-beta.10", true, false),
        release("v0.12.0", false, true),
        release("nightly", true, false),
    ];
    let choose = |list: &[_]| channel_release(&serde_json::to_vec(list).unwrap(), true).unwrap();
    assert_eq!(choose(&list).tag_name, "v0.11.0-beta.10");
    list.push(release("v0.11.0", false, false));
    assert_eq!(choose(&list).tag_name, "v0.11.0");
    let numeric_preview = release("v0.11.1", true, false);
    assert!(channel_release(&serde_json::to_vec(&numeric_preview).unwrap(), false).is_err());
    list.push(numeric_preview);
    assert_eq!(choose(&list).tag_name, "v0.11.1");
    assert!(select_release(
        choose(&list),
        &Version::new(0, 12, 0),
        vec![],
        None,
        |_| unreachable!()
    )
    .unwrap()
    .is_none());
}

#[test]
fn resumes_only_exact_ranges_and_rehashes_cached_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let item = select(latest(), "macos", "aarch64", false)
        .unwrap()
        .packages
        .remove(0);
    let chunk = 5;
    let range = format!("bytes {chunk}-{}/{}", item.size - 1, item.size);
    assert_eq!(
        item.response_offset(
            StatusCode::PARTIAL_CONTENT,
            Some(&range),
            Some(item.size - chunk),
            chunk
        )
        .unwrap(),
        chunk
    );
    assert_eq!(
        item.response_offset(StatusCode::OK, None, Some(item.size), chunk)
            .unwrap(),
        0
    );
    assert!(item
        .response_offset(StatusCode::PARTIAL_CONTENT, None, None, chunk)
        .is_err());
    assert!(item
        .response_offset(StatusCode::PARTIAL_CONTENT, Some(&range), None, 3)
        .is_err());
    assert!(item
        .response_offset(StatusCode::PARTIAL_CONTENT, Some(&range), Some(1), chunk)
        .is_err());
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("offline"))
        }
    }
    for tamper in [true, false] {
        let (first, rest) = DATA.split_at(chunk as usize);
        assert!(item
            .store(dir.path(), first.chain(Broken), |_| Ok(()))
            .is_err());
        assert!(!dir.path().join(DMG).exists());
        if tamper {
            fs::write(item.partial(dir.path()), b"wrong").unwrap();
        }
        let (prefix, len) = item.resume(dir.path()).unwrap();
        assert_eq!(len, chunk);
        assert_eq!(
            item.store(dir.path(), prefix.chain(rest), |_| Ok(()))
                .is_ok(),
            !tamper
        );
        assert!(!item.partial(dir.path()).exists());
        assert_eq!(item.verified(&dir.path().join(DMG)).is_ok(), !tamper);
    }
}
