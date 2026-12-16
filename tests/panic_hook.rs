//! Own the process hook in a separate test binary.
mod support;

use posthog_rune::{Analytics, PostHogAppExt};
use rune::{App, AppSpec, Env, el};
use std::panic;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use support::{Project, wait_until};

#[test]
fn chained_hook_preserves_existing_handler_and_keeps_rune_clients_separate() {
    let previous = panic::take_hook();
    let seen = Arc::new(AtomicUsize::new(0));
    let count = seen.clone();
    panic::set_hook(Box::new(move |info| {
        if let Some(message) = info.payload_as_str()
            && message.starts_with("probe:")
        {
            count.fetch_add(1, Ordering::Relaxed);
        } else {
            previous(info);
        }
    }));
    let launch = |project: &Project| {
        let size = (80., 60.);
        let spec = AppSpec::new("Hook test", size, Analytics::default, |_, _| el());
        let mut rt = App::new(spec)
            .posthog(
                project
                    .options()
                    .reactive_flags(false)
                    .track_panics(true)
                    .capture_stack_traces(true)
                    .capture_error_messages(true),
            )
            .headless_runtime(size, Env::default());
        rt.frame(0.);
        rt
    };
    let one = Project::new();
    let two = Project::new();
    let mut a = launch(&one);
    let mut b = launch(&two);
    let _ = panic::catch_unwind(|| panic!("probe: unrelated"));
    assert!(
        std::thread::spawn(|| panic!("probe: worker"))
            .join()
            .is_err()
    );
    a.state.opt_out();
    b.update(|_, _| panic!("probe: second"));
    b.state.flush_blocking();
    drop(b);
    a.state.opt_in();
    a.update(|_, _| panic!("probe: first"));
    a.state.flush_blocking();
    drop(a);
    let _ = panic::catch_unwind(|| panic!("probe: after drop"));
    assert_eq!(seen.load(Ordering::Relaxed), 5);
    wait_until(|| !one.events().is_empty() && !two.events().is_empty());
    for (project, message) in [(one, "probe: first"), (two, "probe: second")] {
        let events = project.events();
        assert_eq!(events.len(), 1);
        let error = &events[0]["properties"]["$exception_list"][0];
        assert_eq!(error["value"], message);
        let frames = error["stacktrace"]["frames"].as_array().unwrap();
        assert_eq!(frames.last().unwrap()["filename"], "panic_hook.rs");
    }
}
