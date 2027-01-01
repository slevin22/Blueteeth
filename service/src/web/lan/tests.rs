use super::*;

const PHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 \
                         (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1";

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

fn running() -> Lan {
    let lan = Lan::new(None, 47_801);
    lan.set_status(
        Status {
            running: true,
            names: vec![
                "gaming-pc".into(),
                "gaming-pc.local".into(),
                "192.168.1.20".into(),
            ],
            ..Status::default()
        },
        None,
    );
    lan
}

#[test]
fn a_code_needs_the_listener_and_is_six_digits() {
    let lan = Lan::new(None, 47_801);
    let now = Instant::now();
    assert_eq!(lan.open_code(now).unwrap_err().status, 409);
    let lan = running();
    let (code, secs) = lan.open_code(now).unwrap();
    assert_eq!(code.len(), 6);
    assert!(code.bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(secs, 120);
    assert_eq!(lan.code_open_s(now), Some(120));
    lan.cancel_code();
    assert_eq!(lan.code_open_s(now), None);
    // Stopping the listener voids it too.
    lan.open_code(now).unwrap();
    lan.set_status(Status::default(), None);
    assert_eq!(lan.code_open_s(now), None);
}

#[test]
fn a_right_code_signs_in_once() {
    let lan = running();
    let now = Instant::now();
    let wall = SystemTime::now();
    let (code, _) = lan.open_code(now).unwrap();
    let secret = lan
        .sign_in(ip("192.168.1.30"), &code, Some(PHONE), now, wall)
        .unwrap();
    assert_eq!(secret.len(), 64);
    // Used: the same code again finds none.
    assert_eq!(
        lan.sign_in(ip("192.168.1.31"), &code, None, now, wall),
        Err(SignInError::NoCode)
    );
    let sessions = lan.sessions(wall);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].agent, "Safari on iPhone");
    assert_eq!(sessions[0].ip, "192.168.1.30");
    // Only the hash is kept.
    assert_ne!(sessions[0].hash, secret);
    assert!(!format!("{sessions:?}").contains(&secret));

    let header = format!("theme=dark; {COOKIE}={secret}");
    let id = lan
        .session(&[&header], ip("192.168.1.32"), now, wall)
        .unwrap();
    assert_eq!(id, sessions[0].id);
    assert_eq!(lan.sessions(wall)[0].ip, "192.168.1.32");
    assert!(lan.alive(&id, wall));
    assert!(lan
        .session(
            &[&format!("{COOKIE}={}", "0".repeat(64))],
            ip("192.168.1.32"),
            now,
            wall
        )
        .is_none());
    assert!(lan.session(&[], ip("192.168.1.32"), now, wall).is_none());

    // Removed: no longer valid.
    assert!(lan.remove(&id, now, wall));
    assert!(!lan.alive(&id, wall));
    assert!(lan
        .session(&[&header], ip("192.168.1.32"), now, wall)
        .is_none());
}

#[test]
fn a_code_expires_after_two_minutes() {
    let lan = running();
    let now = Instant::now();
    let (code, _) = lan.open_code(now).unwrap();
    let later = now + CODE_VALID + Duration::from_secs(1);
    assert_eq!(lan.code_open_s(later), None);
    assert_eq!(
        lan.sign_in(ip("10.0.0.2"), &code, None, later, SystemTime::now()),
        Err(SignInError::NoCode)
    );
}

#[test]
fn five_wrong_tries_void_a_code() {
    let lan = running();
    let now = Instant::now();
    let wall = SystemTime::now();
    let (code, _) = lan.open_code(now).unwrap();
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for left in (0..CODE_TRIES).rev() {
        // From different addresses, so the throttle isn't what stops it.
        let from = ip(&format!("10.0.0.{}", 10 + left));
        assert_eq!(
            lan.sign_in(from, wrong, None, now, wall),
            Err(SignInError::Wrong(left))
        );
    }
    assert_eq!(
        lan.sign_in(ip("10.0.0.99"), &code, None, now, wall),
        Err(SignInError::NoCode)
    );
}

