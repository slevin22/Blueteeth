use super::*;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

fn key() -> SigningKey {
    SigningKey::from_bytes(&[0x31; 32]).unwrap()
}

fn unsigned(version: &str) -> String {
    json!({
        "version": version,
        "notes_url": "https://example.com/blueteeth/0.2.0",
        "service_sha256": "AB".repeat(32),
        "firmware_version": "0.11.15",
    })
    .to_string()
}

fn signed(version: &str) -> String {
    serde_json::to_string(&sign_manifest(&unsigned(version), &key()).unwrap()).unwrap()
}

#[test]
fn the_message_is_the_tag_and_each_field_on_a_line() {
    let m = sign_manifest(&unsigned("0.2.0"), &key()).unwrap();
    assert_eq!(
        canonical(&m),
        format!(
            "roamba-release-v1\nversion=0.2.0\nnotes_url=https://example.com/blueteeth/0.2.0\n\
                 service_sha256={}\nfirmware_version=0.11.15\n",
            "ab".repeat(32)
        )
    );
    assert_eq!(m.signature.len(), 128);
}

#[test]
fn a_signed_manifest_verifies_and_tampering_is_refused() {
    let keys = [key().public()];
    let text = signed("0.2.0");
    let manifest = verify(&text, &keys).unwrap();
    assert_eq!(manifest.version, "0.2.0");
    // Another key: refused.
    let other = SigningKey::from_bytes(&[0x32; 32]).unwrap().public();
    assert_eq!(verify(&text, &[other]), Err(ManifestError::Signature));
    assert_eq!(verify(&text, &[]), Err(ManifestError::Signature));
    // Any field changed: refused.
    let mut value: Value = serde_json::from_str(&text).unwrap();
    for (field, to) in [
        ("version", "9.9.9"),
        ("notes_url", "https://evil.example/"),
        ("service_sha256", &"cd".repeat(32)),
        ("firmware_version", "0.11.16"),
    ] {
        let mut changed = value.clone();
        changed[field] = json!(to);
        assert_eq!(
            verify(&changed.to_string(), &keys),
            Err(ManifestError::Signature),
            "{field}"
        );
    }
    // A bent or missing signature.
    let mut sig: Vec<char> = value["signature"].as_str().unwrap().chars().collect();
    sig[10] = if sig[10] == '0' { '1' } else { '0' };
    value["signature"] = json!(sig.into_iter().collect::<String>());
    assert!(verify(&value.to_string(), &keys).is_err());
    value["signature"] = json!("");
    assert_eq!(
        verify(&value.to_string(), &keys),
        Err(ManifestError::Signature)
    );
    // Bad fields, before any signature check.
    for (field, to) in [
        ("version", "0.2"),
        ("notes_url", "http://example.com/"),
        ("notes_url", "javascript:alert(1)"),
        ("service_sha256", "abc"),
        ("firmware_version", "new"),
        ("version", "0.2.0\nversion=9.9.9"),
    ] {
        let mut bad: Value = serde_json::from_str(&unsigned("0.2.0")).unwrap();
        bad[field] = json!(to);
        assert!(
            matches!(
                sign_manifest(&bad.to_string(), &key()),
                Err(ManifestError::Field(_))
            ),
            "{field}={to}"
        );
    }
    assert!(matches!(
        verify("not json", &keys),
        Err(ManifestError::Shape(_))
    ));
}

fn with_installers(version: &str) -> String {
    let mut manifest: Value = serde_json::from_str(&unsigned(version)).unwrap();
    manifest["installers"] = json!({
        WINDOWS: {"file": "Blueteeth-0.8.0-setup.exe", "size": 30, "sha256": "CD".repeat(32)},
        RPM: {"file": "blueteeth-0.8.0-1.fc45.x86_64.rpm", "size": 20, "sha256": "ef".repeat(32)},
    });
    manifest.to_string()
}

/// The manifest as versions up to 0.7.0 read it.
#[derive(Deserialize)]
struct ReadBy070 {
    version: String,
    notes_url: String,
    service_sha256: String,
    firmware_version: String,
    #[serde(default)]
    signature: String,
}

