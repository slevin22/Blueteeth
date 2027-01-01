//! Whose program holds the other end of a connection on this PC: the
//! Blueteeth window (docs/gui-plan.md §1) gives a local administrator full
//! control and everyone else a limited window, whatever they send.
//!
//! Windows' table of TCP connections names the process; the process's token
//! names its account and groups. An administrator's program that isn't run
//! elevated has the Administrators group in its token too, marked "for
//! refusals only", and counts: it is the account that matters here, not the
//! elevation. Groups inside groups, domain and Entra accounts are what they
//! were when the account signed in, as everywhere in Windows.

// =============================================================================
// Imports
// =============================================================================

use std::ffi::c_void;
use std::io;
use std::mem::{offset_of, size_of};
use std::net::SocketAddrV4;
use std::ptr;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, NO_ERROR,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCPROW_OWNER_MODULE, MIB_TCPTABLE_OWNER_MODULE,
    TCP_TABLE_OWNER_MODULE_ALL,
};
use windows_sys::Win32::Security::{
    EqualSid, GetLengthSid, GetTokenInformation, IsWellKnownSid, TokenGroups, TokenUser,
    WinBuiltinAdministratorsSid, WinLocalSystemSid, SID_AND_ATTRIBUTES, TOKEN_GROUPS,
    TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

// =============================================================================
// Types
// =============================================================================

/// What the account at the other end of a connection is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// Its SID, `S-1-5-…`.
    pub sid: String,
    /// In the local Administrators group (by its SID, S-1-5-32-544).
    pub administrator: bool,
    /// Windows itself (LocalSystem). A service that passes on what anyone
    /// sends it (a proxy) can run as it, so it says nothing of who asks.
    pub system: bool,
    /// The account this program runs as.
    pub own: bool,
}

/// A handle, closed when dropped.
struct Handle(HANDLE);

/// What `GetTokenInformation` gave: `u64`s, so that the structures in it are
/// aligned.
struct Information(Vec<u64>);

// =============================================================================
// Constants
// =============================================================================

/// `AF_INET`.
const IPV4: u32 = 2;

/// Tries at the table, which can grow between asking its size and reading it.
const TRIES: usize = 8;

// =============================================================================
// Public API
// =============================================================================

/// The account whose program made the connection from `peer` to `own`, both
/// on this PC.
///
/// # Errors
/// If the connection is gone, or Windows doesn't say whose it is.
pub fn account(peer: SocketAddrV4, own: SocketAddrV4) -> io::Result<Account> {
    let (pid, connected) = owner(peer, own)?;
    let process = open(pid)?;
    // A process number is used again: one that started after the connection
    // was made isn't the one that made it.
    if started(&process)? > connected {
        return Err(io::Error::other("the program that connected has ended"));
    }
    let token = token(&process)?;
    let user = information(&token, TokenUser)?;
    let sid = user.user()?;
    let here = information(&own_token()?, TokenUser)?;
    let groups = information(&token, TokenGroups)?;
    Ok(Account {
        sid: words(&sid)?,
        administrator: groups.has_administrators()?,
        system: is_system(&sid),
        own: same(&sid, &here.user()?),
    })
}

// =============================================================================
// Helpers
// =============================================================================