#[test]
fn another_servers_check_uses_the_code_and_counts_wrong_ones() {
    let lan = running();
    let now = Instant::now();
    // Nothing open: nothing counts, however often it's asked.
    for _ in 0..2 * ALL_WRONG {
        assert_eq!(lan.check_for_another("123456", now), CodeCheck::NoneOpen);
    }
    assert_eq!(lan.paused_s(now), None);
    // The right one, once.
    let (code, _) = lan.open_code(now).unwrap();
    assert_eq!(lan.check_for_another(&code, now), CodeCheck::Right);
    assert_eq!(lan.check_for_another(&code, now), CodeCheck::NoneOpen);
    assert_eq!(lan.code_open_s(now), None);
    // Wrong ones void it, as typed here.
    let (code, _) = lan.open_code(now).unwrap();
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for left in (0..CODE_TRIES).rev() {
        assert_eq!(lan.check_for_another(wrong, now), CodeCheck::Wrong(left));
    }
    assert_eq!(lan.check_for_another(&code, now), CodeCheck::NoneOpen);
    // And count towards the pause.
    for _ in usize::from(CODE_TRIES)..ALL_WRONG {
        if lan.code_open_s(now).is_none() {
            lan.open_code(now).unwrap();
        }
        let open = lan.inner().code.as_ref().unwrap().digits.clone();
        let wrong = if open == "000000" { "000001" } else { "000000" };
        let _ = lan.check_for_another(wrong, now);
    }
    assert!(lan.paused_s(now).is_some());
}

#[test]
fn a_code_another_server_took_doesnt_count_as_a_failure() {
    let lan = running();
    let now = Instant::now();
    let wall = SystemTime::now();
    for n in 0..2 * ALL_WRONG {
        let from = ip(&format!("10.0.1.{n}"));
        assert_eq!(
            lan.sign_in(from, "123456", None, now, wall),
            Err(SignInError::NoCode)
        );
        lan.sign_in_with_anothers(from, None, now, wall).unwrap();
    }
    assert_eq!(lan.paused_s(now), None);
}

#[test]
fn strangers_dont_lock_a_known_address_out() {
    let lan = running();
    let (now, wall) = (Instant::now(), SystemTime::now());
    let phone = ip("192.168.1.30");
    lan.add_session(phone, None, None, Role::Admin, now, wall)
        .unwrap();
    for _ in 0..ALL_WRONG {
        lan.account_refused(now);
    }
    assert!(lan.paused_s(now).is_some());
    let stranger = lan.account_try(ip("192.168.1.66"), now);
    assert!(matches!(stranger, Err(SignInError::Paused(_))));
    // Its own tries still count.
    for _ in 0..IP_TRIES {
        assert_eq!(lan.account_try(phone, now), Ok(()));
    }
    let more = lan.account_try(phone, now);
    assert!(matches!(more, Err(SignInError::Throttled(_))));
}

#[test]
fn each_address_is_throttled() {
    let lan = running();
    let now = Instant::now();
    let wall = SystemTime::now();
    let from = ip("10.0.0.7");
    for _ in 0..IP_TRIES {
        assert_eq!(
            lan.sign_in(from, "123", None, now, wall),
            Err(SignInError::NoCode)
        );
    }
    // Even the right code is refused now.
    let (code, _) = lan.open_code(now).unwrap();
    assert!(matches!(
        lan.sign_in(from, &code, None, now, wall),
        Err(SignInError::Throttled(s)) if s > 0 && s <= IP_WINDOW.as_secs()
    ));
    // Another address isn't.
    assert!(lan.sign_in(ip("10.0.0.8"), &code, None, now, wall).is_ok());
    // After the window, the first may try again.
    let (code, _) = lan.open_code(now).unwrap();
    let later = now + IP_WINDOW;
    lan.inner().code.as_mut().unwrap().until = later + CODE_VALID;
    assert!(lan.sign_in(from, &code, None, later, wall).is_ok());
}

