//! A connection, encrypted or not, that one thread reads while another
//! writes.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::Mutex;
use std::time::Duration;

use rustls::ClientConnection;

use super::{lock, Stream, ANSWER_WITHIN, CONNECT_WITHIN};

pub(super) struct Duplex {
    socket: TcpStream,
    /// The lock keeps each message whole.
    tls: Option<Mutex<ClientConnection>>,
}

impl Duplex {
    /// One that isn't encrypted.
    pub(super) fn plain(to: SocketAddr) -> io::Result<Self> {
        let socket = TcpStream::connect_timeout(&to, CONNECT_WITHIN)?;
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(ANSWER_WITHIN))?;
        socket.set_write_timeout(Some(ANSWER_WITHIN))?;
        Ok(Self { socket, tls: None })
    }

    pub(super) fn encrypted(stream: Stream) -> Self {
        let (connection, socket) = stream.into_parts();
        Self {
            socket,
            tls: Some(Mutex::new(connection)),
        }
    }

    pub(super) fn socket(&self) -> &TcpStream {
        &self.socket
    }

    /// How long a read waits.
    pub(super) fn patience(&self, patience: Duration) -> io::Result<()> {
        self.socket.set_read_timeout(Some(patience))
    }

    /// Ends it, for whoever reads it too.
    pub(super) fn close(&self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }

    pub(super) fn send(&self, bytes: &[u8]) -> io::Result<()> {
        let Some(tls) = &self.tls else {
            return (&self.socket).write_all(bytes);
        };
        let mut connection = lock(tls);
        connection.writer().write_all(bytes)?;
        self.flush(&mut connection)
    }

    fn flush(&self, connection: &mut ClientConnection) -> io::Result<()> {
        while connection.wants_write() {
            connection.write_tls(&mut &self.socket)?;
        }
        Ok(())
    }

    /// What was encrypted and is here already, at the end of `into`. Whether
    /// the other end is done.
    fn decrypted(&self, connection: &mut ClientConnection, into: &mut Vec<u8>) -> io::Result<bool> {
        let news = connection.process_new_packets().map_err(io::Error::other)?;
        let before = into.len();
        into.resize(before + news.plaintext_bytes_to_read(), 0);
        connection.reader().read_exact(&mut into[before..])?;
        self.flush(connection)?;
        Ok(news.peer_has_closed())
    }

    /// Waits for more, and puts it at the end of `into`. One thread only.
    ///
    /// # Errors
    /// [`ErrorKind::UnexpectedEof`] at the end of the connection.
    pub(super) fn read(&self, into: &mut Vec<u8>) -> io::Result<()> {
        let end = || io::Error::new(ErrorKind::UnexpectedEof, "it hung up");
        let before = into.len();
        if let Some(tls) = &self.tls {
            // What came with the end of the handshake.
            let over = self.decrypted(&mut lock(tls), into)?;
            if into.len() > before {
                return Ok(());
            }
            if over {
                return Err(end());
            }
        }
        let mut bytes = [0; 4096];
        // Not under the lock: this waits.
        let count = (&self.socket).read(&mut bytes)?;
        if count == 0 {
            return Err(end());
        }
        let mut rest = &bytes[..count];
        let Some(tls) = &self.tls else {
            into.extend_from_slice(rest);
            return Ok(());
        };
        while !rest.is_empty() {
            let mut connection = lock(tls);
            if connection.read_tls(&mut rest)? == 0 {
                return Err(end());
            }
            if self.decrypted(&mut connection, into)? && into.len() == before {
                return Err(end());
            }
        }
        Ok(())
    }
}
