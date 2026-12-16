#![cfg(feature = "session-replay")]

#[path = "replay/fields.rs"]
mod fields;
#[path = "replay/native.rs"]
mod native;
mod support;

use base64::{Engine, engine::general_purpose::STANDARD};
use posthog_rune::stateful::{FrameUnavailable, SubmitOutcome};
use posthog_rune::{Analytics, PostHog, PostHogAppExt, PostHogElExt, Replay, WindowReplay};
use rune::{
    App, AppSpec, Color, Env, Pixels, PointerButton, Runtime, ScrollSpec, TextEdit, TextStyle,
    WindowEvent, col, el, row, text, text_input,
};
use serde_json::Value;
use std::time::Duration;
use support::{Project, wait_until};

fn sample() -> Replay {
    Replay::new("sample", (64, 32)).mask([32, 0, 32, 32])
}

fn desktop(project: &Project) -> Runtime<Analytics> {
    let size = (128., 64.);
    let spec = AppSpec::new("Test", size, Analytics::default, |_, _| {
        // Green sibling and blue overlay must not reach the recorder. The
        // selected subtree is red with a masked white rectangle on the right.
        let color = |r, g, b| Color { r, g, b, a: 1. };
        row()
            .size(128., 64.)
            .child(el().size(64., 32.).fill(color(0., 1., 0.)))
            .child(
                el().key("sample")
                    .size(64., 32.)
                    .fill(color(1., 0., 0.))
                    .child(el().size(32., 32.).absolute(32., 0.).fill(Color::WHITE)),
            )
            .child(
                el().size(128., 64.)
                    .absolute(0., 0.)
                    .fill(color(0., 0., 1.)),
            )
    });
    let options = project
        .options()
        .configure(|c| c.session_replay.throttle_delay = Duration::ZERO)
        .session_replay(sample());
    let mut rt = App::new(spec)
        .posthog(options)
        .headless_runtime(size, Env::new(true, 2.));
    rt.frame(0.);
    wait_until(|| rt.state.session_replay().is_active());
    rt
}

fn complete_readback(rt: &mut Runtime<Analytics>) {
    rt.frame(0.);
    rt.frame(0.);
    rt.state.flush_blocking();
}

#[test]
fn ingested_jpeg_only_contains_the_masked_subtree_at_device_scale() {
    let project = Project::new();
    let mut rt = desktop(&project);
    rt.update(|client, tx| sample().capture(client, tx).unwrap());
    complete_readback(&mut rt);
    let frames = project.events();
    assert_eq!(frames.len(), 1);
    let image = decode(&frames[0]);
    assert_eq!(image.size, (128, 64));
    let red = image.pixel(32, 32);
    assert!(red[0] > 240 && red[1] < 10 && red[2] < 10);
    image.black(96, 32);
}

struct Image {
    size: (usize, usize),
    pixels: Vec<u8>,
}

impl Image {
    fn pixel(&self, x: usize, y: usize) -> &[u8] {
        &self.pixels[(y * self.size.0 + x) * 3..][..3]
    }

    fn black(&self, x: usize, y: usize) {
        let pixel = self.pixel(x, y);
        assert!(
            pixel.iter().all(|channel| *channel < 12),
            "at {x}, {y}: {pixel:?}"
        );
    }

    fn white(&self, x: usize, y: usize) {
        let pixel = self.pixel(x, y);
        assert!(
            pixel.iter().all(|channel| *channel > 240),
            "at {x}, {y}: {pixel:?}"
        );
    }
}

fn decode(event: &Value) -> Image {
    assert_eq!(event["event"], "$snapshot");
    let screenshot = &event["properties"]["$snapshot_data"][1]["data"]["wireframes"][0];
    let data = screenshot["base64"]
        .as_str()
        .unwrap()
        .strip_prefix("data:image/jpeg;base64,")
        .unwrap();
    let jpeg = STANDARD.decode(data).unwrap();
    let mut decoder = jpeg_decoder::Decoder::new(jpeg.as_slice());
    let pixels = decoder.decode().unwrap();
    let info = decoder.info().unwrap();
    Image {
        size: (info.width.into(), info.height.into()),
        pixels,
    }
}