#[test]
fn failed_tries_from_all_addresses_together_pause_sign_in() {
    let lan = running();
    let now = Instant::now();
    let wall = SystemTime::now();
    let (code, _) = lan.open_code(now).unwrap();
    let wrong = if code == "000000" { "000001" } else { "000000" };
    // Each from its own address, so the per-address throttle never stops them.
    let from = |i: usize| ip(&format!("10.1.{}.{}", i / 200, 1 + i % 200));
    for i in 0..ALL_WRONG - 1 {
        let result = lan.sign_in(from(i), wrong, None, now, wall);
        assert!(
            matches!(result, Err(SignInError::Wrong(_) | SignInError::NoCode)),
            "{i}: {result:?}"
        );
        if lan.code_open_s(now).is_none() {
            lan.open_code(now).unwrap(); // the owner keeps showing codes
        }
    }
    assert_eq!(lan.paused_s(now), None);
    let (code, _) = lan.open_code(now).unwrap();
    // The 30th: paused, and the open code is void.
    assert_eq!(
        lan.sign_in(from(ALL_WRONG), wrong, None, now, wall),
        Err(SignInError::Paused(PAUSE.as_secs()))
    );
    assert_eq!(lan.code_open_s(now), None);
    assert_eq!(lan.paused_s(now), Some(PAUSE.as_secs()));
    // No new code, and even a right one is refused meanwhile.
    let refused = lan.open_code(now).unwrap_err();
    assert_eq!(refused.status, 429);
    assert!(refused.text.contains("10 minutes"), "{}", refused.text);
    assert!(matches!(
        lan.sign_in(ip("10.9.9.9"), &code, None, now, wall),
        Err(SignInError::Paused(_))
    ));
    // The PC's window is told; another device isn't.
    let shown = lan.json(true, true, true, None, now, wall);
    assert_eq!(shown["paused_s"], json!(PAUSE.as_secs()));
    assert!(lan
        .json(true, false, false, None, now, wall)
        .get("paused_s")
        .is_none());
    // After the pause, codes work again.
    let later = now + PAUSE;
    assert_eq!(lan.paused_s(later), None);
    let (code, _) = lan.open_code(later).unwrap();
    assert!(lan
        .sign_in(ip("10.9.9.8"), &code, None, later, wall)
        .is_ok());
}

#[test]
fn old_failures_age_out_of_the_shared_count() {
    let lan = running();
    let start = Instant::now();
    let wall = SystemTime::now();
    // 29 failures, then 10 minutes pass: the count starts again.
    for i in 0..ALL_WRONG - 1 {
        let from = ip(&format!("10.2.0.{}", 1 + i));
        assert_eq!(
            lan.sign_in(from, "123456", None, start, wall),
            Err(SignInError::NoCode)
        );
    }
    let later = start + ALL_WINDOW;
    for i in 0..ALL_WRONG - 1 {
        let from = ip(&format!("10.3.0.{}", 1 + i));
        assert_eq!(
            lan.sign_in(from, "123456", None, later, wall),
            Err(SignInError::NoCode)
        );
    }
    assert_eq!(lan.paused_s(later), None);
}

