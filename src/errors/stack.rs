//! A Rune panic report arrives after unwinding. Keep the last unresolved
//! stack on the app thread until Rune confirms recovery. No client, callback,
//! error message or event is retained by the process hook.

use super::{ExceptionFrame, images};
use backtrace::{Frame, Symbol};
use std::cell::RefCell;
use std::hash::{BuildHasher, RandomState};
use std::panic::{self, Location, PanicHookInfo};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once, Weak};

pub(super) const MAX_FRAMES: usize = 64;

#[derive(Clone)]
pub(super) struct Listener(Arc<AtomicBool>);

#[derive(Default)]
struct ThreadState {
    listeners: Vec<Weak<AtomicBool>>,
    hasher: RandomState,
    pending: Option<(u64, Pending)>,
}

pub(super) struct Pending {
    frames: Vec<Frame>,
    site: Option<Site>,
}

struct Site {
    filename: String,
    line: u32,
    column: u32,
}

impl From<&Location<'_>> for Site {
    fn from(location: &Location<'_>) -> Self {
        Self {
            filename: basename(location.file()).to_owned(),
            line: location.line(),
            column: location.column(),
        }
    }
}

impl Site {
    fn matches(&self, frame: &ExceptionFrame) -> bool {
        frame.filename.as_ref() == Some(&self.filename) && frame.line == Some(self.line)
    }

    // The hook or #[track_caller] knows the exact location even when a
    // diverging panic has no function record. A caller at another line of
    // the same file must keep its own location and function name.
    fn attach(self, frames: &mut Vec<ExceptionFrame>, fallback: &str) {
        if let Some(index) = frames.iter().position(|frame| self.matches(frame)) {
            frames.drain(..index);
        }
        if frames.first().is_none_or(|frame| {
            frame.filename.as_ref().is_some_and(|f| *f != self.filename)
                || (fallback == "panic"
                    && (frame.function.is_empty() || frame.line.is_some_and(|n| n != self.line)))
        }) {
            frames.insert(
                0,
                ExceptionFrame {
                    function: fallback.into(),
                    filename: None,
                    line: None,
                    column: None,
                    in_app: true,
                    native: None,
                },
            );
        }
        let leaf = &mut frames[0];
        if leaf.function.is_empty() {
            leaf.function = fallback.into();
            leaf.in_app = true;
        }
        leaf.filename = Some(self.filename);
        leaf.line = Some(self.line);
        leaf.column = Some(self.column);
    }
}

fn basename(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or(file)
}

thread_local! {
    static STATE: RefCell<Option<ThreadState>> = const { RefCell::new(None) };
}

impl Listener {
    pub(super) fn install(active: bool) -> Self {
        static INSTALL: Once = Once::new();
        INSTALL.call_once(|| {
            let previous = panic::take_hook();
            panic::set_hook(Box::new(move |info| {
                remember(info);
                previous(info);
            }));
        });
        let active = Arc::new(AtomicBool::new(active));
        STATE.with_borrow_mut(|state| {
            let state = state.get_or_insert_default();
            state.listeners.retain(|weak| weak.strong_count() > 0);
            state.listeners.push(Arc::downgrade(&active));
            state.pending = None;
        });
        Self(active)
    }

    pub(super) fn set_active(&self, active: bool) {
        self.0.store(active, Ordering::Release);
        if !active {
            let _ = STATE.try_with(|cell| {
                if let Ok(mut state) = cell.try_borrow_mut()
                    && let Some(state) = state.as_mut()
                {
                    state.pending = None;
                }
            });
        }
    }

    pub(super) fn take(&self, message: &str) -> Option<Pending> {
        STATE.with_borrow_mut(|slot| {
            let state = slot.as_mut()?;
            if !self.0.load(Ordering::Acquire)
                || !state
                    .listeners
                    .iter()
                    .any(|weak| weak.as_ptr() == Arc::as_ptr(&self.0))
            {
                return None;
            }
            let (tag, pending) = state.pending.take()?;
            (state.hasher.hash_one(message) == tag).then_some(pending)
        })
    }
}

