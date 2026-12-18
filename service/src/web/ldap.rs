//! Signing in other devices with an LDAP account (`docs/sign-in.md`): a
//! simple bind over LDAPS, never plain LDAP, written here (BER for a bind,
//! one search and an unbind) over this crate's rustls, with no LDAP crate.
//!
//! The person types a user name and password on the sign-in page
//! (`POST /api/v1/lan/password/sign-in`, after local accounts). The service binds as
//! `access.ldap.user_dn` with `{user}` replaced; a wrong password is result
//! 49 and counts like a wrong code. When `allowed` names groups, the user's
//! `memberOf` is read: from its own entry when the bind name is a DN, else
//! (Active Directory's `user@domain`) by `userPrincipalName` under
//! `search_base`. The password is used once, never stored or logged, and
//! the request that carried it is wiped.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::settings::SettingsError;

/// LDAPS's port.
const PORT: u16 = 636;
/// Connecting, and each read and write.
const TIMEOUT: Duration = Duration::from_secs(10);
/// The largest message read from the server.
const MAX_MESSAGE: usize = 256 * 1024;
/// The longest user name.
const MAX_USER: usize = 128;
/// The longest password.
const MAX_PASSWORD: usize = 256;
/// The longest text setting.
const MAX_TEXT: usize = 512;
/// At most this many entries in `allowed`.
const MAX_ALLOWED: usize = 64;
/// LDAP's "invalid credentials".
const INVALID_CREDENTIALS: u8 = 49;

/// `access.ldap`: sign-in with an LDAP directory.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LdapSettings {
    /// Offered on the sign-in page.
    pub on: bool,
    /// The form's name, such as "Home directory".
    pub name: String,
    /// `ldaps://host` or `ldaps://host:port`.
    pub url: String,
    /// Who to bind as, with `{user}` for the typed name, such as
    /// `uid={user},ou=people,dc=example,dc=com` or `{user}@example.com`.
    pub user_dn: String,
    /// Where to find a user bound as `user@domain` (Active Directory), to
    /// read its groups.
    pub search_base: String,
    /// A PEM file of the CA that signed the server's certificate; empty
    /// trusts the system's certificates.
    pub ca_file: String,
    /// Who may sign in: user names, or `group:<name>` (a group's common
    /// name or DN). Empty lets nobody in.
    pub allowed: Vec<String>,
}

impl LdapSettings {
    /// # Errors
    /// The first field that's wrong.
    pub fn check(&self) -> Result<(), SettingsError> {
        let bad = |field: &str, problem: &str| {
            Err(SettingsError::Value {
                field: format!("access.ldap.{field}"),
                problem: problem.into(),
            })
        };
        for (field, text) in [
            ("name", &self.name),
            ("url", &self.url),
            ("user_dn", &self.user_dn),
            ("search_base", &self.search_base),
            ("ca_file", &self.ca_file),
        ] {
            if text.len() > MAX_TEXT || text.chars().any(char::is_control) {
                return bad(field, "too long, or has a line break");
            }
        }
        if !self.url.is_empty() && server(&self.url).is_none() {
            return bad("url", "must be ldaps://host or ldaps://host:port");
        }
        if !self.user_dn.is_empty() && self.user_dn.matches("{user}").count() != 1 {
            return bad("user_dn", "must have {user} once");
        }
        if self.allowed.len() > MAX_ALLOWED
            || self.allowed.iter().any(|a| {
                a.trim().is_empty() || a.len() > MAX_TEXT || a.chars().any(char::is_control)
            })
        {
            return bad("allowed", "at most 64 users or groups, none empty");
        }
        if self.on && (self.url.is_empty() || self.user_dn.is_empty()) {
            return bad("on", "needs the address and the user DN first");
        }
        Ok(())
    }

    /// The form's heading: "Sign in with <name>".
    #[must_use]
    pub fn label(&self) -> String {
        let name = if self.name.trim().is_empty() {
            "your account"
        } else {
            self.name.trim()
        };
        format!("Sign in with {name}")
    }

    /// The name to bind as for `user`.
    #[must_use]
    pub fn bind_name(&self, user: &str) -> String {
        self.user_dn.replacen("{user}", user, 1)
    }

    /// Whether the settings need the user's groups.
    #[must_use]
    pub fn wants_groups(&self) -> bool {
        self.allowed.iter().any(|a| a.trim().starts_with("group:"))
    }
}

