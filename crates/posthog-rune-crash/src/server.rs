use crate::{CONTEXT, Context, HELPER_ARG, Launch, Report, dump};
use minidumper::{LoopAction, MinidumpBinary, ServerHandler};
use std::fs::File;
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};
use uuid::Uuid;

struct ServerState {
    context: Mutex<Context>,
    connected: Arc<AtomicBool>,
    received: Mutex<Option<SystemTime>>,
    result: mpsc::SyncSender<Crash>,
}

struct Crash {
    context: Context,
    timestamp_ms: i64,
    binary: Option<MinidumpBinary>,
}

impl ServerHandler for ServerState {
    fn create_minidump_file(&self) -> io::Result<(File, PathBuf)> {
        *self.received.lock().unwrap() = Some(SystemTime::now());
        // Unlinked on Unix, delete-on-close on Windows. The path field
        // is only echoed back by minidumper and is intentionally unused.
        match tempfile::tempfile() {
            Ok(file) => Ok((file, PathBuf::new())),
            Err(err) => {
                self.record(None);
                Err(err)
            }
        }
    }

    fn on_minidump_created(&self, result: Result<MinidumpBinary, minidumper::Error>) -> LoopAction {
        self.record(result.ok());
        // The crashed process is waiting for the helper's acknowledgement.
        // Let it terminate before doing potentially slow stack analysis.
        LoopAction::Exit
    }

    fn on_message(&self, kind: u32, buffer: Vec<u8>) {
        if kind == CONTEXT
            && let Ok(context) = serde_json::from_slice(&buffer)
        {
            *self.context.lock().unwrap() = context;
        }
    }

    fn on_client_connected(&self, count: usize) -> LoopAction {
        self.connected.store(true, Ordering::Release);
        if count == 1 {
            LoopAction::Continue
        } else {
            LoopAction::Exit
        }
    }

    fn on_client_disconnected(&self, _: usize) -> LoopAction {
        LoopAction::Exit
    }
}

impl ServerState {
    fn record(&self, binary: Option<MinidumpBinary>) {
        let received = self
            .received
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(SystemTime::now);
        let _ = self.result.try_send(Crash {
            context: self.context.lock().unwrap().clone(),
            timestamp_ms: received
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64,
            binary,
        });
    }
}

fn writer_file(directory: &Path) -> io::Result<File> {
    let path = directory.join(".writer");
    if path.is_symlink() {
        return Err(io::Error::other("invalid crash writer lock"));
    }
    File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

/// On a fast restart the old helper may still be finishing its analysis.
/// Call while holding the app's exclusive namespace lock, before starting
/// another helper, reading reports or purging them on consent withdrawal.
pub fn wait_for_writer(directory: &Path) -> io::Result<()> {
    let file = writer_file(directory)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(err) => return Err(io::Error::other(err)),
        }
    }
}

#[cfg(unix)]
fn run(handler: ServerState) -> io::Result<()> {
    use minidumper::{Server, SocketName};
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    // Keep sun_path short, even under a long macOS TMPDIR.
    let socket_dir = tempfile::Builder::new()
        .prefix("rune-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let socket = socket_dir.path().join("s");
    let address = socket
        .to_str()
        .ok_or_else(|| io::Error::other("invalid socket path"))?;
    let mut server = Server::with_name(SocketName::path(address)).map_err(io::Error::other)?;
    let stop = Arc::new(AtomicBool::new(false));
    let connected = handler.connected.clone();
    // An app that dies before connecting will never send a disconnect.
    let watchdog = stop.clone();
    std::thread::Builder::new()
        .name("posthog-crash-start".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(8));
            if !connected.load(Ordering::Acquire) {
                watchdog.store(true, Ordering::Release);
            }
        })?;
    writeln!(io::stdout(), "{}", socket.display())?;
    io::stdout().flush()?;
    server
        .run(Box::new(handler), &stop, None)
        .map_err(io::Error::other)
}

/// Entry point for the dedicated helper executable, never the main app.
pub fn serve() -> io::Result<()> {
    if !std::env::args_os().skip(1).eq([HELPER_ARG]) {
        return Err(io::Error::other("run this helper through posthog-rune"));
    }
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take(64 * 1024)
        .read_until(b'\n', &mut bytes)?;
    let launch: Launch = serde_json::from_slice(&bytes)?;
    if !launch.directory.is_absolute()
        || !launch.directory.is_dir()
        || launch.pid == 0
        || launch.pid == std::process::id()
    {
        return Err(io::Error::other("invalid crash helper launch"));
    }
    let writer = writer_file(&launch.directory)?;
    writer.try_lock().map_err(io::Error::other)?;
    let (tx, rx) = mpsc::sync_channel(1);
    let handler = ServerState {
        context: Mutex::new(launch.context),
        connected: Arc::new(AtomicBool::new(false)),
        received: Mutex::new(None),
        result: tx,
    };
    #[cfg(unix)]
    let outcome = run(handler);
    #[cfg(windows)]
    let outcome = crate::windows::run(&handler, launch.pid);
    let Ok(Crash {
        context,
        timestamp_ms,
        binary,
    }) = rx.try_recv()
    else {
        return outcome;
    };
    let (reason, frames) = std::panic::catch_unwind(|| {
        binary.and_then(|b| dump::analyze(b, launch.pid, &context, launch.main_image.as_ref()))
    })
    .ok()
    .flatten()
    .unwrap_or_else(|| ("NativeCrash".into(), vec![]));
    let report = Report {
        schema: 1,
        id: Uuid::new_v4().to_string(),
        timestamp_ms,
        context,
        reason,
        frames,
    };
    let mut file = tempfile::NamedTempFile::new_in(&launch.directory)?;
    serde_json::to_writer(&mut file, &report)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(launch.directory.join(format!("{}.json", report.id)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_uses_only_the_latest_valid_context_and_exits_on_disconnect() {
        let (tx, rx) = mpsc::sync_channel(1);
        let state = ServerState {
            context: Mutex::default(),
            connected: Arc::new(AtomicBool::new(false)),
            received: Mutex::new(Some(SystemTime::UNIX_EPOCH + Duration::from_secs(123))),
            result: tx,
        };
        let context = Context {
            screen: Some("Editor".into()),
            ..Context::default()
        };
        assert!(state.on_client_connected(1) == LoopAction::Continue);
        state.on_message(CONTEXT, serde_json::to_vec(&context).unwrap());
        state.on_message(CONTEXT, b"invalid".to_vec());
        state.on_message(
            CONTEXT + 1,
            serde_json::to_vec(&Context::default()).unwrap(),
        );
        state.record(None);
        let crash = rx.try_recv().unwrap();
        assert_eq!(crash.timestamp_ms, 123_000);
        assert_eq!(crash.context, context);
        assert!(crash.binary.is_none());
        assert!(state.on_client_disconnected(0) == LoopAction::Exit);
    }

    #[test]
    fn an_early_restart_waits_for_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let lock = writer_file(dir.path()).unwrap();
        lock.try_lock().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| tx.send(wait_for_writer(dir.path())).unwrap());
            assert!(matches!(
                rx.recv_timeout(Duration::from_millis(25)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ));
            drop(lock);
            rx.recv_timeout(Duration::from_secs(1)).unwrap().unwrap();
        });
    }
}