#[inline(never)]
fn remember(info: &PanicHookInfo<'_>) {
    // A panic here would abort the process. In particular, never call user
    // code, format the payload, resolve symbols or borrow TLS infallibly.
    let _ = STATE.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else {
            return;
        };
        let Some(state) = slot.as_mut() else { return };
        state.pending = None;
        if state
            .listeners
            .iter()
            .filter_map(Weak::upgrade)
            .any(|active| active.load(Ordering::Acquire))
        {
            let message = info.payload_as_str().unwrap_or("<non-string panic>");
            state.pending = Some((
                state.hasher.hash_one(message),
                Pending {
                    frames: walk(),
                    site: info.location().map(Site::from),
                },
            ));
        }
    });
}

#[inline(never)]
fn walk() -> Vec<Frame> {
    let mut frames = Vec::with_capacity(MAX_FRAMES + 32);
    backtrace::trace(|frame| {
        frames.push(frame.clone());
        frames.len() < MAX_FRAMES + 32
    });
    frames
}

pub(super) fn manual(
    location: &Location<'_>,
    server: bool,
    boundary: *const (),
) -> Vec<ExceptionFrame> {
    symbolize(
        walk(),
        Some(location.into()),
        "capture_exception",
        server,
        boundary,
    )
}

pub(super) fn resolve(pending: Pending, server: bool) -> Vec<ExceptionFrame> {
    symbolize(
        pending.frames,
        pending.site,
        "panic",
        server,
        remember as *const (),
    )
}

fn symbolize(
    frames: Vec<Frame>,
    site: Option<Site>,
    fallback: &str,
    server: bool,
    boundary: *const (),
) -> Vec<ExceptionFrame> {
    let images = if server { images::loaded() } else { Vec::new() };
    let skip = frames
        .iter()
        .take(32)
        .position(|frame| frame.symbol_address().cast_const().cast::<()>() == boundary)
        .map_or(0, |index| index + 1);
    let mut resolved = Vec::new();
    for frame in frames.into_iter().skip(skip) {
        let start = resolved.len();
        let mut named = false;
        backtrace::resolve_frame(&frame, |symbol| {
            named |= symbol.name().is_some();
            if resolved.len() < MAX_FRAMES
                && let Some(frame) = resolve_symbol(symbol)
                && (frame.in_app
                    || !resolved.is_empty()
                    || site.as_ref().is_some_and(|s| s.matches(&frame)))
            {
                resolved.push(frame);
            }
        });
        if let Some(address) = images::lookup(&images, &frame) {
            if !named {
                // Without local names, use the same executable boundary as
                // the crash unwinder. Forcing all frames to false hides even
                // the symbolicated panic site in PostHog's app-only view.
                resolved.push(ExceptionFrame {
                    function: String::new(),
                    filename: None,
                    line: None,
                    column: None,
                    in_app: address.is_main_image(),
                    native: Some(address),
                });
            } else {
                let count = resolved.len() - start;
                for (n, layer) in resolved[start..].iter_mut().enumerate() {
                    // The physical frame comes first after reversing.
                    layer.native = Some(address.layer(n + 1 < count));
                }
            }
        }
        if resolved.len() == MAX_FRAMES {
            break;
        }
    }
    if let Some(site) = site {
        site.attach(&mut resolved, fallback);
    }
    // PostHog expects the innermost frame last.
    resolved.reverse();
    resolved
}