/// Whether `user` is a name that can go into a DN or a filter as it is:
/// letters, digits and `. _ - @`, 1 to 128 of them.
#[must_use]
pub fn user_ok(user: &str) -> bool {
    (1..=MAX_USER).contains(&user.len())
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'))
}

/// Whether `password` can be sent: not empty (an empty one is an
/// unauthenticated bind, which "succeeds" for anyone), at most 256 bytes.
#[must_use]
pub fn password_ok(password: &str) -> bool {
    !password.is_empty() && password.len() <= MAX_PASSWORD
}

/// The host and port of an `ldaps://` address.
#[must_use]
pub fn server(url: &str) -> Option<(String, u16)> {
    let rest = url.trim().strip_prefix("ldaps://")?.trim_end_matches('/');
    if rest.is_empty() || rest.contains(['/', '?', '@', ' ']) {
        return None;
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.ends_with(']') => {
            (host, port.parse::<u16>().ok().filter(|p| *p > 0)?)
        }
        _ => (rest, PORT),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    (!host.is_empty()).then(|| (host.to_owned(), port))
}

/// Whether `user` (bound as `bind`, in `groups`, as DNs) may sign in.
#[must_use]
pub fn allowed(allowed: &[String], user: &str, bind: &str, groups: &[String]) -> bool {
    allowed.iter().any(|entry| {
        let entry = entry.trim();
        match entry.strip_prefix("group:") {
            Some(group) => {
                let group = group.trim();
                groups.iter().any(|dn| {
                    dn.eq_ignore_ascii_case(group) || common_name(dn).eq_ignore_ascii_case(group)
                })
            }
            None => entry.eq_ignore_ascii_case(user) || entry.eq_ignore_ascii_case(bind),
        }
    })
}

/// A DN's first value: `family` in `cn=family,ou=groups,dc=example,dc=com`.
fn common_name(dn: &str) -> &str {
    let first = dn.split(',').next().unwrap_or(dn);
    first
        .split_once('=')
        .map_or(first, |(_, value)| value)
        .trim()
}

/// Why a sign-in didn't work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LdapError {
    /// Wrong user name or password.
    Wrong,
    /// The directory couldn't be asked (a sentence).
    Failed(String),
}

/// Signs `user` in: binds over LDAPS and, if the settings name groups,
/// reads the user's groups (DNs).
///
/// # Errors
/// See [`LdapError`].
pub fn sign_in(
    settings: &LdapSettings,
    user: &str,
    password: &str,
    groups_for_roles: bool,
) -> Result<Vec<String>, LdapError> {
    let failed = |why: String| LdapError::Failed(why);
    let (host, port) = server(&settings.url).ok_or_else(|| failed("no ldaps:// address".into()))?;
    let config = tls_config(&settings.ca_file).map_err(failed)?;
    let name = rustls::pki_types::ServerName::try_from(host.clone())
        .map_err(|_| failed(format!("{host} isn't a host name")))?;
    let address = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| failed(format!("can't find {host}: {e}")))?
        .next()
        .ok_or_else(|| failed(format!("can't find {host}")))?;
    let tcp = TcpStream::connect_timeout(&address, TIMEOUT)
        .map_err(|e| failed(format!("can't reach {host}:{port}: {e}")))?;
    let _ = tcp.set_read_timeout(Some(TIMEOUT));
    let _ = tcp.set_write_timeout(Some(TIMEOUT));
    let tls = rustls::ClientConnection::new(Arc::new(config), name)
        .map_err(|e| failed(format!("TLS: {e}")))?;
    let mut stream = rustls::StreamOwned::new(tls, tcp);
    let bind = settings.bind_name(user);
    // Its groups, when "who may sign in" or the roles name any.
    let search = (settings.wants_groups() || groups_for_roles)
        .then(|| group_search(settings, &bind))
        .flatten();
    talk(&mut stream, &bind, password, search.as_ref())
}

/// The search that finds the user's groups, if one can be made.
fn group_search(settings: &LdapSettings, bind: &str) -> Option<Search> {
    if bind.contains('=') {
        return Some(Search {
            base: bind.to_owned(),
            scope: 0,
            filter: present("objectClass"),
        });
    }
    let base = settings.search_base.trim();
    (!base.is_empty()).then(|| Search {
        base: base.to_owned(),
        scope: 2,
        filter: equal("userPrincipalName", bind),
    })
}

/// One search: `base`, `scope` (0 the entry itself, 2 everything under
/// it) and a BER filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    base: String,
    scope: u8,
    filter: Vec<u8>,
}

