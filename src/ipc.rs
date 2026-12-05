//! Minimal single-instance IPC over a per-user Unix socket.
//!
//! The first invocation creates `$XDG_RUNTIME_DIR/osd/osd.sock` (directory
//! 0700, socket 0600) and becomes the OSD server. Later invocations connect,
//! send one length-prefixed update, and wait for a one-byte acknowledgement.
//! The acknowledgement is important: if an OSD is in the middle of exiting,
//! the client knows the update was not accepted and can start a fresh instance
//! instead of silently losing the notification.
//!
//! Stale sockets are detected by attempting a connection; a running server is
//! never unlinked. Binding and stale cleanup are serialized with `flock(2)` on
//! a sibling lock file. Peer credentials (`SO_PEERCRED`) are checked in
//! addition to filesystem permissions.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use log::{info, warn};
use thiserror::Error;

use crate::keyboard_layout::{Content as KeyboardContent, MAX_ACRONYM_CHARS, MAX_FULL_NAME_CHARS};
use crate::level::{LevelContent, LevelError, LevelKind, MuteState};
use crate::renderer::content::Content;

const MAGIC: &[u8; 4] = b"OSD1";
const VERSION: u8 = 1;
const KIND_KEYBOARD_LAYOUT: u8 = 1;
const KIND_LEVEL: u8 = 2;
const HEADER_LEN: usize = 10;
const MAX_MESSAGE: usize = 1024;
const ACK_OK: u8 = 1;
const MAX_SOCKET_PATH: usize = 100;

// ---------------------------------------------------------------------------
// Message framing
// ---------------------------------------------------------------------------