#[test]
fn stale_consent_bad_masks_and_wrong_dimensions_drop_the_frame() {
    let project = Project::new();
    let mut rt = desktop(&project);
    rt.update(|client, tx| {
        assert_eq!(
            sample().mask([63, 0, 2, 2]).capture(client, tx),
            Err(FrameUnavailable::InvalidLayout)
        );
        sample().capture(client, tx).unwrap();
    });
    rt.frame(0.);
    rt.state.opt_out();
    rt.update(|client, tx| {
        assert_eq!(
            sample().capture(client, tx),
            Err(FrameUnavailable::OptedOut)
        );
    });
    rt.state.opt_in();
    complete_readback(&mut rt);
    rt.update(|client, tx| {
        Replay::new("sample", (32, 32)).capture(client, tx).unwrap();
    });
    complete_readback(&mut rt);
    rt.update(|client, tx| {
        Replay::new("missing", (64, 32))
            .capture(client, tx)
            .unwrap();
    });
    complete_readback(&mut rt);
    assert!(project.events().is_empty());
}

fn window(project: &Project, config: WindowReplay) -> Runtime<Analytics> {
    configured_window(project.options(), config)
}

fn configured_window(options: PostHog, config: WindowReplay) -> Runtime<Analytics> {
    let size = (384., 96.);
    let spec = AppSpec::new("Window test", size, Analytics::default, |_, cx| {
        let image = Pixels::new();
        image.set(2, 2, [255, 0, 0, 255].repeat(4));
        let field = || {
            text_input(&TextEdit::new("private"), TextStyle::new(12., 500.))
                .size(64., 48.)
                .fill(Color::WHITE)
        };
        let caption = || {
            text("Hello")
                .size(64., 48.)
                .fill(Color::WHITE)
                .color(Color::BLACK)
        };
        el().w_full()
            .h_full()
            .fill(Color::WHITE)
            .child(caption().absolute(0., 0.))
            .child(field().absolute(64., 0.))
            .child(el().absolute(128., 0.).size(64., 48.).pixels(&image))
            .child(caption().absolute(192., 48.).replay_unmask())
            .child(
                field()
                    .secure()
                    .revealed(true)
                    .absolute(256., 0.)
                    .replay_unmask(),
            )
            .child(
                el().absolute(320., 0.)
                    .size(64., 48.)
                    .pixels(&image)
                    .replay_unmask(),
            )
            .child(
                el().absolute(cx.window_size().0 - 64., 48.)
                    .size(64., 48.)
                    .fill(Color::WHITE)
                    .replay_mask()
                    .child(el().size(32., 32.).fill(Color::WHITE).replay_unmask()),
            )
    });
    let options = options
        .configure(|c| c.session_replay.throttle_delay = Duration::ZERO)
        .session_replay(config);
    let mut rt = App::new(spec)
        .posthog(options)
        .headless_runtime(size, Env::new(true, 1.));
    rt.frame(0.);
    wait_until(|| rt.state.session_replay().is_active());
    rt
}

