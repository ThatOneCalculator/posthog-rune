#[cfg(windows)]
use crate::windows::Client;
use crate::{CONTEXT, Context, HELPER_ARG, Image, Launch};
use crash_handler::CrashHandler;
#[cfg(unix)]
use minidumper::{Client, SocketName};
use std::io::{self, BufRead, BufReader, PipeReader, PipeWriter, Write};
use std::path::Path;
use std::process::{Child, Command};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

/// Owns the one process-wide registration. Drop on opt-out or shutdown.
pub struct Monitor {
    handler: Option<CrashHandler>,
    client: Option<Arc<Client>>,
    enabled: Arc<AtomicBool>,
    child: Child,
    context: Context,
}

impl Monitor {
    pub fn start(
        exe: &Path,
        directory: &Path,
        context: Context,
        main_image: Option<Image>,
    ) -> io::Result<Self> {
        let mut cmd = Command::new(exe);
        // Do not pass project keys, tokens or other app environment to
        // the helper. Keep only the OS and temporary directory settings.
        cmd.env_clear();
        for key in ["SystemRoot", "TEMP", "TMP", "TMPDIR"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let (stdin, input) = io::pipe()?;
        let (output, stdout) = io::pipe()?;
        let child = cmd.arg(HELPER_ARG).stdin(stdin).stdout(stdout).spawn()?;
        // Close our copies of the helper's ends. EOF signals shutdown.
        drop(cmd);
        let mut monitor = Self {
            handler: None,
            client: None,
            enabled: Arc::new(AtomicBool::new(false)),
            child,
            context,
        };
        monitor.connect(directory, input, output, main_image)?;
        Ok(monitor)
    }

    fn connect(
        &mut self,
        directory: &Path,
        mut input: PipeWriter,
        output: PipeReader,
        main_image: Option<Image>,
    ) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(&Launch {
            directory: directory.into(),
            context: self.context.clone(),
            pid: std::process::id(),
            main_image,
        })?;
        bytes.push(b'\n');
        input.write_all(&bytes)?;
        #[cfg(unix)]
        drop(input);
        let (tx, rx) = mpsc::sync_channel(1);
        #[cfg(windows)]
        let ack = output.try_clone()?;
        std::thread::Builder::new()
            .name("posthog-crash-ready".into())
            .spawn(move || {
                let mut path = String::new();
                let result = BufReader::new(output).read_line(&mut path).map(|_| path);
                let _ = tx.send(result);
            })?;
        let response = rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "crash helper not ready"))??;
        #[cfg(unix)]
        let client = {
            let path = response.trim_end();
            if !Path::new(path).is_absolute() {
                return Err(io::Error::other("invalid crash helper handshake"));
            }
            Arc::new(Client::with_name(SocketName::path(path)).map_err(io::Error::other)?)
        };
        #[cfg(windows)]
        let client = Arc::new(Client::new(response.trim_end(), input, ack)?);
        let connection = client.clone();
        let enabled = self.enabled.clone();
        // SAFETY: the callback runs in a potentially damaged process. Its
        // sole operation after the atomic gate is the pre-connected
        // crash handoff. No SDK, mutex, logging, allocation or user callback
        // is invoked by our code here. Analysis happens in the helper.
        let event = unsafe {
            crash_handler::make_crash_event(move |ctx| {
                (enabled.swap(false, Ordering::AcqRel) && connection.request_dump(ctx).is_ok())
                    .into()
            })
        };
        let handler = CrashHandler::attach(event).map_err(io::Error::other)?;
        #[cfg(target_os = "linux")]
        handler.set_ptracer(Some(self.child.id()));
        self.handler = Some(handler);
        self.client = Some(client);
        self.enabled.store(true, Ordering::Release);
        Ok(())
    }

    pub fn is_active(&mut self) -> bool {
        self.enabled.load(Ordering::Acquire) && matches!(self.child.try_wait(), Ok(None))
    }

    /// Update the last known context while the app is healthy. A failed
    /// update disables crash handoff to prevent using stale identity data.
    pub fn update(&mut self, context: Context) -> io::Result<()> {
        if self.context == context {
            return Ok(());
        }
        let bytes = serde_json::to_vec(&context)?;
        let Some(client) = &self.client else {
            return Err(io::Error::other("helper disconnected"));
        };
        if let Err(err) = client.send_message(CONTEXT, &bytes) {
            self.enabled.store(false, Ordering::Release);
            return Err(io::Error::other(err));
        }
        self.context = context;
        Ok(())
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.enabled.store(false, Ordering::Release);
        drop(self.handler.take());
        drop(self.client.take());
        // The server exits on disconnect. Reap it, including if registration
        // failed before the connection could be made.
        let deadline = Instant::now() + Duration::from_millis(250);
        while let Ok(None) = self.child.try_wait() {
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }
}
