# Signing in with an account (OIDC, LDAP, SAML) — design, 2026-12-17

The owner asked (2026-12-17) for a login page with LDAP, OIDC and SAML, **for other devices
only** (the network window, `docs/lan-window.md`), and **optional on this PC, off by default**.
The network window stays HTTPS only. This adds account sign-in *beside* the 6-digit code; it
replaces nothing.

## What a person sees

- On another device, the sign-in page shows "Enter the code shown on the PC" as now, and under
  it one button per account sign-in that is set up: "Sign in with <name>" (OIDC or SAML, the name
  set by the owner, such as "Authentik"), or a user name and password form (LDAP).
- On this PC, nothing changes unless **Network → Access → "Sign in on this PC too"** is turned
  on (off by default). Then the window on `127.0.0.1` asks for the same sign-in as other devices,
  as well as coming from the tray icon (it adds to the tray check, never replaces it).
- Network → Access → "Signed-in devices" lists account sessions with the account's name ("ana@home via
  Authentik") next to code sessions, each removable as now.

## Settings (Network → Access, this PC only, like `mqtt`)

Shared across the cluster (one way to sign in for every server), secrets in the shared secret
items (`secret/access/...`), never shown back:

| Setting | Meaning |
|---|---|
| `access.code` | The 6-digit code sign-in (on; can be turned off once an account sign-in works) |
| `access.here` | Ask for sign-in on this PC's window too (off) |
| `access.oidc` | Name, issuer URL, client id (a public client: no secret), who may sign in |
| `access.ldap` | Name, `ldaps://` URL, user DN pattern or search base, who may sign in |
| `access.saml` | Name, IdP metadata URL or file, who may sign in |
| who may sign in | A list of accounts and/or groups; **empty means nobody** (never "anyone the IdP knows") |

## How each works

