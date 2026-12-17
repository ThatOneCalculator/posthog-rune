//! A reproducible, synthetic GPU recording. No desktop, host input or user
//! state is read. The default target is local even when a token is present.
//! Add --errors to exercise grouping, sanitization and a recovered panic.
//! Add --logs to test the replay console and, with the logs feature, OTLP.
//! See the README before using the explicit --send switch.
#[path = "desktop/local.rs"]
mod local;

use posthog_rune::stateful::{Persistence, PersonProfiles};
use posthog_rune::{
    Analytics, ExceptionOptions, LogRecord, PostHog, PostHogAppExt, PostHogElExt, PostHogError,
    PostHogState, Replay, rune_log,
};
use rune::render::{Gpu, OFFSCREEN_FORMAT, Offscreen, Renderer};
use rune::{
    App, AppSpec, Color, Cx, El, Env, Key, KeyEvent, PointerButton, TextEdit, TextStyle,
    WindowEvent, el, text, text_input,
};
use std::time::{Duration, Instant};
use std::{env, error::Error, fmt, io, thread};

#[derive(Default)]
struct State {
    analytics: Analytics,
    query: TextEdit,
    step: usize,
    found: bool,
    sync_status: Option<&'static str>,
}

impl PostHogState for State {
    fn analytics(&mut self) -> &mut Analytics {
        &mut self.analytics
    }
}

fn color(hex: &str) -> Color {
    rune::color::hex(hex).unwrap()
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let ink = color("#192e33");
    let green = color("#066756");
    let label = |value, size| {
        text(value)
            .font(TextStyle::new(size, 600.))
            .color(ink)
            .replay_unmask()
    };
    let done = s.found;
    let progress = s.step as f32 / 23.;
    let field = text_input(&s.query, TextStyle::new(20., 500.))
        .key("search")
        .label("Find a trail")
        .single_line()
        .on_replay_edit(|s: &mut State| &mut s.query)
        .size(392., 48.)
        .px(16.)
        .fill(Color::WHITE)
        .color(ink)
        .radius(10.)
        .replay_unmask();
    el().w_full()
        .h_full()
        .fill(color("#edf3ef"))
        .child(label("Find a trail", 30.).absolute(36., 30.))
        .child(
            label("RUNE  /  REPLAY CHECK", 12.)
                .color(green)
                .absolute(449., 42.),
        )
        .child(field.absolute(36., 94.))
        .child(
            el().absolute(444., 94.)
                .key("submit")
                .role("button")
                .size(160., 48.)
                .radius(10.)
                .fill(green)
                .center()
                .on_press(|s: &mut State| s.found = s.query.text == "Redwood")
                .child(label(if done { "1 result" } else { "Search" }, 17.).color(Color::WHITE)),
        )
        .child(
            el().absolute(36., 168.)
                .size(568., 128.)
                .radius(14.)
                .fill(ink)
                .child(
                    el().absolute(26., 34.)
                        .size(58., 58.)
                        .radius(14.)
                        .fill(color("#ffc576"))
                        .rotate(progress * 1.5)
                        .blur(1.5),
                )
                .child(
                    label(if done { "Redwood Loop" } else { "Trail guide" }, 22.)
                        .color(Color::WHITE)
                        .absolute(110., 30.),
                )
                .child(
                    label(
                        if let Some(status) = s.sync_status {
                            status
                        } else if done {
                            "4.2 km  /  Easy"
                        } else {
                            "Search by name"
                        },
                        15.,
                    )
                    .color(color("#acd1c5"))
                    .absolute(110., 72.),
                )
                .child(
                    label("Private note", 12.)
                        .color(color("#acd1c5"))
                        .absolute(405., 32.),
                )
                .child(
                    text("Synthetic note")
                        .size(132., 28.)
                        .absolute(405., 58.)
                        .color(Color::WHITE)
                        .replay_mask(),
                ),
        )
        .child(
            el().absolute(36., 322.)
                .size(568., 5.)
                .radius(2.)
                .fill(color("#cdded8"))
                .child(el().size(568. * progress, 5.).radius(2.).fill(green)),
        )
}

#[derive(Debug)]
struct TrailSyncError(io::Error);

impl fmt::Display for TrailSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Synthetic trail sync failed")
    }
}

impl Error for TrailSyncError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

#[inline(never)]
fn refresh_trails() {
    panic!("Synthetic trail refresh panic");
}