fn resolve_symbol(symbol: &Symbol) -> Option<ExceptionFrame> {
    let function = format!("{:#}", symbol.name()?);
    let path = symbol
        .filename()
        .map(|p| p.to_string_lossy().replace('\\', "/"));
    if internal_frame(&function, path.as_deref()) {
        return None;
    }
    let dependency = path.as_deref().is_some_and(|p| {
        p.contains("/registry/src/") || p.contains("/git/checkouts/") || p.contains("/vendor/")
    });
    let in_app = !dependency
        && !["posthog_rune::", "posthog::", "rune::", "winit::"]
            .iter()
            .any(|prefix| function.trim_start_matches('<').starts_with(prefix));
    // Generic instantiations of framework callbacks can include hundreds of
    // characters of nested type arguments and compiler-generated closures.
    let function = match function.split_once('<') {
        Some((base, _)) if !base.is_empty() && !base.ends_with("::") && function.ends_with('>') => {
            base.to_string()
        }
        _ => function,
    };
    Some(ExceptionFrame {
        function,
        filename: path.as_deref().map(|path| basename(path).to_owned()),
        line: symbol.lineno(),
        column: symbol.colno(),
        in_app,
        native: None,
    })
}

fn internal_frame(function: &str, path: Option<&str>) -> bool {
    // DWARF can contain only a short name ("main", "do_call", etc.).
    // Inspect the full local path before reducing it to a basename.
    if path.is_some_and(|p| {
        [
            "/rustc/",
            "/rustlib/src/rust/",
            "library/core/src/",
            "library/std/src/",
            "library/alloc/src/",
            "library/test/src/",
        ]
        .iter()
        .any(|segment| p.contains(segment))
    }) {
        return true;
    }
    // Without DWARF, Rust v0 may render an inherent method as
    // <crate::Type>::method. Neither form is the user's call site.
    let name = function.trim_start_matches('<');
    name.is_empty()
        || (path.is_none() && matches!(name, "main" | "_main" | "_start"))
        || name.contains(" as core::ops::function::Fn")
        || [
            "__rust",
            "___rust",
            "__libc",
            "rust_begin_unwind",
            "backtrace::",
            "posthog_rune::errors::",
            "posthog_rune::Analytics>::",
            "posthog_rune::Analytics::",
            "std::",
            "core::",
            "alloc::",
            "test::",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_and_adapter_glue_are_hidden_with_or_without_line_tables() {
        for name in [
            "<posthog_rune::errors::stack::Listener>::install::{closure#0}",
            "<posthog_rune::Analytics>::capture_exception::<editor::SaveError>",
            "posthog_rune::Analytics::send_exception",
            "<fn() -> () as core::ops::function::FnOnce<()>>::call_once",
        ] {
            assert!(internal_frame(name, None));
        }
        assert!(internal_frame(
            "do_call",
            Some("/lib/rustlib/src/rust/library/std/src/panicking.rs")
        ));
        assert!(!internal_frame("main", Some("src/main.rs")));
        assert!(!internal_frame("<editor::Document>::save", None));
    }

    #[test]
    fn a_missing_panic_symbol_never_borrows_the_callers_name() {
        let mut frames = vec![ExceptionFrame {
            function: "caller".into(),
            filename: Some("editor.rs".into()),
            line: Some(42),
            column: Some(8),
            in_app: true,
            native: None,
        }];
        Site {
            filename: "editor.rs".into(),
            line: 12,
            column: 5,
        }
        .attach(&mut frames, "panic");
        assert_eq!(frames.len(), 2);
        assert_eq!(
            (frames[0].function.as_str(), frames[0].line),
            ("panic", Some(12))
        );
        assert_eq!(
            (frames[1].function.as_str(), frames[1].line),
            ("caller", Some(42))
        );
    }

    #[test]
    fn missing_symbols_preserve_the_call_site_and_omit_the_build_path() {
        let frames = symbolize(
            Vec::new(),
            Some(Location::caller().into()),
            "panic",
            false,
            std::ptr::null(),
        );
        let leaf = &frames[0];
        assert_eq!(leaf.function, "panic");
        assert_eq!(leaf.filename.as_deref(), Some("stack.rs"));
        assert!(leaf.line.is_some() && leaf.column.is_some());
        assert_eq!(basename(r"C:\Users\author\src\document.rs"), "document.rs");
    }
}
