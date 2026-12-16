//! Match raw instruction pointers to the exact image builds that produced
//! them. Module enumeration happens after unwinding, never in the panic hook.

use super::ExceptionFrame;
use findshlibs::{IterationControl, SharedLibrary, SharedLibraryId, TargetSharedLibrary};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// Native address and module identity used for server-side symbolication.
/// Clear [`ExceptionFrame::native`] in a sanitizer to omit these fields.
#[derive(Clone, Debug)]
pub struct NativeFrame {
    ip: u64,
    symbol: Option<u64>,
    image: Arc<Image>,
    inline: bool,
    resolved: bool,
}

impl NativeFrame {
    /// Absolute instruction address in the original process.
    pub fn instruction_address(&self) -> u64 {
        self.ip
    }

    /// Debug ID used to match this module to uploaded release symbols.
    pub fn debug_id(&self) -> &str {
        &self.image.debug_id
    }

    /// Name of the binary, without the installation directory.
    pub fn module(&self) -> &str {
        &self.image.name
    }

    pub(super) fn is_main_image(&self) -> bool {
        self.image.main
    }

    pub(super) fn layer(&self, inline: bool) -> Self {
        Self {
            inline,
            resolved: true,
            ..self.clone()
        }
    }
}

#[derive(Debug)]
pub(super) struct Image {
    pub base: u64,
    pub size: u64,
    pub vmaddr: Option<u64>,
    pub debug_id: String,
    pub code_id: Option<String>,
    pub name: String,
    pub main: bool,
    pub arch: String,
    pub kind: &'static str,
}

impl Image {
    pub(super) fn address(self: &Arc<Self>, ip: u64, symbol: Option<u64>) -> Option<NativeFrame> {
        if self.debug_id.is_empty() || ip.checked_sub(self.base)? >= self.size {
            return None;
        }
        Some(NativeFrame {
            ip,
            symbol: symbol.filter(|&s| s != 0 && (self.base..=ip).contains(&s)),
            image: self.clone(),
            inline: false,
            resolved: false,
        })
    }

    fn json(&self) -> Value {
        let mut result = json!({
            "type": self.kind, "debug_id": self.debug_id, "arch": self.arch,
            "image_addr": hex(self.base), "image_size": self.size, "code_file": self.name,
        });
        if let Some(id) = &self.code_id {
            result["code_id"] = id.clone().into();
        }
        if let Some(addr) = self.vmaddr {
            result["image_vmaddr"] = hex(addr);
        }
        result
    }
}

fn hex(addr: u64) -> Value {
    Value::String(format!("0x{addr:x}"))
}

fn debug_id(id: SharedLibraryId) -> Option<String> {
    match id {
        SharedLibraryId::GnuBuildId(bytes) if !bytes.is_empty() => {
            // ELF uses the first 16 build ID bytes interpreted as a GUID in
            // the target's byte order. Code ID retains all bytes in file order.
            let mut raw = [0; 16];
            let len = bytes.len().min(raw.len());
            raw[..len].copy_from_slice(&bytes[..len]);
            let uuid = if cfg!(target_endian = "little") {
                Uuid::from_bytes_le(raw)
            } else {
                Uuid::from_bytes(raw)
            };
            Some(uuid.to_string())
        }
        SharedLibraryId::Uuid(raw) => Some(Uuid::from_bytes(raw).to_string().to_ascii_uppercase()),
        SharedLibraryId::PdbSignature(raw, age) => {
            let id = Uuid::from_bytes_le(raw);
            Some(if age == 0 {
                id.to_string()
            } else {
                format!("{id}-{age:x}")
            })
        }
        _ => None,
    }
}

pub(super) fn arch() -> String {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    }
    .to_string()
}

pub(super) fn kind() -> &'static str {
    if cfg!(target_vendor = "apple") {
        "macho"
    } else if cfg!(windows) {
        "pe"
    } else {
        "elf"
    }
}

