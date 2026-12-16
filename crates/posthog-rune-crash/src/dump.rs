//! Extract only the crashing stack. Never serialize the minidump, its
//! diagnostic strings, registers, thread names, or process environment.
use crate::{Context, Frame, Image, MAX_FRAMES};
use minidump::{Minidump, Module};
use minidump_unwind::{Symbolizer, simple_symbol_supplier};
use minidumper::MinidumpBinary;
use std::io::{Read, Seek};

const MAX_BYTES: u64 = 64 * 1024 * 1024;

pub(super) fn analyze(
    mut binary: MinidumpBinary,
    pid: u32,
    context: &Context,
    main_image: Option<&Image>,
) -> Option<(String, Vec<Frame>)> {
    let bytes = match binary.contents.take() {
        Some(data) => data,
        None => {
            // On Windows MiniDumpWriteDump only supplies a file handle.
            binary.file.rewind().ok()?;
            let mut data = Vec::new();
            binary
                .file
                .take(MAX_BYTES + 1)
                .read_to_end(&mut data)
                .ok()?;
            data
        }
    };
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    let dump = Minidump::read(bytes).ok()?;
    // No symbol server or filesystem search paths in the helper.
    let provider = Symbolizer::new(simple_symbol_supplier(Vec::new()));
    let state =
        futures_executor::block_on(minidump_processor::process_minidump(&dump, &provider)).ok()?;
    // The Linux writer snapshots /proc/<crashing tid>/status. Its Pid
    // identifies the thread, whereas Tgid identifies the monitored app.
    #[cfg(target_os = "linux")]
    let owner = dump
        .get_stream::<minidump::MinidumpLinuxProcStatus>()
        .ok()
        .and_then(|status| {
            let raw = status.raw_bytes();
            let value = raw
                .split(|&b| b == b'\n')
                .find_map(|line| line.strip_prefix(b"Tgid:"))?;
            std::str::from_utf8(value).ok()?.trim().parse::<u32>().ok()
        })
        .or(state.process_id);
    #[cfg(not(target_os = "linux"))]
    let owner = state.process_id;
    if owner.is_some_and(|id| id != pid) {
        return None;
    }
    let reason = state.exception_info.as_ref()?.reason.to_string();
    let reason = reason
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .filter(|name| !name.is_empty() && name.len() <= 80)
        .unwrap_or("NativeCrash")
        .to_owned();
    let mut frames = Vec::new();
    if context.stacks
        && let Some(thread) = state.requesting_thread.and_then(|i| state.threads.get(i))
    {
        let main = state.modules.main_module().map(Module::base_address);
        for frame in thread.frames.iter().take(MAX_FRAMES) {
            let Some(module) = frame.module.as_ref() else {
                continue;
            };
            let base = module.base_address();
            let size = module.size();
            let Some(offset) = frame.instruction.checked_sub(base).filter(|&o| o < size) else {
                continue;
            };
            let file = module.code_file();
            let file = file.rsplit(['/', '\\']).next().unwrap_or_default();
            if file.is_empty() || file.len() > 512 {
                continue;
            }
            let image = module
                .debug_identifier()
                .filter(|id| context.symbols && !id.is_nil())
                .map(|id| {
                    let debug_id = if cfg!(target_vendor = "apple") {
                        id.uuid().to_string().to_ascii_uppercase()
                    } else {
                        id.to_string()
                    };
                    Image {
                        base,
                        size,
                        debug_id,
                        code_id: module.code_identifier().map(|code| code.to_string()),
                    }
                })
                .or_else(|| {
                    main_image
                        .filter(|i| {
                            context.symbols
                                && main == Some(base)
                                && i.base == base
                                && i.size == size
                        })
                        .cloned()
                });
            frames.push(Frame {
                file: file.to_owned(),
                in_app: main == Some(base),
                offset,
                image,
            });
        }
        frames.reverse();
    }
    Some((reason, frames))
}