#[inline(never)]
fn check_errors(rt: &mut rune::Runtime<State>, step: usize) {
    let client = &rt.state.analytics;
    let group = || ExceptionOptions::new().fingerprint("posthog-rune:synthetic:offline-index");
    match step {
        6 | 10 => {
            rt.state.sync_status = Some("Retrying sync");
            client.capture_exception(&TrailSyncError(io::Error::other(
                "Cache offline: demo-path",
            )));
        }
        16 => {
            rt.state.sync_status = Some("Using offline results");
            client.capture_exception_with(&io::Error::other("Synthetic index missing"), group());
        }
        18 => {
            client.capture_exception_with(
                &TrailSyncError(io::Error::other("Synthetic index out of date")),
                group(),
            );
        }
        21 => {
            eprintln!("Triggering one intentional Rune panic and recovery");
            rt.update(|_, _| refresh_trails());
            rt.recover_panic();
            rt.state.sync_status = Some("Sync recovered");
        }
        _ => {}
    }
}

const LOG_TARGET: &str = "rune_replay_check";

fn check_logs(client: &Analytics, step: usize) {
    match step {
        2 => rune_log::info!(target: LOG_TARGET, "Trail search started"),
        10 => rune_log::warn!(target: LOG_TARGET, "Trail search using local cache"),
        16 => {
            let _ = client.capture_log(
                LogRecord::new(rune_log::Level::Info, "Trail search completed")
                    .target(LOG_TARGET)
                    .attribute("result_count", 1)
                    .attribute("cache_hit", true),
            );
        }
        _ => {}
    }
}