impl Drop for Handle {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the handle was opened here and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// The process at `peer`'s end of its connection to `own`, and when the
/// connection was made (a `FILETIME`).
#[allow(unsafe_code)]
fn owner(peer: SocketAddrV4, own: SocketAddrV4) -> io::Result<(u32, i64)> {
    let mut buffer: Vec<u64> = Vec::new();
    for _ in 0..TRIES {
        let mut size = u32::try_from(buffer.len() * size_of::<u64>()).unwrap_or(u32::MAX);
        let table = if buffer.is_empty() {
            ptr::null_mut()
        } else {
            buffer.as_mut_ptr().cast::<c_void>()
        };
        // SAFETY: `table` is null or points to `size` writable bytes.
        let said = unsafe {
            GetExtendedTcpTable(table, &mut size, 0, IPV4, TCP_TABLE_OWNER_MODULE_ALL, 0)
        };
        match said {
            NO_ERROR if !buffer.is_empty() => {
                return find(&buffer, peer, own)
                    .ok_or_else(|| io::Error::other("the connection isn't there any more"));
            }
            NO_ERROR | ERROR_INSUFFICIENT_BUFFER => {
                // Some room for connections made meanwhile.
                let bytes = size as usize + 16 * size_of::<MIB_TCPROW_OWNER_MODULE>();
                buffer = vec![0; bytes.div_ceil(size_of::<u64>())];
            }
            code => {
                return Err(io::Error::from_raw_os_error(i32::from_ne_bytes(
                    code.to_ne_bytes(),
                )))
            }
        }
    }
    Err(io::Error::other("the table of connections keeps growing"))
}

/// `peer`'s row in the table of connections in `buffer`.
#[allow(unsafe_code)]
fn find(buffer: &[u64], peer: SocketAddrV4, own: SocketAddrV4) -> Option<(u32, i64)> {
    let bytes = std::mem::size_of_val(buffer);
    let start = buffer.as_ptr().cast::<u8>();
    let first = offset_of!(MIB_TCPTABLE_OWNER_MODULE, table);
    if bytes < first {
        return None;
    }
    // SAFETY: the buffer holds at least the count (checked above).
    let count = unsafe { start.cast::<u32>().read_unaligned() } as usize;
    let room = (bytes - first) / size_of::<MIB_TCPROW_OWNER_MODULE>();
    let address = |a: SocketAddrV4| u32::from_ne_bytes(a.ip().octets());
    // The table keeps a port in network order in its low 16 bits.
    let port = |p: u32| u16::from_be((p & 0xFFFF) as u16);
    (0..count.min(room))
        .map(|n| {
            let at = first + n * size_of::<MIB_TCPROW_OWNER_MODULE>();
            // SAFETY: `n` is below what the buffer has room for, and a row
            // is plain numbers, valid whatever the bytes.
            unsafe {
                start
                    .add(at)
                    .cast::<MIB_TCPROW_OWNER_MODULE>()
                    .read_unaligned()
            }
        })
        .find(|row| {
            row.dwLocalAddr == address(peer)
                && port(row.dwLocalPort) == peer.port()
                && row.dwRemoteAddr == address(own)
                && port(row.dwRemotePort) == own.port()
                // Nobody's: closed, and waiting.
                && row.dwOwningPid != 0
        })
        .map(|row| (row.dwOwningPid, row.liCreateTimestamp))
}

#[allow(unsafe_code)]
fn open(pid: u32) -> io::Result<Handle> {
    // SAFETY: takes numbers only; a null answer is checked.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(Handle(process))
}

/// When `process` started, a `FILETIME`.
#[allow(unsafe_code)]
fn started(process: &Handle) -> io::Result<i64> {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exit, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the handle is open, and each pointer is to a FILETIME of ours.
    let done =
        unsafe { GetProcessTimes(process.0, &mut created, &mut exit, &mut kernel, &mut user) };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((i64::from(created.dwHighDateTime) << 32) | i64::from(created.dwLowDateTime))
}

#[allow(unsafe_code)]
fn token(process: &Handle) -> io::Result<Handle> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: the handle is open, and `token` is ours to write.
    if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Handle(token))
}

#[allow(unsafe_code)]
fn own_token() -> io::Result<Handle> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: the current process's handle is always valid and needs no
    // closing; `token` is ours to write.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Handle(token))
}

#[allow(unsafe_code)]
fn information(token: &Handle, class: TOKEN_INFORMATION_CLASS) -> io::Result<Information> {
    let mut size = 0u32;
    // SAFETY: a null buffer of no length: only the size is written.
    unsafe { GetTokenInformation(token.0, class, ptr::null_mut(), 0, &mut size) };
    let mut buffer = vec![0u64; (size as usize).div_ceil(size_of::<u64>())];
    if buffer.is_empty() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the buffer has room for `size` bytes.
    let done = unsafe {
        GetTokenInformation(
            token.0,
            class,
            buffer.as_mut_ptr().cast::<c_void>(),
            size,
            &mut size,
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Information(buffer))
}

/// An account or group in an [`Information`], which it can't outlive.
struct Sid<'a>(
    SID_AND_ATTRIBUTES,
    std::marker::PhantomData<&'a Information>,
);