/// The conversation: bind, the group search if any, unbind.
///
/// # Errors
/// See [`LdapError`].
pub fn talk<S: Read + Write>(
    stream: &mut S,
    bind: &str,
    password: &str,
    search: Option<&Search>,
) -> Result<Vec<String>, LdapError> {
    let failed = |why: &str| LdapError::Failed(why.to_owned());
    let request = Zeroizing::new(bind_request(1, bind, password));
    stream
        .write_all(&request)
        .and_then(|()| stream.flush())
        .map_err(|e| LdapError::Failed(format!("can't send: {e}")))?;
    drop(request);
    let answer = read_message(stream).map_err(LdapError::Failed)?;
    match result_of(&answer, 1, 0x61).map_err(LdapError::Failed)? {
        0 => {}
        INVALID_CREDENTIALS => return Err(LdapError::Wrong),
        code => return Err(LdapError::Failed(format!("the directory said {code}"))),
    }
    let mut groups = Vec::new();
    if let Some(search) = search {
        let request = search_request(2, search);
        stream
            .write_all(&request)
            .and_then(|()| stream.flush())
            .map_err(|e| LdapError::Failed(format!("can't send: {e}")))?;
        loop {
            let message = read_message(stream).map_err(LdapError::Failed)?;
            let (id, op) = envelope(&message).ok_or_else(|| failed("a message can't be read"))?;
            if id != 2 {
                return Err(failed("an answer to another request"));
            }
            match op.tag {
                0x64 => groups
                    .extend(member_of(op.content).ok_or_else(|| failed("an entry can't be read"))?),
                0x73 => {} // a referral elsewhere: not followed
                0x65 => {
                    let code = result_of(&message, 2, 0x65).map_err(LdapError::Failed)?;
                    if code != 0 {
                        return Err(LdapError::Failed(format!(
                            "the directory said {code} when asked for groups"
                        )));
                    }
                    break;
                }
                _ => return Err(failed("an answer that isn't a search result")),
            }
        }
    }
    let _ = stream.write_all(&unbind_request(3));
    let _ = stream.flush();
    Ok(groups)
}

// =============================================================================
// BER
// =============================================================================

/// `tag`, its definite length, `content`.
fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(u8::try_from(len).unwrap_or(0));
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().take_while(|b| **b == 0).count();
        out.push(0x80 | u8::try_from(bytes.len() - skip).unwrap_or(0));
        out.extend_from_slice(&bytes[skip..]);
    }
    out.extend_from_slice(content);
    out
}

/// A non-negative INTEGER (or ENUMERATED, by `tag`).
fn int(tag: u8, n: u32) -> Vec<u8> {
    let bytes = n.to_be_bytes();
    let skip = bytes.iter().take(3).take_while(|b| **b == 0).count();
    let mut content = bytes[skip..].to_vec();
    if content[0] & 0x80 != 0 {
        content.insert(0, 0);
    }
    tlv(tag, &content)
}

/// `LDAPMessage` around `op`.
fn message(id: u32, op: &[u8]) -> Vec<u8> {
    let mut content = int(0x02, id);
    content.extend_from_slice(op);
    let out = tlv(0x30, &content);
    content.zeroize_vec();
    out
}

/// A simple `BindRequest`, LDAP v3.
#[must_use]
pub fn bind_request(id: u32, name: &str, password: &str) -> Vec<u8> {
    let mut body = int(0x02, 3);
    body.extend(tlv(0x04, name.as_bytes()));
    let mut secret = tlv(0x80, password.as_bytes());
    body.extend_from_slice(&secret);
    secret.zeroize_vec();
    let mut op = tlv(0x60, &body);
    body.zeroize_vec();
    let out = message(id, &op);
    op.zeroize_vec();
    out
}

/// A `SearchRequest` for `memberOf`.
fn search_request(id: u32, search: &Search) -> Vec<u8> {
    let mut body = tlv(0x04, search.base.as_bytes());
    body.extend(int(0x0A, u32::from(search.scope)));
    body.extend(int(0x0A, 0)); // never deref aliases
    body.extend(int(0x02, 2)); // size limit
    body.extend(int(0x02, 10)); // time limit, seconds
    body.extend(tlv(0x01, &[0])); // types only: no
    body.extend_from_slice(&search.filter);
    body.extend(tlv(0x30, &tlv(0x04, b"memberOf")));
    message(id, &tlv(0x63, &body))
}

