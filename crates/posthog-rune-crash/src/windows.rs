//! Windows can keep using the helper's private stdin/stdout pipes. This
//! avoids requiring AF_UNIX or fitting the user's temporary path in sun_path.
use crate::CONTEXT;
use crash_handler::CrashContext;
use minidump_writer::minidump_writer::MinidumpWriter;
use minidumper::{MinidumpBinary, ServerHandler};
use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

const READY: &str = "rune-pipe-v1";
const MAX_CONTEXT: usize = 16 * 1024;

pub(crate) struct Client {
    input: PipeWriter,
    ack: PipeReader,
    writing: AtomicBool,
}

impl Client {
    pub fn new(response: &str, input: PipeWriter, ack: PipeReader) -> io::Result<Self> {
        if response != READY {
            return Err(io::Error::other("invalid crash helper handshake"));
        }
        Ok(Self {
            input,
            ack,
            writing: AtomicBool::new(false),
        })
    }

    // Never wait on a lock held by a faulting thread. If it crashed during
    // an identity update, the helper cannot safely attribute this report.
    fn send(&self, bytes: &[u8]) -> io::Result<()> {
        if self.writing.swap(true, Ordering::AcqRel) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let result = (&self.input).write_all(bytes);
        self.writing.store(false, Ordering::Release);
        result
    }

    pub fn send_message(&self, kind: u32, bytes: &[u8]) -> io::Result<()> {
        if kind != CONTEXT || bytes.is_empty() || bytes.len() > MAX_CONTEXT {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut packet = (bytes.len() as u32).to_le_bytes().to_vec();
        packet.extend_from_slice(bytes);
        self.send(&packet)
    }

    pub fn request_dump(&self, ctx: &CrashContext) -> io::Result<()> {
        // A zero size introduces a fixed 16-byte crash packet. The pointer
        // stays valid in this process until the helper acknowledges it.
        let mut packet = [0; 20];
        packet[4..12].copy_from_slice(&(ctx.exception_pointers as u64).to_le_bytes());
        packet[12..16].copy_from_slice(&ctx.thread_id.to_le_bytes());
        packet[16..].copy_from_slice(&ctx.exception_code.to_le_bytes());
        self.send(&packet)?;
        (&self.ack).read_exact(&mut [0])
    }
}

pub(crate) fn run(handler: &dyn ServerHandler, pid: u32) -> io::Result<()> {
    let mut output = io::stdout().lock();
    let mut input = io::stdin().lock();
    writeln!(output, "{READY}")?;
    output.flush()?;
    loop {
        let mut header = [0; 4];
        if let Err(err) = input.read_exact(&mut header) {
            return if err.kind() == io::ErrorKind::UnexpectedEof {
                Ok(())
            } else {
                Err(err)
            };
        }
        let size = u32::from_le_bytes(header) as usize;
        if size > MAX_CONTEXT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if size == 0 {
            break;
        }
        let mut bytes = vec![0; size];
        input.read_exact(&mut bytes)?;
        handler.on_message(CONTEXT, bytes);
    }
    let mut address = [0; 8];
    let mut thread = [0; 4];
    let mut code = [0; 4];
    input.read_exact(&mut address)?;
    input.read_exact(&mut thread)?;
    input.read_exact(&mut code)?;
    // Only the OS dump writer can interpret this remote address. The helper
    // never dereferences it or obtains a process ID from the crash packet.
    let context = CrashContext {
        exception_pointers: u64::from_le_bytes(address) as *const _,
        process_id: pid,
        thread_id: u32::from_le_bytes(thread),
        exception_code: i32::from_le_bytes(code),
    };
    let (mut file, path) = handler.create_minidump_file()?;
    let result = MinidumpWriter::dump_crash_context(&context, None, &mut file)
        .map(|()| MinidumpBinary {
            file,
            path,
            contents: None,
        })
        .map_err(minidumper::Error::from);
    handler.on_minidump_created(result);
    output.write_all(&[1])?;
    output.flush()
}