#[test]
fn an_input_dismissing_a_masked_region_stays_private_after_scrolling() {
    let project = Project::new();
    let config = Replay::window().capture_pointer(true);
    let client = window(&project, config.clone()).state.clone();
    let mut rt = Runtime::new(
        client,
        |_: &Analytics, _| {
            let block = || el().size(160., 64.).fill(Color::WHITE).shrink_by(0.);
            col()
                .key("list")
                .size(160., 128.)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(block().replay_mask())
                .child(block())
                .child(block().replay_mask())
        },
        (160., 128.),
        Env::new(true, 1.5),
    );
    rt.frame(0.);
    let first = capture_window(&project, &rt, &config);
    first.black(120, 48);
    first.white(120, 144);
    pointer(&mut rt, 80., 32., Some(true));
    // The formerly private location will now be clear and the second
    // press will be covered. Neither should appear with the new frame.
    pointer(&mut rt, 80., 96., Some(true));
    rt.update(|_, tx| tx.scroll_to_bottom_instant("list"));
    rt.frame(0.);
    let next = capture_window(&project, &rt, &config);
    next.white(120, 48);
    next.black(120, 144);
    assert_eq!(
        project.events()[1]["properties"]["$snapshot_data"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn exceptions_and_recorded_frames_share_the_correct_screen_and_session() {
    let project = Project::new();
    let config = Replay::window();
    let mut rt = configured_window(
        project
            .options()
            .track_panics(true)
            .capture_stack_traces(true),
        config.clone(),
    );
    let mut previous = None;
    for screen in ["Editor", "Preview"] {
        rt.state.screen(screen);
        let session = rt.state.get_session_id().unwrap().to_string();
        assert_ne!(previous.as_ref(), Some(&session));
        config.capture_drawn(&rt.state, &rt).unwrap();
        rt.state.capture_exception(&std::io::Error::other("save"));
        rt.update(|_, _| panic!("render"));
        rt.state.flush_blocking();
        let events = project.events();
        let snapshot = events
            .iter()
            .find(|e| e["event"] == "$snapshot" && e["properties"]["$session_id"] == session)
            .expect("no snapshot for this session");
        assert!(snapshot["properties"]["$snapshot_data"].is_array());
        let reports: Vec<_> = events
            .iter()
            .filter(|e| e["event"] == "$exception" && e["session_id"] == session)
            .collect();
        assert_eq!(reports.len(), 2);
        for e in reports {
            assert_eq!(e["properties"]["$screen_name"], screen);
            assert!(e["properties"]["$exception_list"][0]["stacktrace"].is_object());
        }
        rt.recover_panic();
        rt.frame(0.);
        previous = Some(session);
        rt.state.end_session();
        rt.state.start_session();
    }
}

#[test]
fn app_filter_sees_and_can_drop_the_complete_snapshot() {
    let project = Project::new();
    let (send, received) = std::sync::mpsc::channel();
    let options = project.options().configure(|c| {
        c.before_send(move |event| {
            if event.event_name() == "$snapshot" {
                let _ = send.send(
                    event.properties()["$snapshot_data"]
                        .as_array()
                        .unwrap()
                        .len(),
                );
                return None;
            }
            Some(event)
        });
    });
    let config = Replay::window().capture_pointer(true);
    let mut rt = configured_window(options, config.clone());
    pointer(&mut rt, 100., 72., Some(true));
    for expected in [3, 2] {
        assert_eq!(
            config.capture_drawn(&rt.state, &rt),
            Ok(SubmitOutcome::Accepted)
        );
        rt.state.flush_blocking();
        assert_eq!(
            received.recv_timeout(Duration::from_secs(1)).unwrap(),
            expected
        );
    }
    assert!(project.events().is_empty());
}

#[test]
fn window_rejects_unsupported_frames_and_invalid_masks_without_fallback() {
    let project = Project::new();
    let config = Replay::window();
    let mut rt = window(&project, config.clone());
    for invalid in [[1, 0, 0, 1], [371, 10, 15, 10], [u32::MAX, 0, 5, 1]] {
        assert_eq!(
            config.clone().mask(invalid).capture_drawn(&rt.state, &rt),
            Err(FrameUnavailable::InvalidLayout)
        );
    }
    let image = rt
        .instances
        .iter_mut()
        .find(|draw| draw.kind() == Some(rune::render::Kind::Image))
        .unwrap();
    image.rect[0] = f32::NAN;
    assert_eq!(
        config.capture_drawn(&rt.state, &rt),
        Err(FrameUnavailable::InvalidLayout)
    );
    rt.set_viewport((8192., 4096.), 1.);
    assert_eq!(
        config.capture_drawn(&rt.state, &rt),
        Err(FrameUnavailable::InvalidLayout)
    );
    let mut rotated = Runtime::new(
        (),
        |_: &(), _| {
            el().size(64., 64.).child(
                el().size(32., 32.)
                    .fill(Color::WHITE)
                    .rotate(0.4)
                    .child(text("secret"))
                    .replay_mask(),
            )
        },
        (64., 64.),
        Env::new(true, 1.),
    );
    rotated.frame(0.);
    assert_eq!(
        config.capture_drawn(&rt.state, &rotated),
        Err(FrameUnavailable::InvalidLayout)
    );
    rt.state.flush_blocking();
    assert!(project.events().is_empty());
}

fn capture_window(project: &Project, rt: &Runtime<Analytics>, config: &WindowReplay) -> Image {
    let count = project.events().len();
    assert_eq!(
        config.capture_drawn(&rt.state, rt),
        Ok(SubmitOutcome::Accepted)
    );
    rt.state.flush_blocking();
    let events = project.events();
    assert_eq!(events.len(), count + 1);
    decode(&events[count])
}

#[test]
fn window_masks_text_fields_images_and_subtrees_but_keeps_public_content() {
    let project = Project::new();
    let config = Replay::window().mask([0, 48, 64, 48]);
    let rt = window(&project, config.clone());
    let image = capture_window(&project, &rt, &config);
    assert_eq!(image.size, (384, 96));
    for x in [32, 96, 160, 288] {
        image.black(x, 32);
    }
    image.white(224, 32);
    assert!(
        (48..84).any(|y| (196..245).any(|x| image.pixel(x, y)[0] < 90)),
        "explicitly public text should be readable"
    );
    assert!(image.pixel(352, 32)[0] > 230 && image.pixel(352, 32)[1] < 15);
    image.black(32, 72);
    image.white(192, 72);
    image.black(336, 72);
    assert!(!project.events()[0].to_string().contains("private"));
}

#[test]
fn backdrop_blur_cannot_spread_private_pixels_outside_a_mask() {
    let project = Project::new();
    let config = Replay::window();
    let client = window(&project, config.clone()).state.clone();
    let mut rt = Runtime::new(
        false,
        |changed: &bool, _| {
            el().size(160., 96.)
                .fill(Color::WHITE)
                .child(
                    el().size(64., 64.)
                        .absolute(48., 16.)
                        .fill(if *changed { Color::WHITE } else { Color::BLACK })
                        .replay_mask(),
                )
                .child(el().size(160., 96.).absolute(0., 0.).backdrop_blur(8.))
        },
        (160., 96.),
        Env::new(true, 1.),
    );
    let mut capture = |changed| {
        rt.update(|state, _| *state = changed);
        rt.settle_all();
        rt.frame(0.);
        assert!(
            rt.instances
                .iter()
                .any(|i| i.kind() == Some(rune::render::Kind::BackdropBlur))
        );
        config.capture_drawn(&client, &rt).unwrap();
        client.flush_blocking();
        decode(project.events().last().unwrap())
    };
    let dark = capture(false);
    let light = capture(true);
    light.black(80, 48);
    light.white(8, 48);
    assert!(dark.pixels == light.pixels);
}

#[test]
fn public_headings_keep_their_first_and_last_glyphs_at_fractional_sizes() {
    let project = Project::new();
    let config = Replay::window();
    let client = window(&project, config.clone()).state.clone();
    let mut rt = Runtime::new(
        client,
        |_: &Analytics, _| {
            let heading = |title, title_size, tag, tag_size| {
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        text(title)
                            .font(TextStyle::new(title_size, 600.))
                            .color(Color::BLACK),
                    )
                    .child(
                        text(tag)
                            .font(TextStyle::new(tag_size, 600.))
                            .color(Color::BLACK),
                    )
            };
            col()
                .w_full()
                .fill(Color::WHITE)
                .child(heading("PostHog + Rune", 20., "LOCAL DEMO", 11.))
                .child(heading("Redwood Loop", 22., "Private note", 12.))
                .replay_unmask()
        },
        (360., 100.),
        Env::new(true, 1.),
    );
    let unfiltered = config.clone().mask_all_text_inputs(false);
    for scale in [1., 1.5, 2.] {
        rt.set_viewport((360., 100.), scale);
        rt.frame(0.);
        let expected = capture_window(&project, &rt, &unfiltered);
        let public = capture_window(&project, &rt, &config);
        assert!(
            public.pixels == expected.pixels,
            "public heading at {scale}x"
        );
    }
}

#[test]
fn public_regions_do_not_unmask_unrelated_overlays_or_overflow() {
    let project = Project::new();
    let config = Replay::window().mask_all_text_inputs(false);
    let client = window(&project, config.clone()).state.clone();
    let mut rt = Runtime::new(
        false,
        |changed: &bool, _| {
            let image = Pixels::new();
            image.set(
                1,
                1,
                if *changed {
                    vec![0, 255, 0, 255]
                } else {
                    vec![255, 0, 0, 255]
                },
            );
            el().size(320., 128.)
                .fill(Color::WHITE)
                .child(
                    el().absolute(0., 0.)
                        .size(240., 64.)
                        .fill(Color::WHITE)
                        .replay_unmask(),
                )
                .child(el().absolute(32., 0.).size(64., 64.).pixels(&image))
                .child(
                    el().absolute(128., 0.)
                        .size(64., 64.)
                        .pixels(&image)
                        .replay_unmask(),
                )
                .child(el().absolute(128., 0.).size(64., 64.).pixels(&image))
                .child(
                    text("OK")
                        .size(144., 48.)
                        .absolute(32., 64.)
                        .color(Color::BLACK)
                        .replay_unmask(),
                )
                .child(
                    text(if *changed { "OTHER" } else { "WIDE SECRET" })
                        .size(16., 48.)
                        .absolute(0., 64.)
                        .font(TextStyle::new(20., 600.))
                        .color(Color::BLACK)
                        .secure()
                        .revealed(true)
                        .replay_unmask(),
                )
        },
        (320., 128.),
        Env::new(true, 1.),
    );
    for changed in [false, true] {
        rt.update(|state, _| *state = changed);
        rt.settle_all();
        rt.frame(0.);

        assert_eq!(
            config.capture_drawn(&client, &rt),
            Ok(SubmitOutcome::Accepted)
        );
        client.flush_blocking();
    }
    let events = project.events();
    let image = decode(&events[0]);
    image.black(64, 32);
    image.black(160, 32);
    // Changing the actual sensitive content must leave *every* pixel
    // unchanged, including antialiased edges outside the layout boxes.
    assert!(image.pixels == decode(&events[1]).pixels);
}

#[test]
fn secure_raster_glyphs_stay_private_even_when_images_are_enabled() {
    let project = Project::new();
    let config = Replay::window()
        .mask_all_text_inputs(false)
        .mask_all_images(false);
    let client = window(&project, config.clone()).state.clone();
    let mut rt = Runtime::new(
        false,
        |changed: &bool, _| {
            el().size(240., 64.).fill(Color::WHITE).child(
                text(if *changed { "OTHER" } else { "WIDE SECRET" })
                    .size(16., 48.)
                    .font(TextStyle::new(20., 600.))
                    .text_gradient(rune::Gradient::horizontal(Color::WHITE, Color::BLACK))
                    .secure()
                    .revealed(true)
                    .replay_unmask(),
            )
        },
        (240., 64.),
        Env::new(true, 1.),
    );
    for changed in [false, true] {
        rt.update(|state, _| *state = changed);
        rt.settle_all();
        rt.frame(0.);
        assert!(
            rt.instances
                .iter()
                .any(|i| i.kind() == Some(rune::render::Kind::Image) && i.rect[0] > 16.)
        );
        config.capture_drawn(&client, &rt).unwrap();
        client.flush_blocking();
    }
    let events = project.events();
    assert!(decode(&events[0]).pixels == decode(&events[1]).pixels);
}

#[test]
fn window_recomputes_mask_geometry_and_preserves_secure_fields_with_defaults_disabled() {
    let project = Project::new();
    let config = Replay::window()
        .mask_all_text_inputs(false)
        .mask_all_images(false);
    let mut rt = window(&project, config.clone());
    for (width, scale) in [(384, 1.), (512, 1.5), (448, 2.)] {
        rt.set_viewport((width as f32, 96.), scale);
        rt.frame(0.);
        let image = capture_window(&project, &rt, &config);
        let px = |v: usize| (v as f32 * scale) as usize;
        assert_eq!(image.size, (px(width), px(96)));
        image.white(px(32), px(32));
        image.white(px(96), px(32));
        assert!(image.pixel(px(160), px(32))[0] > 230);
        image.black(px(288), px(32));
        image.black(px(width - 32), px(72));
        image.white(px(width - 96), px(72));
    }
}

fn pointer(rt: &mut Runtime<Analytics>, x: f32, y: f32, pressed: Option<bool>) {
    let event = match pressed {
        Some(pressed) => WindowEvent::PointerButton {
            button: PointerButton::Primary,
            pressed,
            position: Some((x, y)),
            mods: Default::default(),
        },
        None => WindowEvent::PointerMoved {
            x,
            y,
            physical_x: x as f64,
            physical_y: y as f64,
            mods: Default::default(),
        },
    };
    rt.update(|analytics, tx| analytics.replay_pointer(&event, tx));
}

#[test]
fn native_pointer_metadata_shares_the_masked_snapshot_and_respects_boundaries() {
    let project = Project::new();
    let config = Replay::window().capture_pointer(true).mask([0, 48, 64, 48]);
    let mut rt = window(&project, config.clone());
    rt.set_viewport((384., 96.), 2.);
    rt.frame(0.);
    for (x, y) in [
        (32., 72.),
        (352., 72.),
        (288., 32.),
        (-1., 40.),
        (f32::NAN, 0.),
        (400., 10.),
    ] {
        pointer(&mut rt, x, y, Some(true));
    }
    pointer(&mut rt, 150., 72., None);
    pointer(&mut rt, 160., 72., None);
    pointer(&mut rt, 160., 72., Some(true));
    pointer(&mut rt, 160., 72., Some(false));
    rt.frame(0.);
    let image = capture_window(&project, &rt, &config);
    image.white(320, 144);
    let events = project.events();
    let data = events[0]["properties"]["$snapshot_data"]
        .as_array()
        .unwrap();
    assert_eq!(data.len(), 6);
    let id = &data[1]["data"]["wireframes"][0]["id"];
    assert!(id.as_u64().unwrap() > 0);
    assert_eq!(&data[2]["data"]["positions"][0]["id"], id);
    assert_eq!(data[2]["data"]["positions"][0]["x"], 320);
    assert_eq!(data[2]["data"]["positions"][0]["y"], 144);
    for (record, kind) in data[3..].iter().zip([1, 0, 2]) {
        assert_eq!(record["type"], 3);
        assert_eq!(&record["data"]["id"], id);
        assert_eq!(record["data"]["source"], 2);
        assert_eq!(record["data"]["button"], "primary");
        assert_eq!(record["data"]["type"], kind);
        assert_eq!(record["data"]["x"], 320);
        assert_eq!(record["data"]["y"], 144);
    }
    capture_window(&project, &rt, &config);
    assert_eq!(
        project.events()[1]["properties"]["$snapshot_data"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn click_requires_a_public_uninterrupted_press_even_across_frames() {
    let project = Project::new();
    let config = Replay::window().capture_pointer(true).mask([0, 48, 64, 48]);
    let mut rt = window(&project, config.clone());
    // The down edge can be in a previous screenshot.
    pointer(&mut rt, 120., 72., Some(true));
    capture_window(&project, &rt, &config);
    pointer(&mut rt, 121., 72., Some(false));
    // A drag that returns to the start must not become a click, even
    // when the two rapid moves are coalesced into a single position.
    pointer(&mut rt, 140., 72., Some(true));
    pointer(&mut rt, 180., 72., None);
    pointer(&mut rt, 140., 72., None);
    pointer(&mut rt, 140., 72., Some(false));
    pointer(&mut rt, 160., 72., Some(true));
    rt.update(|analytics, tx| {
        analytics.replay_pointer(
            &WindowEvent::PointerLeft {
                mods: Default::default(),
            },
            tx,
        );
    });
    pointer(&mut rt, 160., 72., Some(false));
    // Down just inside the fixed mask, up just outside.
    pointer(&mut rt, 64., 72., Some(true));
    pointer(&mut rt, 65., 72., Some(false));
    capture_window(&project, &rt, &config);
    let events = project.events();
    let clicks: Vec<_> = events[1]["properties"]["$snapshot_data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == 3 && e["data"]["source"] == 2 && e["data"]["type"] == 2)
        .map(|e| e["data"]["x"].as_u64().unwrap())
        .collect();
    assert_eq!(clicks, [121]);
}

#[test]
fn zoom_scales_masks_but_native_pointer_positions_are_already_in_window_points() {
    let project = Project::new();
    let config = Replay::window().capture_pointer(true).mask([80, 8, 24, 32]);
    let client = window(&project, config.clone()).state.clone();
    let mut rt = Runtime::new(
        client,
        |_: &Analytics, cx| {
            cx.zoom(2.);
            el().w_full()
                .h_full()
                .fill(Color::WHITE)
                .child(el().absolute(16., 8.).size(24., 32.).replay_mask())
        },
        (320., 192.),
        Env::new(true, 1.5),
    );
    rt.frame(0.);
    for x in [56., 184., 120.] {
        pointer(&mut rt, x, 48., Some(true));
    }
    let image = capture_window(&project, &rt, &config);
    assert_eq!(image.size, (480, 288));
    image.black(84, 72);
    image.black(276, 72);
    image.white(180, 72);
    let events = project.events();
    let data = events[0]["properties"]["$snapshot_data"]
        .as_array()
        .unwrap();
    assert_eq!(data.len(), 3);
    assert_eq!(data[2]["data"]["x"], 180);
    assert_eq!(data[2]["data"]["y"], 72);
}

#[test]
fn mouse_recording_is_independent_and_bounded() {
    let project = Project::new();
    for (config, count) in [
        (Replay::window(), 0),
        (Replay::window().capture_keyboard(true), 0),
        (Replay::window().capture_pointer(true), 128),
    ] {
        let mut rt = window(&project, config.clone());
        for i in 0..160 {
            // Down only so the buffer contains exactly one record per edge.
            pointer(&mut rt, i as f32, 72., Some(true));
        }
        capture_window(&project, &rt, &config);
        let events = project.events();
        let data = events.last().unwrap()["properties"]["$snapshot_data"]
            .as_array()
            .unwrap();
        assert_eq!(data.len(), count + 2);
        if count != 0 {
            assert_eq!(data[2]["data"]["x"], 32);
            assert_eq!(data.last().unwrap()["data"]["x"], 159);
        }
    }
}

#[test]
fn hidden_window_discards_pending_input_without_enabling_lifecycle_events() {
    let project = Project::new();
    let config = Replay::window().capture_pointer(true);
    let mut rt = window(&project, config.clone());
    pointer(&mut rt, 160., 72., Some(true));
    rt.set_live_visible(false);
    assert_eq!(
        config.capture_drawn(&rt.state, &rt),
        Err(FrameUnavailable::NotRecording)
    );
    pointer(&mut rt, 160., 72., Some(false));
    rt.set_live_visible(true);
    rt.frame(0.);
    capture_window(&project, &rt, &config);
    let events = project.events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0]["properties"]["$snapshot_data"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn replay_stop_and_throttle_skip_frames_without_bypassing_the_sdk() {
    let project = Project::new();
    let config = Replay::window();
    let spec = AppSpec::new("Throttled", (160., 96.), Analytics::default, |_, _| {
        el().size(160., 96.).fill(Color::WHITE)
    });
    let mut rt = App::new(spec)
        .posthog(
            project
                .options()
                .configure(|c| c.session_replay.throttle_delay = Duration::from_secs(60))
                .session_replay(config.clone()),
        )
        .headless_runtime((160., 96.), Env::new(true, 1.));
    rt.frame(0.);
    wait_until(|| rt.state.session_replay().is_active());
    capture_window(&project, &rt, &config);
    assert_eq!(
        config.capture_drawn(&rt.state, &rt),
        Err(FrameUnavailable::Throttled)
    );
    rt.state.session_replay().stop();
    assert_eq!(
        config.capture_drawn(&rt.state, &rt),
        Err(FrameUnavailable::NotRecording)
    );
    rt.state.flush_blocking();
    assert_eq!(project.events().len(), 1);
}

#[test]
fn pending_input_is_never_reassigned_across_session_consent_or_screen_changes() {
    let project = Project::new();
    let config = Replay::window().capture_pointer(true);
    let mut rt = window(&project, config.clone());
    pointer(&mut rt, 160., 72., Some(true));
    rt.state.end_session();
    rt.state.start_session();
    capture_window(&project, &rt, &config);
    pointer(&mut rt, 160., 72., Some(true));
    rt.state.opt_out();
    pointer(&mut rt, 160., 72., Some(true));
    assert_eq!(
        config.capture_drawn(&rt.state, &rt),
        Err(FrameUnavailable::OptedOut)
    );
    rt.state.opt_in();
    rt.state.session_replay().start();
    capture_window(&project, &rt, &config);
    pointer(&mut rt, 160., 72., Some(true));
    rt.state.screen("Other");
    rt.state.flush_blocking();
    capture_window(&project, &rt, &config);
    for event in project
        .events()
        .iter()
        .filter(|event| event["event"] == "$snapshot")
    {
        assert_eq!(
            event["properties"]["$snapshot_data"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}

#[cfg(feature = "surveys")]
#[test]
fn native_survey_answers_are_private_even_in_an_unmasked_window() {
    let project = Project::with_surveys(|| {
        serde_json::json!({"surveys":[{
            "id":"test","type":"api","name":"Feedback",
            "questions":[{"id":"comment","type":"open","question":"How did it go?"}]
        }]})
    });
    let config = Replay::window()
        .mask_all_text_inputs(false)
        .mask_all_images(false)
        .capture_pointer(true)
        .capture_keyboard(true);
    let size = (500., 400.);
    let app = App::new(AppSpec::new("App", size, Analytics::default, |s, cx| {
        col()
            .w_full()
            .h_full()
            .fill(Color::WHITE)
            .replay_unmask()
            .with_surveys(cx, s)
    }))
    .posthog(
        project
            .options()
            .surveys(true)
            .configure(|c| c.session_replay.throttle_delay = Duration::ZERO)
            .session_replay(config.clone()),
    );
    let mut rt = app.headless_runtime(size, Env::new(true, 1.));
    rt.frame(0.);
    assert!(rt.state.show_survey("test"));
    wait_until(|| {
        rt.frame(0.);
        rt.state.session_replay().is_active()
            && rt.state.survey_status() == posthog_rune::SurveyStatus::Visible
    });
    rt.click("ph-survey-input");
    rt.key(rune::KeyEvent {
        key: rune::Key::Text("PRIVATE draft".into()),
        mods: Default::default(),
    });
    rt.frame(0.);
    let (x, y) = rt.find("ph-survey-input").unwrap();
    pointer(&mut rt, x, y, Some(true));
    pointer(&mut rt, x, y, Some(false));
    rt.frame(0.);
    rt.state.flush_blocking();
    let image = capture_window(&project, &rt, &config);
    image.white(40, 40);
    image.black(x as usize, y as usize);
    image.black(200, 380);
    let events = project.events();
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("PRIVATE draft")
    );
    let records = events.last().unwrap()["properties"]["$snapshot_data"]
        .as_array()
        .unwrap();
    assert!(
        !records
            .iter()
            .any(|r| r["type"] == 3 || r["data"]["tag"] == "rune:keyboard")
    );
}