#[test]
fn sessions_end_after_thirty_days_and_are_kept_in_a_file() {
    let dir = std::env::temp_dir().join(format!("blueteeth-lan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let lan = Lan::new(Some(dir.clone()), 47_801);
    lan.set_status(
        Status {
            running: true,
            ..Status::default()
        },
        None,
    );
    let now = Instant::now();
    let wall = SystemTime::now();
    let (code, _) = lan.open_code(now).unwrap();
    let secret = lan.sign_in(ip("10.0.0.5"), &code, None, now, wall).unwrap();
    let text = std::fs::read_to_string(dir.join(SESSIONS_FILE)).unwrap();
    assert!(!text.contains(&secret));
    assert!(text.contains(&hash(&secret)));

    // Read back by a new start.
    let again = Lan::new(Some(dir.clone()), 47_801);
    let cookie = format!("{COOKIE}={secret}");
    assert!(again
        .session(&[&cookie], ip("10.0.0.5"), now, wall)
        .is_some());
    let month = wall + Duration::from_secs(SESSION_DAYS * DAY + 1);
    assert!(again
        .session(&[&cookie], ip("10.0.0.5"), now, month)
        .is_none());
    assert!(again.sessions(month).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_cookie_is_secure_http_only_strict_and_host_only() {
    let cookie = session_cookie(&"a".repeat(64));
    assert!(cookie.starts_with("__Host-blueteeth="));
    for flag in [
        "Secure",
        "HttpOnly",
        "SameSite=Strict",
        "Path=/",
        "Max-Age=2592000",
    ] {
        assert!(cookie.split("; ").any(|f| f == flag), "{flag}");
    }
    assert!(!cookie.contains("Domain"));
    assert!(cleared_cookie().contains("Max-Age=0"));
    // Only a well-formed secret is taken.
    assert_eq!(cookie_value(&["__Host-blueteeth=abc"]), None);
    let good = "b".repeat(64);
    assert_eq!(
        cookie_value(&["x=1", &format!("y=2; __Host-blueteeth={good}")]),
        Some(good.as_str())
    );
    // A phone signed in before the rename sends the old name.
    assert_eq!(
        cookie_value(&[&format!("__Host-roambt={good}")]),
        Some(good.as_str())
    );
    assert_eq!(
        cookie_value(&[&format!("__Host-roamba={good}")]),
        Some(good.as_str())
    );
}

#[test]
fn hosts_and_origins_on_the_network() {
    let lan = running();
    assert!(lan.host_ok(Some("192.168.1.20:47801")));
    assert!(lan.host_ok(Some("Gaming-PC.local:47801")));
    assert!(!lan.host_ok(Some("192.168.1.20:47800")));
    assert!(!lan.host_ok(Some("192.168.1.20")));
    assert!(!lan.host_ok(Some("evil.example:47801")));
    assert!(!lan.host_ok(Some("127.0.0.1:47801")));
    assert!(!lan.host_ok(None));
    assert!(lan.origin_ok(None));
    assert!(lan.origin_ok(Some("https://192.168.1.20:47801")));
    assert!(!lan.origin_ok(Some("http://192.168.1.20:47801")));
    assert!(!lan.origin_ok(Some("https://evil.example:47801")));
    assert!(!lan.origin_ok(Some("null")));
}

#[test]
fn what_other_devices_may_do() {
    for path in [
        "/api/v1/pairings/export",
        "/api/v1/pairings/import",
        "/api/v1/settings/reset",
        "/api/v1/boards/E/flash",
        "/api/v1/serial/flash",
        "/api/v1/computers",
        "/api/v1/computers/join-code",
        "/api/v1/firmware/signing-key",
        "/api/v1/keys",
    ] {
        assert!(local_only(path), "{path}");
        assert!(!lan_allowed("POST", path), "{path}");
    }
    // Signing others in: for admins only.
    for (method, path) in [
        ("POST", "/api/v1/lan/code"),
        ("DELETE", "/api/v1/lan/code"),
        ("DELETE", "/api/v1/lan/sessions/0123456789abcdef"),
    ] {
        assert!(lan_allowed(method, path), "{method} {path}");
        assert!(role_allows(Role::Admin, method, path));
        assert!(!role_allows(Role::Operator, method, path));
        assert!(!role_allows(Role::ReadOnly, method, path));
    }
    assert!(lan_allowed("GET", "/api/v1/state"));
    assert!(lan_allowed("PATCH", "/api/v1/settings"));
    assert!(lan_allowed("GET", "/api/v1/signal"));
    assert!(lan_allowed("POST", "/api/v1/pair"));
    assert!(lan_allowed("POST", "/api/v1/nodes/AB12/update"));
    assert!(lan_allowed("POST", "/api/v1/diagnostics"));
    assert!(lan_allowed("GET", "/index.html"));
    // Unknown: refused.
    assert!(!lan_allowed("POST", "/api/v1/something-new"));
    // Sections that decide what this PC signs, or where a password goes.
    use serde_json::json;
    assert!(local_settings(&json!({"advanced": {"firmware_file": "x"}})));
    assert!(local_settings(
        &json!({"roaming": {}, "mqtt": {"tls": false}})
    ));
    assert!(!local_settings(&json!({"roaming": {"grace_s": 5}})));
}

#[test]
fn qr_codes_are_only_for_the_listed_addresses() {
    let lan = running();
    assert_eq!(
        lan.urls(),
        vec![
            "https://gaming-pc:47801",
            "https://gaming-pc.local:47801",
            "https://192.168.1.20:47801"
        ]
    );
    let svg = lan.qr_svg("https://192.168.1.20:47801").unwrap();
    assert!(svg.contains("<svg"), "{svg}");
    assert!(svg.contains("viewBox"));
    assert!(!svg.contains("script"));
    for other in [
        "https://evil.example:47801",
        "https://192.168.1.20:47801/x",
        "javascript:alert(1)",
        "",
    ] {
        assert_eq!(lan.qr_svg(other), None, "{other}");
    }
    assert_eq!(
        Lan::new(None, 47_801).qr_svg("https://192.168.1.20:47801"),
        None
    );
}

#[test]
fn agents_are_summarised() {
    assert_eq!(agent_summary(PHONE), "Safari on iPhone");
    assert_eq!(
        agent_summary(
            "Mozilla/5.0 (Linux; Android 15) AppleWebKit/537.36 Chrome/131.0 Mobile Safari/537.36"
        ),
        "Chrome on Android"
    );
    assert_eq!(agent_summary(""), "A browser");
    assert_eq!(agent_summary("curl/8.0"), "A browser");
}

#[test]
fn codes_are_digits() {
    for _ in 0..50 {
        let c = random_code().unwrap();
        assert_eq!(c.len(), 6);
        assert!(c.bytes().all(|b| b.is_ascii_digit()));
    }
}

#[test]
fn only_an_admin_sets_up_keys_pressed_on_a_pc() {
    let one = "/api/v1/sent-keys/0a0b0c0d";
    let run = "/api/v1/sent-keys/0a0b0c0d/run";
    for role in [Role::Operator, Role::Limited, Role::ReadOnly] {
        assert!(!role_allows(role, "POST", "/api/v1/sent-keys"));
        assert!(!role_allows(role, "PATCH", one));
        assert!(!role_allows(role, "DELETE", one));
        assert_eq!(role_allows(role, "POST", run), role != Role::ReadOnly);
    }
    // Each has to be let in from the network in the first place.
    for path in ["/api/v1/sent-keys", one, run] {
        assert!(!local_only(path), "{path}");
    }
    assert!(local_only("/api/v1/nodes/N1/key") && local_only("/api/v1/signing"));
    assert!(role_allows(Role::Admin, "POST", "/api/v1/sent-keys"));
}

#[test]
fn operators_arrange_rooms_but_leave_settings_and_accounts() {
    for (method, path) in [
        ("POST", "/api/v1/rooms"),
        ("POST", "/api/v1/rooms/place"),
        ("POST", "/api/v1/quick-switches"),
        ("POST", "/api/v1/button-profiles"),
    ] {
        assert!(role_allows(Role::Operator, method, path), "{method} {path}");
        assert!(
            !role_allows(Role::ReadOnly, method, path),
            "{method} {path}"
        );
    }
    for (method, path) in [
        ("PATCH", "/api/v1/nodes/N1/settings"),
        ("POST", "/api/v1/nodes/N1/wifi"),
        ("DELETE", "/api/v1/nodes/N1/wifi"),
        ("POST", "/api/v1/nodes/N1/wifi/phone"),
        ("POST", "/api/v1/nodes/N1/bluetooth"),
        ("POST", "/api/v1/nodes/N1/restart"),
        ("PATCH", "/api/v1/settings"),
        ("POST", "/api/v1/computers"),
        ("DELETE", "/api/v1/computers/0123456789abcdef"),
        ("POST", "/api/v1/accounts"),
    ] {
        for role in [Role::Operator, Role::ReadOnly] {
            assert!(!role_allows(role, method, path), "{role:?} {method} {path}");
        }
    }
}

#[test]
fn each_role_may_do_its_part() {
    // A node's own things, such as the password for setting it up from a
    // phone, are an admin's.
    for role in [Role::Operator, Role::ReadOnly, Role::Limited] {
        for path in ["wifi/phone", "wifi", "settings", "forget"] {
            let path = format!("/api/v1/nodes/2307530000006681/{path}");
            assert!(!role_allows(role, "POST", &path), "{role:?} {path}");
        }
    }
    for role in [Role::Admin, Role::Operator, Role::ReadOnly] {
        assert!(role_allows(role, "GET", "/api/v1/state"));
        assert!(role_allows(role, "POST", "/api/v1/lan/sign-out"));
    }
    let device = "/api/v1/devices/AA:BB:CC:DD:EE:FF";
    for (method, path) in [
        ("PATCH", device),
        ("POST", "/api/v1/devices/AA:BB:CC:DD:EE:FF/identify"),
        ("POST", "/api/v1/devices/AA:BB:CC:DD:EE:FF/forget"),
        ("DELETE", "/api/v1/forgotten/AA:BB:CC:DD:EE:FF"),
        ("POST", "/api/v1/pair"),
        ("POST", "/api/v1/pair/input"),
        ("POST", "/api/v1/scan"),
        ("DELETE", "/api/v1/scan"),
        ("DELETE", "/api/v1/scan/results"),
    ] {
        assert!(role_allows(Role::Operator, method, path), "{method} {path}");
        assert!(
            !role_allows(Role::ReadOnly, method, path),
            "{method} {path}"
        );
        assert!(role_allows(Role::Admin, method, path), "{method} {path}");
    }
    for (method, path) in [
        ("PATCH", "/api/v1/settings"),
        ("POST", "/api/v1/nodes/N1/restart"),
        ("POST", "/api/v1/nodes/N1/update"),
        ("POST", "/api/v1/nodes/N1/borrow"),
        ("POST", "/api/v1/pairs"),
    ] {
        assert!(
            !role_allows(Role::Operator, method, path),
            "{method} {path}"
        );
        assert!(role_allows(Role::Admin, method, path), "{method} {path}");
    }
    // Sessions from before roles are admins, as they were.
    let old: Session = serde_json::from_value(json!({
        "id": "0123456789abcdef", "hash": "00", "agent": "x", "ip": "10.0.0.2",
        "created": 1, "seen": 1
    }))
    .unwrap();
    assert_eq!(old.role, Role::Admin);
}