pub(super) fn loaded() -> Vec<Arc<Image>> {
    let mut images = Vec::new();
    let exe = std::env::current_exe().ok();
    TargetSharedLibrary::each(|lib| {
        let Some(debug_id) = lib.debug_id().and_then(debug_id) else {
            return IterationControl::Continue;
        };
        let id = lib.id();
        let (base, size, vmaddr, code_id) = match id {
            // PE section virtual addresses are relative to the module base.
            // The first code section can start well after the PE headers.
            Some(SharedLibraryId::PeSignature(timestamp, size)) => (
                lib.virtual_memory_bias().0 as u64,
                u64::from(size),
                None,
                Some(format!("{timestamp:08x}{size:x}")),
            ),
            _ => (
                lib.actual_load_addr().0 as u64,
                lib.len() as u64,
                Some(lib.stated_load_addr().0 as u64),
                match id {
                    Some(SharedLibraryId::GnuBuildId(bytes)) => {
                        Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
                    }
                    _ => None,
                },
            ),
        };
        let executable = exe.as_deref().and_then(std::path::Path::file_name);
        let file = std::path::Path::new(lib.name()).file_name().or(executable);
        images.push(Arc::new(Image {
            base,
            size,
            vmaddr,
            debug_id,
            code_id,
            name: file.unwrap_or_default().to_string_lossy().into_owned(),
            main: file.is_some() && file == executable,
            arch: arch(),
            kind: kind(),
        }));
        IterationControl::Continue
    });
    images.sort_by_key(|i| i.base);
    images
}

pub(super) fn lookup(images: &[Arc<Image>], frame: &backtrace::Frame) -> Option<NativeFrame> {
    // Like backtrace::resolve_frame, map the return address to the call
    // instruction. A diverging panic call can end exactly at the end of
    // its DWARF line range. Minidump frames are adjusted by their unwinder
    // and go directly through Image::address instead.
    let ip = (frame.ip() as u64).checked_sub(1)?;
    let index = images
        .partition_point(|image| image.base <= ip)
        .checked_sub(1)?;
    images[index].address(ip, Some(frame.symbol_address() as u64))
}

/// Rebuild the image list after sanitization and trimming. A removed frame
/// must not leave the name, base or debug ID of its module behind.
pub(super) fn encode(frames: Vec<ExceptionFrame>) -> (Vec<Value>, Vec<Value>) {
    let mut modules = BTreeMap::new();
    let mut output = Vec::new();
    let skip = frames.len().saturating_sub(super::stack::MAX_FRAMES);
    let mut previous = None;
    for mut frame in frames.into_iter().skip(skip) {
        let native = frame.native.take();
        if native.is_none() && frame.function.is_empty() && frame.filename.is_none() {
            continue;
        }
        let mut item = frame.into_json();
        if let Some(n) = &native {
            modules
                .entry(n.image.base)
                .or_insert_with(|| n.image.json());
            item["instruction_addr"] = hex(n.ip);
            item["image_addr"] = hex(n.image.base);
            if let Some(addr) = n.symbol {
                item["symbol_addr"] = hex(addr);
            }
            item["client_resolved"] = n.resolved.into();
            if n.inline && previous == Some(n.ip) {
                item["inline"] = true.into();
            }
        }
        previous = native.map(|n| n.ip);
        output.push(item);
    }
    (output, modules.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_identifiers_match_the_debug_artifacts() {
        let bytes = [
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
            0xff, 0,
        ];
        assert_eq!(
            debug_id(SharedLibraryId::Uuid(bytes)).unwrap(),
            "11223344-5566-7788-99AA-BBCCDDEEFF00"
        );
        assert_eq!(
            debug_id(SharedLibraryId::PdbSignature(bytes, 10)).unwrap(),
            "44332211-6655-8877-99aa-bbccddeeff00-a"
        );
        if cfg!(target_endian = "little") {
            assert_eq!(
                debug_id(SharedLibraryId::GnuBuildId(vec![0x11, 0x22, 0x33, 0x44])).unwrap(),
                "44332211-0000-0000-0000-000000000000"
            );
        }
        assert!(debug_id(SharedLibraryId::GnuBuildId(vec![])).is_none());
    }
}
