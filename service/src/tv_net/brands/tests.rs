//! TVs of our own on this PC, one of each brand. They show that what is sent
//! has the form that is written down, not that a real TV agrees.
#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};

use super::super::ws::base64;
use super::*;

fn me() -> Me {
    Me {
        name: "Den PC".into(),
        id: "blueteeth0123".into(),
    }
}

fn listen_here() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let at = listener.local_addr().unwrap();
    (listener, at)
}

/// The TV's end of a WebSocket.
struct Tv(TcpStream);

impl Tv {
    /// Lets one in. Returns what it asked for too.
    fn accept(listener: &TcpListener) -> (Self, String) {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(ANSWER_WITHIN)).unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            socket.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let ok = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n";
        socket.write_all(ok).unwrap();
        let head = String::from_utf8(head).unwrap();
        let path = head.split_whitespace().nth(1).unwrap().to_owned();
        (Self(socket), path)
    }

    fn say(&mut self, text: &str) {
        let length = u8::try_from(text.len()).unwrap();
        assert!(length < 126);
        self.0.write_all(&[0x81, length]).unwrap();
        self.0.write_all(text.as_bytes()).unwrap();
    }

    fn hear(&mut self) -> String {
        loop {
            let mut head = [0; 2];
            self.0.read_exact(&mut head).unwrap();
            let mut length = usize::from(head[1] & 0x7F);
            if length == 126 {
                let mut long = [0; 2];
                self.0.read_exact(&mut long).unwrap();
                length = u16::from_be_bytes(long).into();
            }
            let mut mask = [0; 4];
            self.0.read_exact(&mut mask).unwrap();
            let mut body = vec![0; length];
            self.0.read_exact(&mut body).unwrap();
            let each = body.iter().zip(mask.iter().cycle());
            let body = each.map(|(b, m)| b ^ m).collect();
            if head[0] == 0x81 {
                return String::from_utf8(body).unwrap();
            }
        }
    }
}