/// An `UnbindRequest`.
fn unbind_request(id: u32) -> Vec<u8> {
    message(id, &[0x42, 0x00])
}

/// The filter `(attribute=*)`.
fn present(attribute: &str) -> Vec<u8> {
    tlv(0x87, attribute.as_bytes())
}

/// The filter `(attribute=value)`; `value` is checked by [`user_ok`] (no
/// characters a filter treats specially).
fn equal(attribute: &str, value: &str) -> Vec<u8> {
    let mut body = tlv(0x04, attribute.as_bytes());
    body.extend(tlv(0x04, value.as_bytes()));
    tlv(0xA3, &body)
}

/// One TLV read from a buffer.
#[derive(Debug, Clone, Copy)]
struct Tlv<'a> {
    tag: u8,
    content: &'a [u8],
}

/// The first TLV in `bytes`, and what follows it.
fn take(bytes: &[u8]) -> Option<(Tlv<'_>, &[u8])> {
    let (&tag, rest) = bytes.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let n = usize::from(first & 0x7F);
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        let len = rest[..n]
            .iter()
            .fold(0usize, |len, b| (len << 8) | usize::from(*b));
        (len, &rest[n..])
    };
    (rest.len() >= len).then(|| {
        (
            Tlv {
                tag,
                content: &rest[..len],
            },
            &rest[len..],
        )
    })
}

/// A whole `LDAPMessage` read from `stream`.
fn read_message<S: Read>(stream: &mut S) -> Result<Vec<u8>, String> {
    let lost = |e: std::io::Error| format!("the directory stopped answering: {e}");
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).map_err(lost)?;
    if head[0] != 0x30 {
        return Err("the directory's answer isn't LDAP".into());
    }
    let mut out = head.to_vec();
    let len = if head[1] < 0x80 {
        usize::from(head[1])
    } else {
        let n = usize::from(head[1] & 0x7F);
        if n == 0 || n > 4 {
            return Err("the directory's answer isn't LDAP".into());
        }
        let mut bytes = vec![0u8; n];
        stream.read_exact(&mut bytes).map_err(lost)?;
        out.extend_from_slice(&bytes);
        bytes
            .iter()
            .fold(0usize, |len, b| (len << 8) | usize::from(*b))
    };
    if len > MAX_MESSAGE {
        return Err("the directory's answer is too large".into());
    }
    let start = out.len();
    out.resize(start + len, 0);
    stream.read_exact(&mut out[start..]).map_err(lost)?;
    Ok(out)
}

/// A message's id and operation.
fn envelope(message: &[u8]) -> Option<(u32, Tlv<'_>)> {
    let (outer, _) = take(message)?;
    let (id, rest) = take(outer.content)?;
    if id.tag != 0x02 || id.content.is_empty() || id.content.len() > 4 {
        return None;
    }
    let id = id
        .content
        .iter()
        .fold(0u32, |n, b| (n << 8) | u32::from(*b));
    let (op, _) = take(rest)?;
    Some((id, op))
}

/// The result code of an `LDAPResult` answer to `id`, of operation `tag`.
fn result_of(message: &[u8], id: u32, tag: u8) -> Result<u8, String> {
    let unreadable = || "the directory's answer can't be read".to_owned();
    let (got, op) = envelope(message).ok_or_else(unreadable)?;
    if got != id || op.tag != tag {
        return Err("the directory answered something else".into());
    }
    let (code, _) = take(op.content).ok_or_else(unreadable)?;
    match (code.tag, code.content) {
        (0x0A, [value]) => Ok(*value),
        (0x0A, [0, value]) => Ok(*value),
        (0x0A, _) => Ok(u8::MAX),
        _ => Err(unreadable()),
    }
}

/// The `memberOf` values of a `SearchResultEntry`'s content.
fn member_of(entry: &[u8]) -> Option<Vec<String>> {
    let (_name, rest) = take(entry)?;
    let (attributes, _) = take(rest)?;
    let mut groups = Vec::new();
    let mut list = attributes.content;
    while !list.is_empty() {
        let (attribute, next) = take(list)?;
        list = next;
        let (kind, values) = take(attribute.content)?;
        if !kind.content.eq_ignore_ascii_case(b"memberOf") {
            continue;
        }
        let (set, _) = take(values)?;
        let mut values = set.content;
        while !values.is_empty() {
            let (value, next) = take(values)?;
            values = next;
            groups.push(String::from_utf8_lossy(value.content).into_owned());
        }
    }
    Some(groups)
}