#[test]
fn older_versions_still_take_a_manifest_with_installers() {
    let signed = sign_manifest(&with_installers("0.8.0"), &key()).unwrap();
    let text = serde_json::to_string(&signed).unwrap();
    let old: ReadBy070 = serde_json::from_str(&text).unwrap();
    let message = format!(
        "roamba-release-v1\nversion={}\nnotes_url={}\nservice_sha256={}\nfirmware_version={}\n",
        old.version, old.notes_url, old.service_sha256, old.firmware_version
    );
    assert!(signed_by(&[key().public()], &message, &old.signature));
    // The first signature is the same with and without them.
    assert_eq!(
        message,
        canonical(&sign_manifest(&unsigned("0.8.0"), &key()).unwrap())
    );
}

#[test]
fn installers_have_a_signature_of_their_own() {
    let keys = [key().public()];
    let signed = sign_manifest(&with_installers("0.8.0"), &key()).unwrap();
    assert_eq!(
        installers_message(&signed),
        format!(
            "blueteeth-installers-v1\nversion=0.8.0\n\
                 rpm_x86_64=blueteeth-0.8.0-1.fc45.x86_64.rpm 20 {}\n\
                 windows_x64=Blueteeth-0.8.0-setup.exe 30 {}\n",
            "ef".repeat(32),
            "cd".repeat(32)
        )
    );
    let text = serde_json::to_string(&signed).unwrap();
    let read = verify(&text, &keys).unwrap();
    assert_eq!(verify_installers(&read, &keys), Ok(()));
    let other = SigningKey::from_bytes(&[0x32; 32]).unwrap().public();
    assert_eq!(
        verify_installers(&read, &[other]),
        Err(ManifestError::Signature)
    );

    // Anything changed, another release's, or one more: refused.
    let mut changed = Vec::new();
    for change in [
        |i: &mut Installer| i.file = "other.exe".into(),
        |i: &mut Installer| i.size += 1,
        |i: &mut Installer| i.sha256 = "00".repeat(32),
    ] {
        let mut bad = signed.clone();
        change(bad.installers.get_mut(WINDOWS).unwrap());
        changed.push(bad);
    }
    let mut next = sign_manifest(&with_installers("0.9.0"), &key()).unwrap();
    next.installers_signature
        .clone_from(&signed.installers_signature);
    changed.push(next);
    let mut more = signed.clone();
    more.installers
        .insert(DEB.into(), signed.installers[RPM].clone());
    changed.push(more);
    for bad in changed {
        assert_eq!(
            verify_installers(&bad, &keys),
            Err(ManifestError::Signature)
        );
    }
    // The first signature doesn't do for the second.
    let mut crossed = signed.clone();
    crossed.installers_signature.clone_from(&signed.signature);
    assert_eq!(
        verify_installers(&crossed, &keys),
        Err(ManifestError::Signature)
    );
}

#[test]
fn a_manifest_without_installers_still_says_a_version_exists() {
    let keys = [key().public()];
    let read = verify(&signed("99.0.0"), &keys).unwrap();
    assert_eq!(
        verify_installers(&read, &keys),
        Err(ManifestError::NoInstallers)
    );
    assert!(!signed("99.0.0").contains("installers"));
    // Named, but not signed.
    let mut manifest = sign_manifest(&with_installers("99.0.0"), &key()).unwrap();
    manifest.installers_signature.clear();
    assert_eq!(
        verify_installers(&manifest, &keys),
        Err(ManifestError::NoInstallers)
    );
}

#[test]
fn installers_with_odd_names_or_sizes_are_never_signed() {
    for (field, to) in [
        ("file", json!("../setup.exe")),
        ("file", json!("a/b.exe")),
        ("file", json!("a b.exe")),
        ("file", json!("-setup.exe")),
        ("file", json!("a.exe\nversion=9.9.9")),
        ("file", json!("")),
        ("size", json!(0)),
        ("size", json!(MAX_INSTALLER + 1)),
        ("sha256", json!("abc")),
    ] {
        let mut bad: Value = serde_json::from_str(&with_installers("0.8.0")).unwrap();
        bad["installers"][WINDOWS][field] = to.clone();
        assert!(
            matches!(
                sign_manifest(&bad.to_string(), &key()),
                Err(ManifestError::Field(_))
            ),
            "{field}={to}"
        );
    }
}