#[test]
fn a_samsung_gives_a_password_and_takes_keys() {
    let (listener, at) = listen_here();
    thread::scope(|scope| {
        let tv = scope.spawn(|| {
            let (mut tv, path) = Tv::accept(&listener);
            tv.say(r#"{"event":"ms.remote.touchDisable"}"#);
            tv.say(r#"{"event":"ms.channel.connect","data":{"token":"12345678"}}"#);
            (tv.hear(), path)
        });
        let connection = Duplex::plain(at).unwrap();
        let remote = samsung::Remote::over(connection, at.ip(), &me(), Some("a b"), true).unwrap();
        assert_eq!(remote.token(), Some("12345678"));
        remote.key("KEY_UP", true).unwrap();
        let (key, path) = tv.join().unwrap();
        let name = base64(b"Den PC").replace('=', "%3D");
        let wanted = format!("/api/v2/channels/samsung.remote.control?name={name}&token=a%20b");
        assert_eq!(path, wanted);
        let key: serde_json::Value = serde_json::from_str(&key).unwrap();
        assert_eq!(key["params"]["Cmd"], "Press");
        assert_eq!(key["params"]["DataOfCmd"], "KEY_UP");
    });
    assert!(samsung::let_in(r#"{"event":"ms.channel.unauthorized"}"#)
        .unwrap()
        .is_err());
    assert!(samsung::let_in(r#"{"event":"ms.channel.ready"}"#).is_none());
}

#[test]
fn an_lg_is_asked_once_and_takes_keys_on_a_line_of_their_own() {
    let (listener, at) = listen_here();
    thread::scope(|scope| {
        let tv = scope.spawn(|| {
            let (mut tv, _) = Tv::accept(&listener);
            assert!(tv.hear().contains("CONTROL_MOUSE_AND_KEYBOARD"));
            tv.say(r#"{"type":"response","id":"register","payload":{"pairingType":"PROMPT"}}"#);
            tv.say(r#"{"type":"registered","id":"register","payload":{"client-key":"abc"}}"#);
            assert!(tv.hear().contains("getPointerInputSocket"));
            tv.say(r#"{"type":"response","id":"pointer","payload":{"socketPath":"wss://other:3001/r/1/p"}}"#);
            let (mut keys, path) = Tv::accept(&listener);
            assert_eq!(path, "/r/1/p");
            keys.hear()
        });
        let connect = || Ok(Duplex::plain(at)?);
        let remote = lg::Remote::over(&connect, at.ip(), None, true).unwrap();
        assert_eq!(remote.token(), Some("abc"));
        remote.key("HOME", true).unwrap();
        assert_eq!(tv.join().unwrap(), "type:button\nname:HOME\n\n");

        // Nobody is there to allow it when it connects by itself.
        let tv = scope.spawn(|| {
            let (mut tv, _) = Tv::accept(&listener);
            tv.hear();
            tv.say(r#"{"type":"response","id":"register","payload":{"pairingType":"PROMPT"}}"#);
        });
        assert!(lg::Remote::over(&connect, at.ip(), Some("old"), false).is_err());
        tv.join().unwrap();
    });
    assert_eq!(lg::path_of("wss://x/a b"), None);
    assert_eq!(lg::path_of("nonsense"), None);
}

/// Takes one MQTT packet.
fn packet(socket: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut bytes = Vec::new();
    loop {
        if let Some((kind, body, _)) = hisense::first(&bytes).unwrap() {
            return (kind, body.to_vec());
        }
        let mut byte = [0];
        socket.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
    }
}

fn let_in(listener: &TcpListener) -> TcpStream {
    let (mut socket, _) = listener.accept().unwrap();
    socket.set_read_timeout(Some(ANSWER_WITHIN)).unwrap();
    let (kind, body) = packet(&mut socket);
    assert_eq!((kind, &body[..7]), (0x10, &b"\0\x04MQTT\x04"[..]));
    socket.write_all(&[0x20, 2, 0, 0]).unwrap();
    assert_eq!(packet(&mut socket).0, 0x82);
    socket.write_all(&[0x90, 3, 0, 1, 0]).unwrap();
    socket
}

#[test]
fn a_hisense_shows_a_code_and_takes_keys() {
    let (listener, at) = listen_here();
    let who = Who {
        id: "uuid:1".into(),
        name: "Den".into(),
    };
    thread::scope(|scope| {
        let tv = scope.spawn(|| {
            let mut tv = let_in(&listener);
            let about = "/remoteapp/mobile/blueteeth0123/ui_service/data/authentication";
            assert!(packet(&mut tv).1.ends_with(b"/actions/gettvstate"));
            tv.write_all(&hisense::publish(about, "")).unwrap();
            for result in [0, 1] {
                let (_, asked) = packet(&mut tv);
                assert!(asked.ends_with(br#"{"authNum":"0427"}"#));
                let answer = format!(r#"{{"result":{result}}}"#);
                let topic = format!("{about}code");
                tv.write_all(&hisense::publish(&topic, &answer)).unwrap();
            }
            let mut tv = let_in(&listener);
            packet(&mut tv).1
        });
        let connection = Duplex::plain(at).unwrap();
        let mut pairing = HisensePairing::over(connection, &me(), who).unwrap();
        assert!(pairing.wants_code());
        assert!(matches!(pairing.finish("12"), Err(TvError::WrongCode)));
        assert!(matches!(pairing.finish("0427"), Err(TvError::WrongCode)));
        pairing.finish("0427").unwrap();
        let remote = hisense::Remote::over(Duplex::plain(at).unwrap(), &me()).unwrap();
        remote.key("KEY_OK", true).unwrap();
        let key = tv.join().unwrap();
        assert!(key.ends_with(b"/remoteapp/tv/remote_service/blueteeth0123/actions/sendkeyKEY_OK"));
    });
}

#[test]
fn a_long_mqtt_packet_waits_until_it_is_whole() {
    let long = hisense::publish("a", &"x".repeat(300));
    assert_eq!(hisense::first(&long).unwrap().unwrap().2, long.len());
    for length in 0..long.len() {
        assert!(hisense::first(&long[..length]).unwrap().is_none());
    }
    assert!(hisense::first(&[0x30, 255, 255, 255, 255, 1]).is_err());
}

/// A Roku that answers each key with the next of `answers`.
fn roku(listener: &TcpListener, answers: &[u16]) -> Vec<String> {
    let each = answers.iter().map(|status| {
        let (mut socket, _) = listener.accept().unwrap();
        let mut bytes = [0; 1024];
        let count = socket.read(&mut bytes).unwrap();
        let answer =
            format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        socket.write_all(answer.as_bytes()).unwrap();
        let asked = String::from_utf8_lossy(&bytes[..count]).into_owned();
        asked.lines().next().unwrap_or_default().to_owned()
    });
    each.collect()
}

#[test]
fn a_roku_gets_each_key_down_and_up() {
    let (listener, at) = listen_here();
    thread::scope(|scope| {
        let tv = scope.spawn(|| roku(&listener, &[200, 200, 403]));
        let remote = roku::Remote::at(agent(), at);
        let (keys, held) = mpsc::channel();
        keys.send(Held::from([Button::Media(media::SELECT)]))
            .unwrap();
        keys.send(Held::new()).unwrap();
        keys.send(Held::from([Button::Media(media::HOME)])).unwrap();
        // The refused one ends the connection, and says what to change.
        let state = LinkState::default();
        let ended = talk(Brand::Roku, &remote, &held, &state, &|| ());
        assert!(ended
            .unwrap_err()
            .to_string()
            .contains("Control by mobile apps"));
        let wanted = ["keydown/Select", "keyup/Select", "keydown/Home"];
        let wanted = wanted.map(|key| format!("POST /{key} HTTP/1.1"));
        assert_eq!(tv.join().unwrap(), wanted);
    });
}

#[derive(Default)]
struct Written(Mutex<Vec<&'static str>>);

impl Session for Written {
    fn socket(&self) -> Option<&TcpStream> {
        None
    }
    fn key(&self, key: &'static str, _down: bool) -> io::Result<()> {
        lock(&self.0).push(key);
        Ok(())
    }
    fn test(&self) -> io::Result<()> {
        Ok(())
    }
    fn listen(&self, over: &dyn Fn() -> bool) -> Result<(), TvError> {
        while !over() {
            thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }
}

#[test]
fn a_held_arrow_goes_on_where_the_tv_has_only_presses() {
    let (remote, state) = (Written::default(), LinkState::default());
    let (keys, held) = mpsc::channel();
    thread::scope(|scope| {
        let (remote, state) = (&remote, &state);
        scope.spawn(move || talk(Brand::Lg, remote, &held, state, &|| ()));
        for button in [media::PLAY_PAUSE, media::PLAY_PAUSE, media::SEARCH] {
            keys.send(Held::from([Button::Media(button)])).unwrap();
            keys.send(Held::new()).unwrap();
        }
        keys.send(Held::from([Button::Key(0x52)])).unwrap();
        thread::sleep(REPEAT_AFTER + Duration::from_millis(700));
        state.over.store(true, Ordering::Release);
    });
    let pressed = lock(&remote.0);
    assert_eq!(pressed[..3], ["PAUSE", "PLAY", "UP"]);
    assert!(pressed.len() > 3 && pressed[3..].iter().all(|key| *key == "UP"));
}

#[test]
fn tvs_say_which_they_are() {
    let about = r#"{"name":"[TV] Den","device":{"duid":"uuid:7","name":"[TV] Den","TokenAuthSupport":"true"}}"#;
    let (who, safe) = samsung::read_who(about).unwrap();
    assert_eq!(
        (who.id.as_str(), who.name.as_str(), safe),
        ("uuid:7", "[TV] Den", true)
    );
    assert!(samsung::read_who(r#"{"device":{}}"#).is_none());
    let about = "<device-info><serial-number>X1</serial-number>\
                 <user-device-name></user-device-name>\
                 <friendly-device-name>Den Roku</friendly-device-name></device-info>";
    let who = roku::read_who(about).unwrap();
    assert_eq!((who.id.as_str(), who.name.as_str()), ("X1", "Den Roku"));
    let about = "<root><friendlyName>Den</friendlyName><UDN>uuid:9</UDN>\
                 <modelDescription>vidaa_support=1</modelDescription></root>";
    assert_eq!(hisense::read_who(about).unwrap().id, "uuid:9");
    assert!(
        hisense::read_who("<UDN>uuid:9</UDN>").is_none(),
        "another maker's"
    );
}

#[test]
fn passwords_are_kept_by_tv() {
    let folder = std::env::temp_dir().join(format!("blueteeth-tokens-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let tokens = Tokens::of(&folder);
    assert_eq!(tokens.get("a"), None);
    tokens.set("a", "1").unwrap();
    tokens.set("b", "2").unwrap();
    tokens.set("a", "3").unwrap();
    assert_eq!(tokens.get("a").as_deref(), Some("3"));
    assert_eq!(tokens.get("b").as_deref(), Some("2"));
    std::fs::remove_dir_all(&folder).unwrap();
}