/// TLS for the directory: this crate's rustls with `aws-lc-rs`, trusting
/// the CA file if one is set, else the system's certificates.
fn tls_config(ca_file: &str) -> Result<rustls::ClientConfig, String> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::CertificateDer;
    let mut roots = rustls::RootCertStore::empty();
    let ca_file = ca_file.trim();
    if ca_file.is_empty() {
        for cert in rustls_native_certs::load_native_certs().certs {
            let _ = roots.add(cert); // some system certificates don't parse
        }
    } else {
        let certs = CertificateDer::pem_file_iter(ca_file)
            .map_err(|e| format!("can't read the CA file {ca_file}: {e}"))?;
        for cert in certs {
            let cert = cert.map_err(|e| format!("the CA file {ca_file} isn't PEM: {e}"))?;
            roots
                .add(cert)
                .map_err(|e| format!("a certificate in {ca_file} can't be used: {e}"))?;
        }
    }
    if roots.is_empty() {
        return Err("no trusted certificates for the directory; set its CA file".into());
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Wipes a buffer that held a password.
trait ZeroizeVec {
    fn zeroize_vec(&mut self);
}

impl ZeroizeVec for Vec<u8> {
    fn zeroize_vec(&mut self) {
        zeroize::Zeroize::zeroize(self);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A directory that answers with `answers` and keeps what it's sent.
    struct Fake {
        answers: Cursor<Vec<u8>>,
        sent: Vec<u8>,
    }

    impl Read for Fake {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.answers.read(buf)
        }
    }

    impl Write for Fake {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.sent.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn fake(answers: &[Vec<u8>]) -> Fake {
        Fake {
            answers: Cursor::new(answers.concat()),
            sent: Vec::new(),
        }
    }

    fn result(id: u32, tag: u8, code: u32) -> Vec<u8> {
        let mut body = int(0x0A, code);
        body.extend(tlv(0x04, b""));
        body.extend(tlv(0x04, b""));
        message(id, &tlv(tag, &body))
    }

    fn entry(id: u32, dn: &str, groups: &[&str]) -> Vec<u8> {
        let values: Vec<u8> = groups
            .iter()
            .flat_map(|g| tlv(0x04, g.as_bytes()))
            .collect();
        let mut attribute = tlv(0x04, b"memberOf");
        attribute.extend(tlv(0x31, &values));
        let mut body = tlv(0x04, dn.as_bytes());
        body.extend(tlv(0x30, &tlv(0x30, &attribute)));
        message(id, &tlv(0x64, &body))
    }

    #[test]
    fn a_bind_request_is_ber_as_rfc_4511_says() {
        assert_eq!(
            bind_request(1, "cn=a", "b"),
            [
                0x30, 0x11, 0x02, 0x01, 0x01, 0x60, 0x0C, 0x02, 0x01, 0x03, 0x04, 0x04, b'c', b'n',
                b'=', b'a', 0x80, 0x01, b'b'
            ]
        );
        assert_eq!(int(0x02, 200), [0x02, 0x02, 0x00, 0xC8]);
        assert_eq!(int(0x02, 0), [0x02, 0x01, 0x00]);
        let long = tlv(0x04, &[7; 300]);
        assert_eq!(&long[..4], &[0x04, 0x82, 0x01, 0x2C]);
        let (back, rest) = take(&long).unwrap();
        assert_eq!((back.tag, back.content.len(), rest.len()), (0x04, 300, 0));
        assert!(take(&[0x04, 0x05, 1]).is_none(), "short");
        assert!(
            take(&[0x04, 0x85, 0, 0, 0, 0, 1]).is_none(),
            "too long a length"
        );
    }

    #[test]
    fn a_right_password_signs_in_and_reads_the_groups() {
        let dn = "uid=ana,ou=people,dc=example,dc=com";
        let mut server = fake(&[
            result(1, 0x61, 0),
            entry(
                2,
                dn,
                &[
                    "cn=family,ou=groups,dc=example,dc=com",
                    "cn=x,dc=example,dc=com",
                ],
            ),
            result(2, 0x65, 0),
        ]);
        let search = Search {
            base: dn.into(),
            scope: 0,
            filter: present("objectClass"),
        };
        let groups = talk(&mut server, dn, "pw", Some(&search)).unwrap();
        assert_eq!(groups.len(), 2);
        assert!(allowed(&["group:Family".into()], "ana", dn, &groups));
        assert!(!allowed(&["group:admins".into()], "ana", dn, &groups));
        // The bind went first, then the search, then an unbind.
        let (first, rest) = take(&server.sent).unwrap();
        assert_eq!(envelope(&server.sent).unwrap().1.tag, 0x60);
        assert!(first.content.windows(2).any(|w| w == b"pw"));
        assert_eq!(envelope(rest).unwrap().1.tag, 0x63);
        let (_, last) = take(rest).unwrap();
        assert_eq!(envelope(last).unwrap().into_cmp(), (3, 0x42, 0));
    }

    #[test]
    fn a_wrong_password_is_wrong_and_nothing_else_is_asked() {
        let mut server = fake(&[result(1, 0x61, 49)]);
        assert_eq!(
            talk(&mut server, "uid=ana", "no", None),
            Err(LdapError::Wrong)
        );
        assert_eq!(
            take(&server.sent).unwrap().1.len(),
            0,
            "no search, no unbind"
        );
        let mut busy = fake(&[result(1, 0x61, 51)]);
        assert!(matches!(
            talk(&mut busy, "uid=ana", "pw", None),
            Err(LdapError::Failed(_))
        ));
        let mut other = fake(&[result(7, 0x61, 0)]);
        assert!(matches!(
            talk(&mut other, "uid=ana", "pw", None),
            Err(LdapError::Failed(_))
        ));
        let mut junk = fake(&[vec![0x04, 0x00]]);
        assert!(matches!(
            talk(&mut junk, "uid=ana", "pw", None),
            Err(LdapError::Failed(_))
        ));
    }

    #[test]
    fn names_passwords_and_addresses_are_checked() {
        assert!(user_ok("ana.b-c_d@example.com"));
        for bad in [
            "",
            "a,b",
            "a=b",
            "a*",
            "a(b)",
            "a\\b",
            "a b",
            &"a".repeat(129),
        ] {
            assert!(!user_ok(bad), "{bad}");
        }
        assert!(!password_ok(""), "an empty password binds as nobody");
        assert!(password_ok("x"));
        assert_eq!(
            server("ldaps://dir.example.com"),
            Some(("dir.example.com".into(), 636))
        );
        assert_eq!(
            server("ldaps://dir.example.com:3269/"),
            Some(("dir.example.com".into(), 3269))
        );
        assert_eq!(
            server("ldaps://[fd00::1]:636"),
            Some(("fd00::1".into(), 636))
        );
        for bad in [
            "ldap://dir.example.com",
            "ldaps://",
            "ldaps://a/b",
            "ldaps://a:0",
            "ldaps://u@a",
        ] {
            assert!(server(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_groups_are_found_by_dn_or_by_principal_name() {
        let mut s = LdapSettings {
            user_dn: "uid={user},ou=people,dc=example,dc=com".into(),
            allowed: vec!["group:family".into()],
            ..LdapSettings::default()
        };
        let bind = s.bind_name("ana");
        assert_eq!(bind, "uid=ana,ou=people,dc=example,dc=com");
        assert_eq!(group_search(&s, &bind).unwrap().scope, 0);
        s.user_dn = "{user}@example.com".into();
        let bind = s.bind_name("ana");
        assert!(group_search(&s, &bind).is_none(), "no search base");
        s.search_base = "dc=example,dc=com".into();
        let search = group_search(&s, &bind).unwrap();
        assert_eq!(search.scope, 2);
        assert_eq!(search.filter, equal("userPrincipalName", "ana@example.com"));
        assert!(s.wants_groups());
        assert!(allowed(&["ANA".into()], "ana", &bind, &[]));
    }

    #[test]
    fn settings_need_ldaps_and_one_user_placeholder() {
        let mut s = LdapSettings::default();
        assert!(s.check().is_ok());
        s.on = true;
        assert!(s.check().is_err());
        s.url = "ldap://dir.example.com".into();
        s.user_dn = "uid={user},dc=example,dc=com".into();
        assert!(s.check().is_err());
        s.url = "ldaps://dir.example.com".into();
        assert!(s.check().is_ok());
        s.user_dn = "uid=x,dc=example,dc=com".into();
        assert!(s.check().is_err());
        assert_eq!(LdapSettings::default().label(), "Sign in with your account");
    }

    trait IntoCmp {
        fn into_cmp(self) -> (u32, u8, usize);
    }

    impl IntoCmp for (u32, Tlv<'_>) {
        fn into_cmp(self) -> (u32, u8, usize) {
            (self.0, self.1.tag, self.1.content.len())
        }
    }
}