fn main() -> Result<(), &'static str> {
    let mut hosted = false;
    let mut errors = false;
    let mut logs = false;
    for arg in env::args().skip(1) {
        match arg.as_str() {
            "--send" if !hosted => hosted = true,
            "--errors" if !errors => errors = true,
            "--logs" if !logs => logs = true,
            _ => return Err("Expected optional --errors, --logs and/or --send"),
        }
    }
    let local = (!hosted).then(|| {
        local::LocalProject::start(|event| {
            if event.get("resourceLogs").is_some() {
                println!("Local server received an OTLP log batch");
                return;
            }
            println!("Local server received {}", event["event"]);
            if event["event"] == "$exception" {
                println!("{}", event["properties"]["$exception_list"]);
            }
        })
    });
    let options = if let Some(server) = &local {
        server.options()
    } else {
        let key = env::var("POSTHOG_PROJECT_TOKEN")
            .map_err(|_| "Set POSTHOG_PROJECT_TOKEN for --send")?;
        if !key.starts_with("phc_") {
            return Err("Use a project token");
        }
        PostHog::new(key)
            .host(env::var("POSTHOG_HOST").unwrap_or_else(|_| "https://us.i.posthog.com".into()))
    };
    #[cfg(feature = "logs")]
    let options = options
        .logs(logs)
        .log_service_name("posthog-rune-replay-check");
    let replay = Replay::window()
        .capture_console(logs)
        .capture_keyboard(true)
        .capture_pointer(true);
    let (sent, received) = std::sync::mpsc::channel();
    let (reported, reports) = std::sync::mpsc::channel();
    let options = options
        .reactive_flags(false)
        .before_log(|record| {
            (record.target == LOG_TARGET).then(|| record.attribute("rune_log_check", true))
        })
        .track_panics(errors)
        .capture_stack_traces(errors)
        .capture_error_messages(errors)
        .sanitize_exception(|report| {
            for item in &mut report.exceptions {
                item.value = item.value.replace("demo-path", "[redacted]");
            }
            true
        })
        .session_replay(replay.clone())
        .configure(|c| {
            c.persistence = Persistence::Memory;
            c.person_profiles = PersonProfiles::Never;
            c.preload_feature_flags = false;
            c.session_replay.throttle_delay = Duration::ZERO;
            c.session_replay.max_frames_in_flight = 8;
            c.session_replay.jpeg_quality = 85;
            c.on_error(|e| match e {
                PostHogError::Replay(f) => {
                    eprintln!("Replay failed ({:?}) {}", f.status(), f.message())
                }
                PostHogError::RemoteConfig(f) => {
                    eprintln!("Config failed ({:?}) {}", f.status(), f.message())
                }
                _ => eprintln!("PostHog reported an SDK error"),
            });
            c.before_send(move |mut event| {
                let _ = event.insert_prop("$geoip_disable", true);
                let _ = event.insert_prop("rune_replay_check", true);
                if errors && event.event_name() == "$exception" {
                    let _ = event.insert_prop("rune_exception_check", true);
                    let list = event.properties().get("$exception_list")?;
                    if list.to_string().contains("demo-path") {
                        return None;
                    }
                    let leaf = list[0]["stacktrace"]["frames"].as_array()?.last()?;
                    let _ = reported.send(leaf.clone());
                }
                if let Some(records) = event
                    .properties()
                    .get("$snapshot_data")
                    .and_then(|v| v.as_array())
                {
                    let pointer = records.iter().any(|r| {
                        r["type"] == 3 && matches!(r["data"]["source"].as_u64(), Some(1 | 2))
                    });
                    let clicks = records
                        .iter()
                        .filter(|r| {
                            r["type"] == 3 && r["data"]["source"] == 2 && r["data"]["type"] == 2
                        })
                        .count();
                    let edit = records.iter().any(|r| r["data"]["tag"] == "rune:input");
                    let console = records
                        .iter()
                        .filter(|r| r["type"] == 6 && r["data"]["plugin"] == "rrweb/console@1")
                        .count();
                    let _ = sent.send((pointer, clicks, edit, console));
                }
                Some(event)
            });
        });

    let gpu = Gpu::headless();
    let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
    renderer.set_srgb_blend(true);
    let target = Offscreen::new(&gpu.device, 640, 360);
    let size = (640., 360.);
    let app =
        App::new(AppSpec::new("Synthetic replay", size, State::default, view)).posthog(options);
    let handle = app.handle();
    let mut rt = app.headless_runtime(size, Env::new(false, 1.));
    rt.frame(0.);
    let client = rt.state.analytics.clone();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !client.session_replay().is_active() {
        if Instant::now() >= deadline {
            return Err("Recording unavailable. Check project permission and SDK configuration.");
        }
        thread::sleep(Duration::from_millis(50));
    }
    let mut drawn = replay.frame_hook(client.clone(), handle);
    if logs {
        client
            .install_rune_logger()
            .map_err(|_| "Cannot install Rune logger")?;
    }
    client.screen(if errors {
        "Rune exception check"
    } else {
        "Rune synthetic replay"
    });
    println!(
        "Session {}",
        client.get_session_id().ok_or("Missing session")?
    );
    rt.update(|_, tx| tx.focus("search", false));
    rt.frame(0.);
    let mut pointers = 0;
    let mut clicks = 0;
    let mut edits = 0;
    let mut messages = 0;
    for step in 0_usize..24 {
        if logs {
            check_logs(&client, step);
        }
        if errors {
            check_errors(&mut rt, step);
        }
        let x = 102. + 30. * step.min(14) as f32 - 36. * step.saturating_sub(15) as f32;
        let y = 118. + 12. * step.saturating_sub(15) as f32;
        rt.update(|s, tx| {
            s.step = step;
            let event = if matches!(step, 14 | 15) {
                WindowEvent::PointerButton {
                    button: PointerButton::Primary,
                    pressed: step == 14,
                    position: Some((x, y)),
                    mods: Default::default(),
                }
            } else {
                WindowEvent::PointerMoved {
                    x,
                    y,
                    physical_x: x as f64,
                    physical_y: y as f64,
                    mods: Default::default(),
                }
            };
            s.analytics.replay_pointer(&event, tx);
        });
        match step {
            14 => rt.pointer_down(x, y),
            15 => rt.pointer_up(x, y),
            _ => rt.pointer_move(x, y),
        }
        if (3..10).contains(&step) {
            rt.key(KeyEvent {
                key: Key::Text("Redwood"[step - 3..step - 2].to_owned()),
                mods: Default::default(),
            });
        }
        // Each step represents one second. Let the layout settle before
        // sampling, even when the loopback demo runs faster than real time.
        rt.frame(1.);
        rt.settle_all();
        drawn(&rt);
        rt.frame(0.);
        renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
        drawn(&rt);
        rt.frame(0.);
        let (pointer, count, edit, console) = received
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "Missing encoded frame")?;
        pointers += usize::from(pointer);
        clicks += count;
        edits += usize::from(edit);
        messages += console;
        if step != 23 {
            // Give hosted playback enough active time for Replay Vision.
            thread::sleep(Duration::from_millis(if hosted { 1000 } else { 120 }));
        }
    }
    println!(
        "Encoded 24 frames, {pointers} with pointer records, {clicks} click, {edits} text changes and {messages} console messages"
    );
    println!(
        "SDK drain {:?}",
        client
            .shutdown_blocking(Some(Duration::from_secs(15)))
            .delivery
    );
    if !rt.state.found || edits != 7 || pointers != 24 || clicks != 1 {
        return Err("Expected a successful search with movement, one click and seven edits");
    }
    if messages != if logs { 3 } else { 0 } {
        return Err("Unexpected replay console message count");
    }
    #[cfg(feature = "logs")]
    if logs {
        let stats = client.log_stats();
        println!("Structured logs {stats:?}");
        if stats.sent != 3 || stats.accepted != 3 || stats.dropped != 0 {
            return Err("Expected delivery of three structured logs");
        }
    }
    if errors {
        let leaves: Vec<_> = reports.try_iter().collect();
        if leaves.len() != 5 {
            return Err("Expected four recoverable errors and one panic");
        }
        for leaf in leaves {
            println!(
                "Exception at {} in {}:{}",
                leaf["function"], leaf["filename"], leaf["lineno"]
            );
        }
    }
    Ok(())
}