impl Information {
    /// The account, of a `TokenUser` answer.
    #[allow(unsafe_code)]
    fn user(&self) -> io::Result<Sid<'_>> {
        if std::mem::size_of_val(&*self.0) < size_of::<TOKEN_USER>() {
            return Err(io::Error::other("the program's account can't be read"));
        }
        // SAFETY: Windows filled the buffer with a TOKEN_USER (its size is
        // checked), aligned as `u64`s are; its SID is in the buffer too.
        let user = unsafe { self.0.as_ptr().cast::<TOKEN_USER>().read() };
        Ok(Sid(user.User, std::marker::PhantomData))
    }

    /// Whether a `TokenGroups` answer has the local Administrators, for
    /// refusals only or not.
    #[allow(unsafe_code)]
    fn has_administrators(&self) -> io::Result<bool> {
        let bytes = std::mem::size_of_val(&*self.0);
        let first = offset_of!(TOKEN_GROUPS, Groups);
        if bytes < first {
            return Err(io::Error::other("the program's groups can't be read"));
        }
        let start = self.0.as_ptr().cast::<u8>();
        // SAFETY: the buffer holds at least the count (checked above).
        let count = unsafe { start.cast::<u32>().read() } as usize;
        let room = (bytes - first) / size_of::<SID_AND_ATTRIBUTES>();
        Ok((0..count.min(room)).any(|n| {
            // SAFETY: `n` is below what the buffer has room for, and Windows
            // filled that many; each SID is in the buffer too.
            unsafe {
                let group = start
                    .add(first + n * size_of::<SID_AND_ATTRIBUTES>())
                    .cast::<SID_AND_ATTRIBUTES>()
                    .read();
                IsWellKnownSid(group.Sid, WinBuiltinAdministratorsSid) != 0
            }
        }))
    }
}

/// `sid` as it is written, `S-1-5-…`.
#[allow(unsafe_code)]
fn words(sid: &Sid<'_>) -> io::Result<String> {
    // SAFETY: the SID is in the buffer `sid` borrows, and is as long as
    // Windows says.
    let bytes = unsafe {
        let length = GetLengthSid(sid.0.Sid) as usize;
        std::slice::from_raw_parts(sid.0.Sid.cast::<u8>(), length)
    };
    written(bytes).ok_or_else(|| io::Error::other("the account's SID can't be read"))
}

/// A SID's bytes: its revision, how many parts, the authority (6 bytes, the
/// highest first) and the parts (4 bytes each, the lowest first).
fn written(bytes: &[u8]) -> Option<String> {
    let (head, parts) = bytes.split_at_checked(8)?;
    let authority = head[2..].iter().fold(0u64, |n, b| n << 8 | u64::from(*b));
    let mut text = format!("S-{}-{authority}", head[0]);
    for part in parts.chunks_exact(4).take(usize::from(head[1])) {
        let part = u32::from_le_bytes(part.try_into().ok()?);
        text.push_str(&format!("-{part}"));
    }
    Some(text)
}

#[allow(unsafe_code)]
fn is_system(sid: &Sid<'_>) -> bool {
    // SAFETY: the SID is in the buffer `sid` borrows.
    unsafe { IsWellKnownSid(sid.0.Sid, WinLocalSystemSid) != 0 }
}

#[allow(unsafe_code)]
fn same(a: &Sid<'_>, b: &Sid<'_>) -> bool {
    // SAFETY: each SID is in the buffer its `Sid` borrows.
    unsafe { EqualSid(a.0.Sid, b.0.Sid) != 0 }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::net::{SocketAddr, TcpListener, TcpStream};

    fn v4(a: SocketAddr) -> SocketAddrV4 {
        match a {
            SocketAddr::V4(a) => a,
            SocketAddr::V6(_) => panic!("not IPv4"),
        }
    }

    #[test]
    fn a_sid_is_written_as_windows_does() {
        let administrators = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0];
        assert_eq!(written(&administrators).as_deref(), Some("S-1-5-32-544"));
        assert_eq!(written(&[1, 0, 0]), None);
    }

    #[test]
    fn a_connection_from_this_program_is_this_accounts() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, peer) = listener.accept().unwrap();
        let own = v4(server.local_addr().unwrap());
        let account = account(v4(peer), own).unwrap();
        assert!(account.own);
        assert!(account.sid.starts_with("S-1-5-"), "{}", account.sid);
        drop(client);
        // An address nobody connected from is nobody's.
        let nobody = SocketAddrV4::new(*own.ip(), 1);
        assert!(super::account(nobody, own).is_err());
    }
}
