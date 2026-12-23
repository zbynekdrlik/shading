//! The program's end of the socket. Threads, not tokio: the card's calls block.

use std::io::{ErrorKind, Read, Result, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::message::{Ask, Message};

/// How long the service may leave a message lying before its connection is closed. It takes each one
/// at once; one that does not is stopped or dead.
const TAKEN_WITHIN: Duration = Duration::from_secs(2);

/// The socket. One service at a time: another one waits until the first has gone.
#[derive(Debug)]
pub struct Server {
    listener: UnixListener,
    socket: PathBuf,
}

impl Server {
    /// Listens at `socket`, open for this program's user and group. A socket nobody listens on any
    /// more is replaced; a living program's is not ([`ErrorKind::AddrInUse`]).
    pub fn bind(socket: &Path) -> Result<Self> {
        match UnixStream::connect(socket) {
            Ok(_) => return Err(ErrorKind::AddrInUse.into()),
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => std::fs::remove_file(socket)?,
            // not there yet, or not to be reached: the bind says which
            Err(_) => {}
        }
        let listener = UnixListener::bind(socket)?;
        std::fs::set_permissions(socket, PermissionsExt::from_mode(0o660))?;
        Ok(Self {
            listener,
            socket: socket.to_path_buf(),
        })
    }

    /// Waits for the service.
    pub fn accept(&self) -> Result<Client> {
        let (stream, _) = self.listener.accept()?;
        Client::new(stream)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // the next program replaces one that stays, so a failure costs nothing
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// The connected service. Clones are the same connection, for the threads that send.
#[derive(Debug, Clone)]
pub struct Client(Arc<Connection>);

#[derive(Debug)]
struct Connection {
    stream: UnixStream,
    /// Held for a whole message.
    sending: Mutex<()>,
    asked_key: AtomicBool,
    gone: AtomicBool,
}

impl Client {
    fn new(stream: UnixStream) -> Result<Self> {
        stream.set_write_timeout(Some(TAKEN_WITHIN))?;
        let from = stream.try_clone()?;
        let connection = Arc::new(Connection {
            stream,
            sending: Mutex::new(()),
            asked_key: AtomicBool::new(false),
            gone: AtomicBool::new(false),
        });
        let theirs = Arc::downgrade(&connection);
        std::thread::Builder::new()
            .name("asks".into())
            .spawn(move || {
                let mut from = from;
                let mut byte = [0];
                loop {
                    let read = from.read(&mut byte);
                    let Some(connection) = theirs.upgrade() else {
                        return;
                    };
                    match read {
                        Ok(1) if Ask::decode(&byte) == Ok(Ask::Key) => {
                            connection.asked_key.store(true, Ordering::Release);
                        }
                        Err(e) if e.kind() == ErrorKind::Interrupted => {}
                        // the end, an error, or a service that speaks something else
                        _ => return connection.close(),
                    }
                }
            })?;
        Ok(Self(connection))
    }

    /// Whether a key picture is wanted, and forgets it. Ask only when one can be made now.
    pub fn take_key_wish(&self) -> bool {
        self.0.asked_key.swap(false, Ordering::AcqRel)
    }

    /// Whether the service has gone. Never becomes `false` again.
    pub fn gone(&self) -> bool {
        self.0.gone.load(Ordering::Acquire)
    }

    /// Sends one message. When it cannot be sent whole, the connection is over ([`Client::gone`]).
    pub fn send(&self, message: &Message<'_>) {
        let body = message.encode();
        let _whole = self
            .0
            .sending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.gone() {
            return;
        }
        let mut to = &self.0.stream;
        let sent = u32::try_from(body.len())
            .map_err(|_| ErrorKind::InvalidInput.into())
            .and_then(|length| to.write_all(&length.to_le_bytes()))
            .and_then(|()| to.write_all(&body));
        if sent.is_err() {
            self.0.close();
        }
    }
}

impl Connection {
    fn close(&self) {
        self.gone.store(true, Ordering::Release);
        // already closed by the other side is as good
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // ends the thread that reads
        self.close();
    }
}