#[test]
fn an_installer_is_known_by_its_name_and_measured() {
    let dir = std::env::temp_dir().join(format!("blueteeth-installers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (file, system) in [
        ("Blueteeth-0.8.0-setup.exe", WINDOWS),
        ("blueteeth-0.8.0-1.fc45.x86_64.rpm", RPM),
        ("blueteeth_0.8.0-1_amd64.deb", DEB),
    ] {
        let path = dir.join(file);
        std::fs::write(&path, b"abc").unwrap();
        let (found, installer) = describe_installer(&path, "0.8.0").unwrap();
        assert_eq!((found.as_str(), installer.size), (system, 3));
        // SHA-256 of "abc" (FIPS 180-4's example).
        assert!(installer.sha256.starts_with("ba7816bf8f01cfea"));
        assert!(describe_installer(&path, "0.8.1").is_err());
    }
    assert!(describe_installer(&dir.join("notes.txt"), "0.8.0").is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_copy_is_measured_and_never_goes_past_its_size() {
    let mut out = Vec::new();
    let found = copy_hashed(&mut b"abc".as_slice(), &mut out, 3).unwrap();
    assert_eq!(out, b"abc");
    assert!(copy_hashed(&mut b"abcd".as_slice(), &mut io::sink(), 3).is_err());
    let installer = |size, sha256: &str| Installer {
        file: "x".into(),
        size,
        sha256: sha256.into(),
    };
    assert_eq!(check_copy(&found, &installer(3, &found.1)), Ok(()));
    assert!(check_copy(&found, &installer(4, &found.1)).is_err());
    assert!(check_copy(&found, &installer(3, &"0".repeat(64))).is_err());
}

#[test]
fn installers_are_beside_the_manifest() {
    let github = beside(DEFAULT_URL, "x.rpm");
    assert!(github.ends_with("/releases/latest/download/x.rpm"));
    assert_eq!(
        beside("https://a.example/b/m.json?t=1/2#c", "x.rpm"),
        "https://a.example/b/x.rpm"
    );
    assert_eq!(
        beside("https://a.example", "x.rpm"),
        "https://a.example/x.rpm"
    );
}

#[test]
fn a_missing_release_on_github_is_explained() {
    let missing = ureq::Error::StatusCode(404);
    assert!(explain(DEFAULT_URL, &missing).contains("not be public"));
    assert!(!explain("https://a.example/m", &missing).contains("GitHub"));
}

#[test]
fn versions_compare_by_number() {
    assert!(newer("0.2.0", "0.1.0"));
    assert!(newer("0.10.0", "0.9.9"));
    assert!(newer("1.0.0", "0.99.99"));
    assert!(newer("0.1.1", "0.1.0"));
    assert!(!newer("0.1.0", "0.1.0"));
    assert!(!newer("0.0.9", "0.1.0"));
    assert!(!newer("0.2", "0.1.0"));
    assert!(!newer("0.2.0-beta", "0.1.0"));
    assert!(!newer("v0.2.0", "0.1.0"));
    assert_eq!(parse_version("0.11.15"), Some([0, 11, 15]));
    assert_eq!(parse_version("1.2.3.4"), None);
    assert_eq!(parse_version("1..3"), None);
}

#[test]
fn dev_builds_come_before_the_version_they_lead_to() {
    for (newer_one, older) in [
        ("0.9.7-dev.1", "0.9.6"),
        ("0.9.7-dev.10", "0.9.7-dev.9"),
        ("0.9.7", "0.9.7-dev.400"),
        ("0.9.8-dev.1", "0.9.7"),
        ("1.0.0", "0.9.7"),
        ("1.0.0", "0.9.8-dev.126"),
        ("1.0.1-dev.1", "1.0.0"),
    ] {
        assert!(newer(newer_one, older), "{newer_one} after {older}");
        assert!(!newer(older, newer_one), "{older} before {newer_one}");
    }
    assert!(!newer("0.9.7-dev.1", "0.9.7-dev.1"));
    for bad in [
        "0.9.7-dev",
        "0.9.7-dev.",
        "0.9.7-dev.x",
        "0.9.7-dev.01",
        "0.9.7-dev.1.2",
        "0.9-dev.1",
    ] {
        assert!(!newer(bad, "0.0.1"), "{bad}");
    }
    let manifest = verify(&signed("99.0.0-dev.3"), &[key().public()]).unwrap();
    assert_eq!(manifest.version, "99.0.0-dev.3");
}

#[test]
fn the_dev_key_counts_for_dev_builds_on_the_dev_channel_only() {
    let release = SigningKey::from_bytes(&[0x71; 32]).unwrap();
    let look = |url: &str, version: &str| {
        let mut checker = Checker::new(vec![release.public()]);
        checker.dev_key = Some(key().public());
        let text = signed(version); // by what is the dev key here
        checker.tick(true, url, Instant::now(), |_: &str| Ok(text.clone()));
        checker.status().available.is_some()
    };
    assert!(look(DEV_URL, "99.0.0-dev.3"));
    assert!(!look(DEV_URL, "99.0.0"), "not a dev build");
    assert!(!look(DEFAULT_URL, "99.0.0-dev.3"), "the release channel");
    assert!(!look("https://example.com/m.json", "99.0.0-dev.3"));
    // Called a dev build after it was signed as something else.
    let text = signed("99.0.0").replace("99.0.0", "99.0.0-dev.3");
    let keys = keys_for(&text, &[], Some(key().public()));
    assert_eq!(keys, [key().public()]);
    assert_eq!(verify(&text, &keys), Err(ManifestError::Signature));
    assert!(keys_for("not json", &[], dev_key()).is_empty());
    assert!(dev_key().is_some() && dev_key() != embedded_key());
}

#[test]
fn each_channel_has_its_address_and_forgets_the_others_find() {
    assert_eq!(address("", RELEASE_CHANNEL), DEFAULT_URL);
    assert_eq!(address("", DEV_CHANNEL), DEV_URL);
    let own = "https://example.com/m.json";
    assert_eq!(address(own, DEV_CHANNEL), own);
    let checker = Checker::new(vec![key().public()]);
    let found = signed("99.0.0-dev.3");
    assert!(checker.tick(true, DEV_URL, Instant::now(), |_: &str| Ok(found.clone())));
    assert_eq!(
        checker.json(true, DEV_URL)["available"]["version"],
        "99.0.0-dev.3"
    );
    assert!(checker.json(true, DEFAULT_URL)["available"].is_null());
}

#[test]
fn the_dev_channel_takes_the_newer_of_a_dev_build_and_a_release() {
    let keys = [key().public()];
    let none = || Err("nothing there".to_owned());
    let pick = |url: &str, dev: Result<String, String>, release: Result<String, String>| {
        newest(url, &keys, None, |at: &str| {
            if at == DEV_URL { &dev } else { &release }.clone()
        })
        .map(|n| (n.manifest.version, n.url))
    };
    let dev = |version: &str| Ok((version.to_owned(), DEV_URL.to_owned()));
    let release = |version: &str| Ok((version.to_owned(), DEFAULT_URL.to_owned()));
    let text = |version: &str| Ok(signed(version));

    let got = pick(DEV_URL, text("99.0.0-dev.3"), text("99.0.0"));
    assert_eq!(got, release("99.0.0"));
    let got = pick(DEV_URL, text("99.0.1-dev.1"), text("99.0.0"));
    assert_eq!(got, dev("99.0.1-dev.1"));
    // The release channel never looks at dev builds.
    let got = pick(DEFAULT_URL, text("99.0.1-dev.1"), text("99.0.0"));
    assert_eq!(got, release("99.0.0"));
    // One place down: the other's counts if it's newer than this version.
    let got = pick(DEV_URL, none(), text("99.0.0"));
    assert_eq!(got, release("99.0.0"));
    let got = pick(DEV_URL, text("99.0.0-dev.3"), none());
    assert_eq!(got, dev("99.0.0-dev.3"));
    let got = pick(DEV_URL, text("0.0.1-dev.3"), none());
    assert_eq!(
        got,
        Err("nothing there".into()),
        "not known to be up to date"
    );
    assert!(pick(DEV_URL, none(), none()).is_err());
}

#[test]
fn the_dev_key_never_counts_for_what_is_with_the_releases() {
    let release = SigningKey::from_bytes(&[0x71; 32]).unwrap();
    // By what is the dev key here, at both addresses.
    let look = |at: &'static str| {
        newest(DEV_URL, &[release.public()], Some(key().public()), |url| {
            if url == at {
                Ok(signed("99.0.0-dev.3"))
            } else {
                Err("nothing there".into())
            }
        })
    };
    assert_eq!(look(DEV_URL).unwrap().url, DEV_URL);
    assert!(look(DEFAULT_URL).is_err());
}

#[test]
fn update_addresses_must_be_https() {
    assert!(url_ok(""));
    assert!(url_ok("https://example.com/blueteeth/latest.json"));
    assert!(!url_ok("http://example.com/latest.json"));
    assert!(!url_ok("https://"));
    assert!(!url_ok("https://example.com/a b"));
    assert!(!url_ok("file:///C:/x.json"));
    assert!(!url_ok(&format!("https://{}", "a".repeat(MAX_URL))));
}

#[test]
fn nothing_is_fetched_when_off_or_without_an_address() {
    let checker = Checker::new(vec![key().public()]);
    let calls = AtomicUsize::new(0);
    let text = signed("99.0.0");
    let fetch = |_: &str| {
        calls.fetch_add(1, AtomicOrdering::SeqCst);
        Ok(text.clone())
    };
    let now = Instant::now();
    assert!(!checker.tick(false, "https://example.com/m.json", now, fetch));
    assert!(!checker.tick(true, "", now, fetch));
    assert!(!checker.tick(true, "http://example.com/m.json", now, fetch));
    assert_eq!(calls.load(AtomicOrdering::SeqCst), 0);
    // On with an address: once, then not again within the day.
    assert!(checker.tick(true, "https://example.com/m.json", now, fetch));
    assert!(!checker.tick(true, "https://example.com/m.json", now + RETRY_AFTER, fetch));
    assert_eq!(calls.load(AtomicOrdering::SeqCst), 1);
    let found = checker.status().available.unwrap();
    assert_eq!(found.version, "99.0.0");
    let state = checker.json(true, "https://example.com/m.json");
    assert_eq!(state["available"]["version"], "99.0.0");
    assert_eq!(state["current"], VERSION);
    // A day later, or another address: again.
    assert!(checker.tick(true, "https://example.com/m.json", now + CHECK_EVERY, fetch));
    assert!(checker.tick(true, "https://example.org/m.json", now + CHECK_EVERY, fetch));
    assert_eq!(calls.load(AtomicOrdering::SeqCst), 3);
    // Turned off: forgotten.
    assert!(!checker.tick(false, "https://example.org/m.json", now, fetch));
    assert_eq!(checker.status(), Status::default());
}

#[test]
fn only_a_newer_verified_release_is_offered() {
    let checker = Checker::new(vec![key().public()]);
    let now = Instant::now();
    let same = signed(VERSION);
    assert!(checker.tick(true, "https://a.example/m", now, |_: &str| Ok(same.clone())));
    assert_eq!(checker.status().available, None);
    assert!(checker.status().checked.is_some());
    // Signed by someone else: refused, and said why.
    let stranger = SigningKey::from_bytes(&[0x44; 32]).unwrap();
    let forged =
        serde_json::to_string(&sign_manifest(&unsigned("99.0.0"), &stranger).unwrap()).unwrap();
    assert!(checker.tick(true, "https://b.example/m", now, |_: &str| Ok(
        forged.clone()
    )));
    assert_eq!(checker.status().available, None);
    assert!(checker.status().error.unwrap().contains("signature"));
    // A failed fetch is tried again after an hour, not a day.
    let checker = Checker::new(vec![key().public()]);
    let down = |_: &str| Err("connection refused".to_owned());
    assert!(checker.tick(true, "https://c.example/m", now, down));
    assert!(!checker.tick(
        true,
        "https://c.example/m",
        now + Duration::from_secs(60),
        down
    ));
    assert!(checker.tick(true, "https://c.example/m", now + RETRY_AFTER, down));
    // Then after two, four … hours, at most a day; what's known stays.
    let hour = RETRY_AFTER;
    assert!(!checker.tick(true, "https://c.example/m", now + 2 * hour, down));
    let mut at = now + 3 * hour;
    assert!(checker.tick(true, "https://c.example/m", at, down));
    for _ in 0..40 {
        at += CHECK_EVERY;
        assert!(checker.tick(true, "https://c.example/m", at, down));
    }
    assert!(!checker.tick(true, "https://c.example/m", at + CHECK_EVERY / 2, down));
    // Back again: a day until the next, as if nothing happened.
    let back = signed("99.0.0");
    at += CHECK_EVERY;
    assert!(checker.tick(true, "https://c.example/m", at, |_: &str| Ok(back.clone())));
    assert_eq!(checker.status().error, None);
    assert!(checker.status().available.is_some());
    at += CHECK_EVERY;
    assert!(checker.tick(true, "https://c.example/m", at, down));
    assert!(checker.status().available.is_some(), "still known offline");
    assert!(checker.tick(true, "https://c.example/m", at + hour, down));
    assert!(url_ok(DEFAULT_URL));
    assert_eq!(address("", RELEASE_CHANNEL), DEFAULT_URL);
    assert_eq!(
        checker.json(true, "https://c.example/m")["error"],
        "connection refused"
    );
}

#[test]
fn the_embedded_release_key_parses() {
    assert!(signing::parse_public(EMBEDDED_KEY).is_some());
}