**OIDC** (authorization code flow with PKCE, `S256`). Discovery from
`<issuer>/.well-known/openid-configuration` over HTTPS (system trusted certificates, as the
update check). The redirect is `https://<pc name>:47801/api/v1/lan/oidc/back`; the owner adds it
to the IdP. `state`, `nonce` and the PKCE verifier are random, kept server-side for 10 minutes,
single use. The browser that starts a sign-in also gets the `state` in a cookie for those 10 minutes
(`__Host-blueteeth-oidc`, `SameSite=Lax` as it comes back from the provider's site), and only that
browser can end it: a link made from somebody else's sign-in does nothing. The code is exchanged at the token endpoint from the service itself over TLS, so the
ID token comes straight from the IdP; OIDC Core §3.1.3.7 lets TLS stand in for the token's
signature in that case. Checking it as well would add nothing: the keys to check it with come from the
same provider over the same TLS, so who could forge the token could forge them; and it would shut out
providers that sign with a client secret (HS256), which a public client doesn't have. Still checked: `iss`, `aud`, `azp`, `exp`, `iat`, `nonce`. The account
is `email` (only if `email_verified` is `true`), else `preferred_username`, else `sub`; a
`preferred_username` or `sub` with an `@` is never taken (it would pass for an address the provider
hasn't verified). Groups are from the `groups` claim. **No new crates**: ureq, rustls, sha2, getrandom and serde_json are there.

**LDAP** (simple bind over LDAPS only, never plain 389 or StartTLS downgrade). The password
from the form is used once to bind as the user (by DN pattern, `uid={user},ou=people,...`, or a
search as a service account), then a search for its groups if "who may sign in" names groups.
The password is never stored or logged and is wiped after the bind. Wrong passwords count
against the same per-address limits as wrong codes.

**SAML** (SP-initiated, HTTP-POST binding). Needs XML signature checking (exclusive
canonicalisation, signature wrapping defences). That is not safe to write by hand, and the
Rust option (`samael`) needs the libxml2 and xmlsec1 C libraries, which Windows doesn't have
and the installer would have to carry.

## Crates (need the owner's approval)

| For | Crate | Why / cost |
|---|---|---|
| OIDC | none | Built on what's there |
| LDAP, option 1 | `ldap3` 0.11 (`tls-rustls` feature) | The usual Rust LDAP client; brings tokio and its own rustls (ring provider unless set up), a large addition for one bind |
| LDAP, option 2 | none | A small hand-written client: BER for bind and one search, over the service's rustls. About 300 lines, unit-tested against captured packets; recommended |
| SAML, option 1 | `samael` 0.0.x | Needs libxml2/xmlsec1 C libraries on every OS (and in the installer); pre-1.0 |
| SAML, option 2 | none | Leave SAML out: Entra ID, Okta, Google, Keycloak, Authentik and ADFS all offer OIDC too; recommended |

## As built (2026-12-17): OIDC

- `service/src/web/oidc.rs`; settings `access.oidc` (`on`, `name`, `issuer`, `client_id`,
  `allowed`), changed only on this PC (403 from other devices, as `advanced` and `mqtt`) and
  shared with the cluster. **Network → Access** shows the address to give the provider.
- A **public client** with PKCE: no client secret to keep or share. Confidential clients (a
  secret) are not built; every provider named above offers public clients.
- `GET /api/v1/lan/oidc/start` and `/back`, network only, before a session (404 while off). The
  401 a signed-out device gets lists the buttons (`accounts`). The end of a sign-in is a small
  page that sets the cookie and moves on to `/`, not a redirect, so the `SameSite=Strict`
  cookie is sent on the next load.
- Starting a sign-in counts as a try: 10 per device per 10 minutes, as with codes, and none
  while signing in is paused. Refused sign-ins (a code or token the provider or the service
  turns down, an account not let in) count with wrong codes towards the pause; a provider that
  can't be reached doesn't. A session remembers "account via provider", shown under Network → Access → Signed-in devices.
- Not yet: "Sign in on this PC too" (`access.here`).

**E-mail addresses must be verified** (owner, 2026-12-24). To let people in by e-mail address,
the provider has to send `"email_verified": true` for verified addresses. If it doesn't, and the
list names the address (or there is no other name to go by), the sign-in page says so.

**Authentik** sends `email_verified: false` by default. Under Customisation → Property Mappings,
add a scope mapping with scope name `email` and this expression, then select it in the provider's
scopes in place of the default `email` mapping (only if your Authentik's addresses really are
verified):

```python
return {
    "email": request.user.email,
    "email_verified": True,
}
```

Entries that relied on a `preferred_username` with an `@` (some providers send the address there)
no longer match: use the verified e-mail address, a user name without `@`, or a group.

**User names are weaker.** A list entry without an `@` matches `preferred_username` or `sub`, which at
many providers a person can choose or change. They still work, but Settings warns: prefer the verified
e-mail address or a group.

## As built (2026-12-17): LDAP, option 2 (owner's choice)

- `service/src/web/ldap.rs`, no crate: BER for a simple bind, one search and an unbind, over
  the service's rustls (`aws-lc-rs`), LDAPS only (`ldaps://host[:port]`, 636 by default).
  Trusts the system's certificates, or `ca_file` (PEM).
- Settings `access.ldap`: `on`, `name`, `url`, `user_dn` (with `{user}` once: a DN pattern, or
  `{user}@domain` for Active Directory), `search_base`, `ca_file`, `allowed`. Changed only on
  this PC; shared with the cluster.
- The sign-in page shows a user name and password form; `POST /api/v1/lan/ldap/sign-in`
  (network only, needs the HTTPS `Origin`). User names are letters, digits and `. _ - @`, so
  nothing in them needs escaping in a DN or filter. An empty password is refused before
  anything is sent (an empty simple bind is "unauthenticated" and succeeds for anyone).
- Tries count with codes (10 per device per 10 minutes); wrong passwords and accounts not let
  in count towards the pause. The password is wiped after the bind and never logged.
- Groups: only when `allowed` has `group:` entries, from `memberOf` (the user's own entry for
  a DN, else `userPrincipalName` under `search_base`); `group:family` matches the group's DN
  or its first value (`cn=family,...`). Nested groups and directories without `memberOf` are
  not read.
- Not yet tried against a real directory.

## As built (2026-12-17): Blueteeth accounts

The owner wanted local accounts too, not only LDAP and OpenID Connect.

- `service/src/web/accounts.rs`: a user name (letters, digits, `. _ - @`, kept lower case) and
  a PBKDF2-HMAC-SHA256 hash of the password (600 000 rounds, a random 16-byte salt), written
  over the `hmac` and `sha2` crates already in use. Never the password. Checking a name that
  doesn't exist costs as much as a real one. At least 8 characters; at most 64 accounts.
- Kept as shared secret items `secret/accounts/<user>`: the same on every server of a cluster,
  in the owner-only secrets file.
- Managed only on the PC (`/api/v1/accounts`: list, add or change a password, remove), under
  Network → Access → Blueteeth accounts, with `access.local.on` to offer them.
- The sign-in page's user name and password form posts to `/api/v1/lan/password/sign-in`
  (renamed from `/lan/ldap/sign-in`): a Blueteeth account with that name first, else LDAP if
  it's on. Tries count with codes, as with LDAP. Removing an account or changing its password
  ends the sessions it made ("When a session ends", below).

## SAML

Left out (owner, 2026-12-17).

## Order

1. OIDC, with the Access settings, the sign-in buttons and account sessions (no new crates;
   built 2026-12-17, not yet tried against a real provider).
2. LDAP, option 2 (built 2026-12-17).
3. SAML: left out.

## Roles (owner request 2026-12-18)

Three roles, set when a device signs in and kept in its session (`lan::Session.role`):

| Role | May |
|---|---|
| Admin | Everything other devices may do (as before roles) |
| Operator | Look; change devices and pair them; add, rename, order and remove rooms and move nodes and PCs between them; use quick switches; change button profiles. Not a node's or PC's own settings, the server's settings, or accounts |
| Read only | Look (not at Radio), sign out |

Only an admin gets the log, diagnostics, and the `access`, `mqtt`, `network` and `advanced` settings.

In API paths, an Operator may also write `PATCH /devices/<a>`, the `/devices/<a>/…` actions
(except listening to its buttons), `/forgotten/<a>`, `/pair`, `/pair/input`, `/scan`,
`/rooms…` (including `/rooms/place`), `/quick-switches…` and `/button-profiles…`.

- `access.roles.admins` and `access.roles.operators` name accounts or `group:<name>`, matched as
  "who may sign in" is: OIDC groups from the `groups` claim, LDAP groups by DN or common name.
  Anyone else who may sign in is read only. **Both empty: everyone is an admin**, so turning
  roles on never locks anyone out by surprise.
- When either list names a group, LDAP looks up the user's groups and OIDC asks for the `groups`
  scope (only then: some providers refuse a scope they don't know). Authentik sends `groups`
  with `profile` anyway.
- The 6-digit code is shown on a PC, so a device signed in with it is an admin; so is the window
  on the PC itself for its administrators ([packaging.md](packaging.md)). Sessions from before roles
  are admins.
- A change of role counts at once (below). The Network page lists each signed-in device's role.
- Like the rest of `access`, the roles are shared by the cluster and changed in any server's own
  window (not from other devices). The Guide has Authentik's setup ("Signing in with accounts").

## When a session ends or changes

A session keeps who its account is (`web/standing.rs`): its name, its groups when it signed in, and
which password, issuer or directory that was with. The server that holds it asks its settings and
accounts again whenever they change, on every request and once a second in a live page. As the
cluster shares both, that is so on every server, a moment after the change reaches it.

- Signed out: a Blueteeth account that was removed or got another password; an account no longer in
  "Who may sign in"; everyone of a provider that was turned off, or changed for another.
- A new role: when the lists under Roles change.
- Not affected: devices signed in with the code, and every other account.
- Groups are those of the sign-in. Taking somebody out of a group at the provider counts at the next
  sign-in; to have it at once, remove the device on the Network page. The same for an account
  removed at the provider.
- Sessions from 0.9.4 or older hold only a name. A Blueteeth account's ends if its account is gone or
  its password was changed since. Another's stays as it is if its name is still in the list or the
  list names groups; from the next change of the lists its name alone counts, until it signs in
  again.
- Going back to 0.9.4 signs everyone out: it can't read these sessions.