#[derive(Debug, Error, PartialEq, Eq)]
pub enum MessageError {
    #[error("message is too short")]
    TooShort,
    #[error("invalid message magic")]
    BadMagic,
    #[error("unsupported message version {0}")]
    UnsupportedVersion(u8),
    #[error("unknown message kind {0}")]
    UnknownKind(u8),
    #[error("message exceeds {MAX_MESSAGE} bytes")]
    TooLarge,
    #[error("invalid field length")]
    BadLength,
    #[error("message is not valid UTF-8")]
    InvalidUtf8,
    #[error(transparent)]
    InvalidContent(#[from] crate::keyboard_layout::ContentError),
    #[error(transparent)]
    InvalidLevel(#[from] LevelError),
}

/// Encode a keyboard-layout or level update.
pub fn encode(content: &Content) -> Result<Vec<u8>, MessageError> {
    if let Some(kb) = content.as_keyboard() {
        encode_keyboard(kb)
    } else if let Some(level) = content.as_level() {
        encode_level(level)
    } else {
        unreachable!("unsupported content type: {}", content.type_name())
    }
}

fn encode_keyboard(content: &KeyboardContent) -> Result<Vec<u8>, MessageError> {
    content.validate()?;
    let acronym = content.acronym.as_bytes();
    let full_name = content.full_name.as_bytes();
    if acronym.is_empty() || full_name.is_empty() {
        return Err(MessageError::BadLength);
    }
    if acronym.len() > u16::MAX as usize || full_name.len() > u16::MAX as usize {
        return Err(MessageError::TooLarge);
    }
    let total = HEADER_LEN + acronym.len() + full_name.len();
    if total > MAX_MESSAGE {
        return Err(MessageError::TooLarge);
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(KIND_KEYBOARD_LAYOUT);
    out.extend_from_slice(&(acronym.len() as u16).to_le_bytes());
    out.extend_from_slice(&(full_name.len() as u16).to_le_bytes());
    out.extend_from_slice(acronym);
    out.extend_from_slice(full_name);
    Ok(out)
}

fn encode_level(content: &LevelContent) -> Result<Vec<u8>, MessageError> {
    content.validate()?;
    // Level payload reuses the two length slots: byte 6 = kind, byte 7 = percent,
    // byte 8 = mute code, byte 9 reserved (zero). Total message is HEADER_LEN.
    //
    // Using the previously reserved byte keeps version 1 compatible: old
    // unmuted messages decode identically, and old decoders reject a muted
    // message deterministically instead of reinterpreting it.
    let mut out = Vec::with_capacity(HEADER_LEN);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(KIND_LEVEL);
    out.push(content.kind.code());
    out.push(content.percent);
    out.push(content.mute.code());
    out.push(0);
    Ok(out)
}

/// Decode and validate a keyboard-layout or level update.
pub fn decode(data: &[u8]) -> Result<Content, MessageError> {
    if data.len() < HEADER_LEN {
        return Err(MessageError::TooShort);
    }
    if &data[0..4] != MAGIC {
        return Err(MessageError::BadMagic);
    }
    if data[4] != VERSION {
        return Err(MessageError::UnsupportedVersion(data[4]));
    }
    match data[5] {
        KIND_KEYBOARD_LAYOUT => decode_keyboard(data).map(Content::Keyboard),
        KIND_LEVEL => decode_level(data).map(Content::Level),
        other => Err(MessageError::UnknownKind(other)),
    }
}

fn decode_keyboard(data: &[u8]) -> Result<KeyboardContent, MessageError> {
    let acronym_len = u16::from_le_bytes([data[6], data[7]]) as usize;
    let name_len = u16::from_le_bytes([data[8], data[9]]) as usize;
    if acronym_len == 0 || name_len == 0 {
        return Err(MessageError::BadLength);
    }
    let total = HEADER_LEN + acronym_len + name_len;
    if total > MAX_MESSAGE {
        return Err(MessageError::TooLarge);
    }
    if data.len() != total {
        return Err(MessageError::BadLength);
    }
    let acronym_end = HEADER_LEN + acronym_len;
    let acronym = std::str::from_utf8(&data[HEADER_LEN..acronym_end])
        .map_err(|_| MessageError::InvalidUtf8)?
        .to_owned();
    let full_name = std::str::from_utf8(&data[acronym_end..])
        .map_err(|_| MessageError::InvalidUtf8)?
        .to_owned();
    if acronym.chars().count() > MAX_ACRONYM_CHARS
        || full_name.chars().count() > MAX_FULL_NAME_CHARS
    {
        return Err(MessageError::TooLarge);
    }
    let content = KeyboardContent { acronym, full_name };
    content.validate()?;
    Ok(content)
}

fn decode_level(data: &[u8]) -> Result<LevelContent, MessageError> {
    // A level message is exactly HEADER_LEN bytes. Byte 8 is the mute code;
    // byte 9 remains reserved and must stay zero.
    if data.len() != HEADER_LEN {
        return Err(MessageError::BadLength);
    }
    if data[9] != 0 {
        return Err(MessageError::BadLength);
    }
    let kind = LevelKind::from_code(data[6])?;
    let mute = MuteState::from_code(data[8])?;
    let content = LevelContent::new(kind, data[7]).with_mute(mute);
    content.validate()?;
    Ok(content)
}

// ---------------------------------------------------------------------------
// Paths and locking
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct SocketPaths {
    pub dir: PathBuf,
    pub socket: PathBuf,
    pub lock: PathBuf,
}

impl SocketPaths {
    pub fn from_runtime_dir(runtime_dir: &Path) -> Self {
        let dir = runtime_dir.join("osd");
        Self {
            socket: dir.join("osd.sock"),
            lock: dir.join("osd.lock"),
            dir,
        }
    }

    pub fn from_env() -> Result<Self, IpcError> {
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .ok_or(IpcError::NoRuntimeDir)?;
        Ok(Self::from_runtime_dir(Path::new(&runtime_dir)))
    }

    fn ensure_dir(&self) -> Result<(), IpcError> {
        if self.socket.as_os_str().len() > MAX_SOCKET_PATH {
            return Err(IpcError::PathTooLong);
        }
        fs::create_dir_all(&self.dir)?;
        let meta = fs::symlink_metadata(&self.dir)?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(IpcError::NotADirectory(self.dir.clone()));
        }
        let mode = meta.permissions().mode() & 0o777;
        if mode != 0o700 {
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    /// Remove a stale socket. Refuses to delete anything that is not a socket.
    fn remove_stale_socket(&self) -> Result<(), IpcError> {
        match fs::symlink_metadata(&self.socket) {
            Ok(meta) => {
                if meta.file_type().is_socket() {
                    fs::remove_file(&self.socket)?;
                    Ok(())
                } else {
                    Err(IpcError::NotASocket(self.socket.clone()))
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(IpcError::Io(err)),
        }
    }
}

struct FileLock {
    _file: fs::File,
}

impl FileLock {
    fn acquire(path: &Path) -> Result<Self, IpcError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .open(path)?;
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if rc == 0 {
                return Ok(Self { _file: file });
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(IpcError::Io(err));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Client and server
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("XDG_RUNTIME_DIR is not set")]
    NoRuntimeDir,
    #[error("OSD socket path is too long")]
    PathTooLong,
    #[error("{} exists but is not a directory", .0.display())]
    NotADirectory(PathBuf),
    #[error("refusing to replace non-socket file {}", .0.display())]
    NotASocket(PathBuf),
    #[error("the running OSD did not acknowledge the update")]
    Unconfirmed,
    #[error("IPC I/O error: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Message(#[from] MessageError),
}

#[derive(Debug)]
pub enum Delivery {
    Sent,
    Server(Server),
}

#[derive(Debug)]
pub struct Server {
    listener: UnixListener,
    paths: SocketPaths,
}

impl Server {
    pub fn listener(&self) -> &UnixListener {
        &self.listener
    }

    /// Accept and validate up to `max` queued updates, acknowledging each.
    /// Returns the updates in arrival order; the caller normally applies the
    /// last one.
    pub fn accept_updates(&self, max: usize) -> Vec<Content> {
        let mut updates = Vec::new();
        for _ in 0..max {
            match self.listener.accept() {
                Ok((mut stream, _addr)) => {
                    if !peer_is_current_user(&stream) {
                        warn!("rejected IPC connection from another user");
                        continue;
                    }
                    match read_message(&mut stream) {
                        Ok(content) => {
                            let _ = stream.set_write_timeout(Some(Duration::from_millis(100)));
                            if stream.write_all(&[ACK_OK]).is_err() {
                                warn!("failed to acknowledge IPC update");
                            }
                            updates.push(content);
                        }
                        Err(err) => warn!("rejected malformed IPC update: {err}"),
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    warn!("IPC accept failed: {err}");
                    break;
                }
            }
        }
        updates
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Unlink while holding the bind lock, so a concurrent instance cannot
        // bind the path and then lose it to our cleanup.
        if let Ok(_lock) = FileLock::acquire(&self.paths.lock) {
            let _ = fs::remove_file(&self.paths.socket);
        }
    }
}

/// Send `content` to a running OSD, or start a new server.
///
/// The returned server owns the socket and removes it on drop. Only one
/// process can successfully create the server; concurrent callers either send
/// to it or observe the new server during the locked re-check.
pub fn deliver(content: &Content, paths: &SocketPaths) -> Result<Delivery, IpcError> {
    let message = encode(content)?;

    // Try an already-running server first. If the server is alive but slow to
    // acknowledge, retry once: updates are idempotent, so a duplicate send is
    // safe, but unlinking a live socket is not.
    match try_send(&paths.socket, &message) {
        Ok(()) => return Ok(Delivery::Sent),
        Err(SendError::NotRunning) => {}
        Err(SendError::Failed(err)) => {
            warn!("running OSD did not acknowledge update: {err}");
            std::thread::sleep(Duration::from_millis(20));
            match try_send(&paths.socket, &message) {
                Ok(()) => return Ok(Delivery::Sent),
                Err(SendError::NotRunning) => {}
                Err(SendError::Failed(err)) => return Err(err),
            }
        }
    }

    paths.ensure_dir()?;
    let _lock = FileLock::acquire(&paths.lock)?;

    // Somebody may have become the server while we waited for the lock.
    match try_send(&paths.socket, &message) {
        Ok(()) => return Ok(Delivery::Sent),
        Err(SendError::Failed(err)) => return Err(err),
        Err(SendError::NotRunning) => {}
    }

    paths.remove_stale_socket()?;
    let listener = UnixListener::bind(&paths.socket)?;
    fs::set_permissions(&paths.socket, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    info!("became OSD server at {}", paths.socket.display());
    Ok(Delivery::Server(Server {
        listener,
        paths: paths.clone(),
    }))
}

enum SendError {
    NotRunning,
    Failed(IpcError),
}

fn try_send(socket: &Path, message: &[u8]) -> Result<(), SendError> {
    let mut stream = UnixStream::connect(socket).map_err(|_| SendError::NotRunning)?;
    stream
        .set_write_timeout(Some(Duration::from_millis(250)))
        .map_err(|err| SendError::Failed(err.into()))?;
    stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .map_err(|err| SendError::Failed(err.into()))?;
    stream
        .write_all(message)
        .map_err(|err| SendError::Failed(err.into()))?;
    let mut ack = [0u8; 1];
    stream
        .read_exact(&mut ack)
        .map_err(|err| SendError::Failed(err.into()))?;
    if ack[0] == ACK_OK {
        Ok(())
    } else {
        Err(SendError::Failed(IpcError::Unconfirmed))
    }
}

fn read_message(stream: &mut UnixStream) -> Result<Content, MessageError> {
    stream
        .set_read_timeout(Some(Duration::from_millis(150)))
        .map_err(|_| MessageError::TooShort)?;
    let mut header = [0u8; HEADER_LEN];
    stream
        .read_exact(&mut header)
        .map_err(|_| MessageError::TooShort)?;
    // Validate magic/version/kind before trusting the length slots, since a
    // level message reuses those slots for kind+percent rather than lengths.
    if &header[0..4] != MAGIC {
        return Err(MessageError::BadMagic);
    }
    if header[4] != VERSION {
        return Err(MessageError::UnsupportedVersion(header[4]));
    }
    let total = match header[5] {
        KIND_KEYBOARD_LAYOUT => {
            let acronym_len = u16::from_le_bytes([header[6], header[7]]) as usize;
            let name_len = u16::from_le_bytes([header[8], header[9]]) as usize;
            HEADER_LEN
                .checked_add(acronym_len)
                .and_then(|n| n.checked_add(name_len))
                .ok_or(MessageError::BadLength)?
        }
        KIND_LEVEL => HEADER_LEN,
        other => return Err(MessageError::UnknownKind(other)),
    };
    if total > MAX_MESSAGE {
        return Err(MessageError::TooLarge);
    }
    let mut data = vec![0u8; total];
    data[..HEADER_LEN].copy_from_slice(&header);
    stream
        .read_exact(&mut data[HEADER_LEN..])
        .map_err(|_| MessageError::TooShort)?;
    decode(&data)
}

fn peer_is_current_user(stream: &UnixStream) -> bool {
    matches!(peer_uid(stream.as_raw_fd()), Ok(uid) if uid == unsafe { libc::geteuid() })
}

fn peer_uid(fd: RawFd) -> Result<u32, io::Error> {
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(cred.uid)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    fn temp_base() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "osd-ipc-test-{}-{}-{n}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn content(acronym: &str, name: &str) -> Content {
        Content::Keyboard(KeyboardContent::new(acronym, name).unwrap())
    }

    fn level(kind: LevelKind, percent: u8) -> Content {
        Content::Level(LevelContent::new(kind, percent))
    }

    fn level_with_mute(kind: LevelKind, percent: u8, mute: MuteState) -> Content {
        Content::Level(LevelContent::new(kind, percent).with_mute(mute))
    }

    #[test]
    fn message_roundtrip_with_unicode() {
        let c = content("BR", "Português (Brasil)");
        let bytes = encode(&c).unwrap();
        assert_eq!(decode(&bytes).unwrap(), c);
    }

    #[test]
    fn message_has_header_and_limits() {
        let c = content("US", "English (US)");
        let bytes = encode(&c).unwrap();
        assert_eq!(&bytes[0..4], MAGIC);
        assert_eq!(bytes[4], VERSION);
        assert_eq!(bytes[5], KIND_KEYBOARD_LAYOUT);
        assert_eq!(bytes.len(), HEADER_LEN + 2 + 12);
    }

    #[test]
    fn level_roundtrips_for_both_kinds() {
        for kind in [LevelKind::Volume, LevelKind::Brightness] {
            for percent in [0, 1, 40, 73, 100] {
                let c = level(kind, percent);
                let bytes = encode(&c).unwrap();
                assert_eq!(bytes.len(), HEADER_LEN);
                assert_eq!(bytes[5], KIND_LEVEL);
                assert_eq!(decode(&bytes).unwrap(), c);
            }
        }
    }

    #[test]
    fn level_clamps_over_100_on_decode() {
        // A raw 200 in the percent slot decodes clamped to 100.
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.push(KIND_LEVEL);
        data.push(LevelKind::Volume.code());
        data.push(200);
        data.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(decode(&data).unwrap(), level(LevelKind::Volume, 100));
    }

    #[test]
    fn rejects_malformed_level_messages() {
        // Unknown kind code.
        let mut bad = Vec::new();
        bad.extend_from_slice(MAGIC);
        bad.push(VERSION);
        bad.push(KIND_LEVEL);
        bad.push(9);
        bad.push(50);
        bad.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(
            decode(&bad).unwrap_err(),
            MessageError::InvalidLevel(LevelError::UnknownKind(9))
        );

        // Non-zero final reserved byte (byte 9). Byte 8 is now the mute flag.
        let mut bad = Vec::new();
        bad.extend_from_slice(MAGIC);
        bad.push(VERSION);
        bad.push(KIND_LEVEL);
        bad.push(LevelKind::Volume.code());
        bad.push(50);
        bad.push(MuteState::Unmuted.code());
        bad.push(1);
        assert_eq!(decode(&bad).unwrap_err(), MessageError::BadLength);

        // Trailing byte on an otherwise valid level message.
        let c = level(LevelKind::Brightness, 40);
        let mut trailing = encode(&c).unwrap();
        trailing.push(0);
        assert_eq!(decode(&trailing).unwrap_err(), MessageError::BadLength);
    }

    // ------------------------------------------------------------------
    // Phase 3: mute transport through the reserved level byte
    // ------------------------------------------------------------------

    #[test]
    fn c01_unmuted_volume_round_trips_with_zero_mute_byte() {
        let content = level(LevelKind::Volume, 40);
        let bytes = encode(&content).unwrap();
        assert_eq!(bytes.len(), HEADER_LEN);
        assert_eq!(bytes[8], MuteState::Unmuted.code());
        assert_eq!(decode(&bytes).unwrap(), content);
    }

    #[test]
    fn c02_muted_volume_round_trips_with_one_mute_byte() {
        let content = level_with_mute(LevelKind::Volume, 40, MuteState::Muted);
        let bytes = encode(&content).unwrap();
        assert_eq!(bytes.len(), HEADER_LEN);
        assert_eq!(bytes[8], MuteState::Muted.code());
        assert_eq!(decode(&bytes).unwrap(), content);
    }

    #[test]
    fn c03_zero_volume_mute_states_decode_distinctly() {
        let unmuted = level_with_mute(LevelKind::Volume, 0, MuteState::Unmuted);
        let muted = level_with_mute(LevelKind::Volume, 0, MuteState::Muted);
        assert_ne!(unmuted, muted);
        assert_eq!(decode(&encode(&unmuted).unwrap()).unwrap(), unmuted);
        assert_eq!(decode(&encode(&muted).unwrap()).unwrap(), muted);
    }

    #[test]
    fn c04_nonzero_muted_volume_round_trips() {
        let content = level_with_mute(LevelKind::Volume, 73, MuteState::Muted);
        assert_eq!(decode(&encode(&content).unwrap()).unwrap(), content);
    }

    #[test]
    fn c05_brightness_round_trips_as_unmuted() {
        let content = level(LevelKind::Brightness, 40);
        let bytes = encode(&content).unwrap();
        assert_eq!(bytes[8], MuteState::Unmuted.code());
        assert_eq!(decode(&bytes).unwrap(), content);
    }

    #[test]
    fn c06_brightness_with_the_mute_bit_is_rejected() {
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.push(KIND_LEVEL);
        data.push(LevelKind::Brightness.code());
        data.push(40);
        data.push(MuteState::Muted.code());
        data.push(0);
        assert_eq!(
            decode(&data).unwrap_err(),
            MessageError::InvalidLevel(LevelError::MuteNotSupported)
        );
    }

    #[test]
    fn c07_invalid_mute_codes_are_rejected() {
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.push(KIND_LEVEL);
        data.push(LevelKind::Volume.code());
        data.push(50);
        data.push(2);
        data.push(0);
        assert_eq!(
            decode(&data).unwrap_err(),
            MessageError::InvalidLevel(LevelError::UnknownMute(2))
        );
    }

    #[test]
    fn c08_final_reserved_byte_must_be_zero() {
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.push(KIND_LEVEL);
        data.push(LevelKind::Volume.code());
        data.push(50);
        data.push(MuteState::Unmuted.code());
        data.push(1);
        assert_eq!(decode(&data).unwrap_err(), MessageError::BadLength);
    }

    #[test]
    fn c09_legacy_unmuted_message_decodes_unchanged() {
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.push(KIND_LEVEL);
        data.push(LevelKind::Volume.code());
        data.push(55);
        data.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(
            decode(&data).unwrap(),
            level_with_mute(LevelKind::Volume, 55, MuteState::Unmuted)
        );
    }

    #[test]
    fn c10_level_messages_keep_their_length() {
        for content in [
            level(LevelKind::Volume, 0),
            level_with_mute(LevelKind::Volume, 0, MuteState::Muted),
            level(LevelKind::Brightness, 100),
        ] {
            assert_eq!(encode(&content).unwrap().len(), HEADER_LEN);
        }
    }

    #[test]
    fn c11_clamping_preserves_the_mute_state() {
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.push(KIND_LEVEL);
        data.push(LevelKind::Volume.code());
        data.push(200);
        data.push(MuteState::Muted.code());
        data.push(0);
        assert_eq!(
            decode(&data).unwrap(),
            level_with_mute(LevelKind::Volume, 100, MuteState::Muted)
        );
    }

    #[test]
    fn c12_delivery_transports_mute_to_the_server() {
        let base = temp_base();
        let paths = SocketPaths::from_runtime_dir(&base);
        let server = match deliver(&level(LevelKind::Volume, 42), &paths).unwrap() {
            Delivery::Server(server) => server,
            Delivery::Sent => panic!("expected to become server"),
        };

        let client_paths = paths.clone();
        let muted = level_with_mute(LevelKind::Volume, 42, MuteState::Muted);
        let handle = std::thread::spawn(move || {
            deliver(&muted, &client_paths).map(|d| matches!(d, Delivery::Sent))
        });

        let mut received = Vec::new();
        for _ in 0..100 {
            received.extend(server.accept_updates(4));
            if !received.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(handle.join().unwrap().unwrap());
        assert_eq!(
            received.last(),
            Some(&level_with_mute(LevelKind::Volume, 42, MuteState::Muted))
        );

        drop(server);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn c13_percent_boundaries_round_trip_with_both_mute_states() {
        for percent in [0, 1, 100] {
            for mute in [MuteState::Unmuted, MuteState::Muted] {
                let content = level_with_mute(LevelKind::Volume, percent, mute);
                assert_eq!(decode(&encode(&content).unwrap()).unwrap(), content);
            }
        }
    }

    #[test]
    fn c14_unknown_message_kind_is_still_rejected() {
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.push(9);
        data.extend_from_slice(&[0; HEADER_LEN - 6]);
        assert_eq!(decode(&data).unwrap_err(), MessageError::UnknownKind(9));
    }

    #[test]
    fn level_delivery_reaches_running_server() {
        let base = temp_base();
        let paths = SocketPaths::from_runtime_dir(&base);
        let server = match deliver(&level(LevelKind::Volume, 42), &paths).unwrap() {
            Delivery::Server(server) => server,
            Delivery::Sent => panic!("expected to become server"),
        };

        let client_paths = paths.clone();
        let handle = std::thread::spawn(move || {
            deliver(&level(LevelKind::Brightness, 88), &client_paths)
                .map(|d| matches!(d, Delivery::Sent))
        });

        let mut received = Vec::new();
        for _ in 0..100 {
            received.extend(server.accept_updates(4));
            if !received.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(handle.join().unwrap().unwrap());
        assert_eq!(received.last(), Some(&level(LevelKind::Brightness, 88)));

        drop(server);
        assert!(!paths.socket.exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn rejects_malformed_messages() {
        let c = content("BR", "Brasil");
        let valid = encode(&c).unwrap();

        assert_eq!(decode(&[]).unwrap_err(), MessageError::TooShort);
        assert_eq!(
            decode(&valid[..valid.len() - 1]).unwrap_err(),
            MessageError::BadLength
        );

        let mut bad = valid.clone();
        bad[0] = b'X';
        assert_eq!(decode(&bad).unwrap_err(), MessageError::BadMagic);

        let mut bad = valid.clone();
        bad[4] = 9;
        assert_eq!(
            decode(&bad).unwrap_err(),
            MessageError::UnsupportedVersion(9)
        );

        let mut bad = valid.clone();
        bad[5] = 9;
        assert_eq!(decode(&bad).unwrap_err(), MessageError::UnknownKind(9));

        let mut trailing = valid.clone();
        trailing.push(0);
        assert_eq!(decode(&trailing).unwrap_err(), MessageError::BadLength);
    }

    #[test]
    fn rejects_oversized_declared_lengths() {
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.push(KIND_KEYBOARD_LAYOUT);
        data.extend_from_slice(&u16::MAX.to_le_bytes());
        data.extend_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(decode(&data).unwrap_err(), MessageError::TooLarge);
    }

    #[test]
    fn rejects_invalid_utf8() {
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.push(KIND_KEYBOARD_LAYOUT);
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.push(0xff);
        data.push(b'x');
        assert_eq!(decode(&data).unwrap_err(), MessageError::InvalidUtf8);
    }

    #[test]
    fn rejects_zero_length_fields() {
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.push(KIND_KEYBOARD_LAYOUT);
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.push(b'x');
        assert_eq!(decode(&data).unwrap_err(), MessageError::BadLength);
    }

    #[test]
    fn second_delivery_reaches_running_server() {
        let base = temp_base();
        let paths = SocketPaths::from_runtime_dir(&base);
        let server = match deliver(&content("BR", "Português (Brasil)"), &paths).unwrap() {
            Delivery::Server(server) => server,
            Delivery::Sent => panic!("expected to become server"),
        };

        let client_paths = paths.clone();
        let handle = std::thread::spawn(move || {
            deliver(&content("US", "English (US)"), &client_paths)
                .map(|d| matches!(d, Delivery::Sent))
        });

        let mut received = Vec::new();
        for _ in 0..100 {
            received.extend(server.accept_updates(4));
            if !received.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(handle.join().unwrap().unwrap());
        assert_eq!(received.last(), Some(&content("US", "English (US)")));

        drop(server);
        assert!(!paths.socket.exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn creates_secure_permissions() {
        let base = temp_base();
        let paths = SocketPaths::from_runtime_dir(&base);
        let server = match deliver(&content("BR", "Brasil"), &paths).unwrap() {
            Delivery::Server(server) => server,
            _ => panic!("expected server"),
        };
        let dir_mode = fs::metadata(&paths.dir).unwrap().permissions().mode() & 0o777;
        let sock_mode = fs::metadata(&paths.socket).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(sock_mode, 0o600);
        drop(server);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn removes_stale_socket() {
        let base = temp_base();
        let paths = SocketPaths::from_runtime_dir(&base);
        fs::create_dir_all(&paths.dir).unwrap();
        // Bind then drop the listener without unlinking, as a crash would.
        let listener = UnixListener::bind(&paths.socket).unwrap();
        drop(listener);
        assert!(paths.socket.exists());

        let server = match deliver(&content("BR", "Brasil"), &paths).unwrap() {
            Delivery::Server(server) => server,
            _ => panic!("expected server"),
        };
        assert!(paths.socket.exists());
        drop(server);
        assert!(!paths.socket.exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn refuses_to_delete_regular_file_at_socket_path() {
        let base = temp_base();
        let paths = SocketPaths::from_runtime_dir(&base);
        fs::create_dir_all(&paths.dir).unwrap();
        fs::write(&paths.socket, b"not a socket").unwrap();
        assert!(matches!(
            deliver(&content("BR", "Brasil"), &paths),
            Err(IpcError::NotASocket(_))
        ));
        assert!(paths.socket.exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn socket_path_too_long_is_rejected() {
        let base = temp_base().join("x".repeat(120));
        let paths = SocketPaths::from_runtime_dir(&base);
        assert!(matches!(
            deliver(&content("BR", "Brasil"), &paths),
            Err(IpcError::PathTooLong)
        ));
        fs::remove_dir_all(base.parent().unwrap()).ok();
    }

    #[test]
    fn peer_uid_is_reported() {
        let base = temp_base();
        let paths = SocketPaths::from_runtime_dir(&base);
        let server = match deliver(&content("BR", "Brasil"), &paths).unwrap() {
            Delivery::Server(server) => server,
            _ => panic!("expected server"),
        };
        let client = UnixStream::connect(&paths.socket).unwrap();
        assert_eq!(peer_uid(client.as_raw_fd()).unwrap(), unsafe {
            libc::geteuid()
        });
        drop(client);
        drop(server);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn concurrent_deliveries_create_one_server() {
        let base = temp_base();
        let paths = Arc::new(SocketPaths::from_runtime_dir(&base));
        let slot: Arc<std::sync::Mutex<Option<Server>>> = Arc::new(std::sync::Mutex::new(None));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let acceptor = {
            let slot = Arc::clone(&slot);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Some(server) = slot.lock().unwrap().as_ref() {
                        server.accept_updates(8);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        };

        let mut handles = Vec::new();
        for i in 0..8 {
            let paths = Arc::clone(&paths);
            let slot = Arc::clone(&slot);
            handles.push(std::thread::spawn(move || {
                let c = content("BR", &format!("Brasil {i}"));
                match deliver(&c, &paths).unwrap() {
                    Delivery::Sent => true,
                    Delivery::Server(server) => {
                        *slot.lock().unwrap() = Some(server);
                        false
                    }
                }
            }));
        }
        let results: Vec<bool> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|sent| **sent).count(), 7);

        stop.store(true, Ordering::Relaxed);
        acceptor.join().unwrap();

        // Exactly one server was created and it owns the socket.
        let server = slot.lock().unwrap().take().expect("one server");
        assert!(paths.socket.exists());
        drop(server);
        assert!(!paths.socket.exists());
        fs::remove_dir_all(base).unwrap();
    }
}
