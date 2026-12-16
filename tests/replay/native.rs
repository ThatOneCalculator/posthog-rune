use super::*;
use rune::render::{Gpu, OFFSCREEN_FORMAT, Offscreen, Renderer};

#[test]
fn native_gpu_readback_uses_the_captured_draw_and_discards_stale_consent() {
    let Some(gpu) = Gpu::test_headless() else {
        return;
    };
    let target = Offscreen::new(&gpu.device, 320, 128);
    let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
    renderer.set_srgb_blend(true);
    #[derive(Default)]
    struct State {
        analytics: Analytics,
        moved: bool,
    }
    impl posthog_rune::PostHogState for State {
        fn analytics(&mut self) -> &mut Analytics {
            &mut self.analytics
        }
    }
    let size = (320., 128.);
    let spec = AppSpec::new("GPU replay", size, State::default, |s, _| {
        el().w_full()
            .h_full()
            .fill(Color::WHITE)
            .child(
                el().size(56., 56.)
                    .absolute(132., 36.)
                    .rotate(0.32)
                    .blur(2.)
                    .fill(Color {
                        r: 0.,
                        g: 0.,
                        b: 1.,
                        a: 1.,
                    }),
            )
            .child(
                el().key("moving")
                    .size(64., 64.)
                    .absolute(if s.moved { 224. } else { 32. }, 32.)
                    .fill(Color {
                        r: 1.,
                        g: 0.,
                        b: 0.,
                        a: 1.,
                    })
                    .replay_mask()
                    .child(text("Secret").rotate(0.4)),
            )
    });
    let project = Project::new();
    let replay = Replay::window().capture_pointer(true);
    let app = App::new(spec).posthog(
        project
            .options()
            .configure(|cfg| cfg.session_replay.throttle_delay = Duration::ZERO)
            .session_replay(replay.clone()),
    );
    let handle = app.handle();
    let mut rt = app.headless_runtime(size, Env::new(true, 1.));
    rt.frame(0.);
    let analytics = rt.state.analytics.clone();
    wait_until(|| analytics.session_replay().is_active());
    let mut drawn = replay.frame_hook(analytics.clone(), handle);

    drawn(&rt);
    std::thread::sleep(Duration::from_millis(2));
    rt.update(|s, tx| {
        s.moved = true;
        tx.instant();
        // Both arrive after reservation, before we see the newly moved
        // mask. The first press must stay private after the panel moves back.
        for x in [256., 160.] {
            s.analytics.replay_pointer(
                &WindowEvent::PointerButton {
                    button: PointerButton::Primary,
                    pressed: true,
                    position: Some((x, 64.)),
                    mods: Default::default(),
                },
                tx,
            );
        }
    });
    rt.frame(0.);
    assert!(
        rt.instances
            .iter()
            .any(|i| i.kind() == Some(rune::render::Kind::Layer) && i.params[2] > 0.)
    );
    renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
    drawn(&rt);
    // The delayed callback must keep the mask at the new position even if
    // the next frame moves the panel back before the SDK receives anything.
    rt.update(|s, tx| {
        s.moved = false;
        tx.instant();
    });
    rt.frame(0.);
    drawn(&rt);
    wait_until(|| {
        analytics.flush_blocking();
        !project.events().is_empty()
    });
    let image = decode(&project.events()[0]);
    image.white(64, 64);
    image.black(256, 64);
    let blue = image.pixel(160, 64);
    assert!(
        blue[0] < 15 && blue[2] > 230,
        "unmasked GPU blur is visible: {blue:?}"
    );
    assert!(
        !image
            .pixels
            .as_chunks::<3>()
            .0
            .iter()
            .any(|p| p[0] > 200 && p[1] < 60 && p[2] < 60)
    );

    std::thread::sleep(Duration::from_millis(110));
    drawn(&rt);
    rt.frame(0.);
    renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
    drawn(&rt);
    rt.frame(0.);
    wait_until(|| {
        analytics.flush_blocking();
        project.events().len() == 2
    });
    let events = project.events();
    assert_eq!(
        events[0]["properties"]["$snapshot_data"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let records = events[1]["properties"]["$snapshot_data"]
        .as_array()
        .unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[2]["data"]["x"], 160);

    std::thread::sleep(Duration::from_millis(110));
    drawn(&rt);
    rt.frame(0.);
    renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
    drawn(&rt);
    analytics.opt_out();
    analytics.opt_in();
    rt.frame(0.);
    analytics.flush_blocking();
    assert_eq!(project.events().len(), 2);
}

#[derive(Default)]
struct Panel {
    analytics: Analytics,
    changed: bool,
}

impl posthog_rune::PostHogState for Panel {
    fn analytics(&mut self) -> &mut Analytics {
        &mut self.analytics
    }
}

fn gpu_images<const N: usize>(
    replay: WindowReplay,
    view: fn(&Panel, &mut rune::Cx<Panel>) -> rune::El,
) -> Option<[Image; N]> {
    let gpu = Gpu::test_headless()?;
    let target = Offscreen::new(&gpu.device, 320, 128);
    let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
    renderer.set_srgb_blend(true);
    let size = (320., 128.);
    let spec = AppSpec::new("Replay masking", size, Panel::default, view);
    let project = Project::new();
    let options = project
        .options()
        .screen_resolver(|s: &Panel| if s.changed { "Changed" } else { "Initial" })
        .configure(|c| c.session_replay.throttle_delay = Duration::ZERO)
        .session_replay(replay.clone());
    let app = App::new(spec).posthog(options);
    let handle = app.handle();
    let mut rt = app.headless_runtime(size, Env::new(true, 1.));
    rt.frame(0.);
    let analytics = rt.state.analytics.clone();
    wait_until(|| analytics.session_replay().is_active());
    let mut drawn = replay.frame_hook(analytics.clone(), handle);
    Some(std::array::from_fn(|i| {
        if i != 0 {
            std::thread::sleep(Duration::from_millis(110));
            rt.update(|s, tx| {
                s.changed = true;
                tx.instant();
            });
            rt.frame(0.);
        }
        drawn(&rt);
        rt.frame(0.);
        renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
        drawn(&rt);
        rt.frame(0.);
        let snapshot = || {
            project
                .events()
                .into_iter()
                .filter(|e| e["event"] == "$snapshot")
                .nth(i)
        };
        wait_until(|| {
            analytics.flush_blocking();
            snapshot().is_some()
        });
        let frame = snapshot().unwrap();
        assert_eq!(frame["properties"]["rune_window"], "main");
        assert_eq!(
            frame["properties"]["$screen_name"],
            if i == 0 { "Initial" } else { "Changed" }
        );
        decode(&frame)
    }))
}

#[test]
fn element_shader_cannot_copy_a_masked_child_into_public_pixels() {
    let Some([image]) = gpu_images(Replay::window(), |_, _| {
        let mirror = rune::ShaderSpec::new(
            r#"
            @fragment
            fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
                return rune_sample(vec2<f32>(1.0 - in.uv.x, in.uv.y));
            }
        "#,
        );
        let card = |x, private| {
            let square = el().absolute(8., 8.).size(32., 32.).fill(Color {
                r: 1.,
                g: 0.,
                b: 0.,
                a: 1.,
            });
            el().absolute(x, 32.)
                .size(128., 64.)
                .fill(Color::WHITE)
                .shader(rune::ElementShader::new(&mirror))
                .replay_unmask()
                .child(if private {
                    square.replay_mask()
                } else {
                    square
                })
        };
        el().w_full()
            .h_full()
            .fill(Color::WHITE)
            .child(card(16., false))
            .child(card(176., true))
    }) else {
        return;
    };
    // Control: the public red square has genuinely been mirrored by the GPU.
    image.white(40, 56);
    let red = image.pixel(120, 56);
    assert!(red[0] > 230 && red[1] < 20 && red[2] < 20, "{red:?}");
    image.black(200, 56);
    image.black(280, 56);
    image.white(160, 56);
}

#[test]
fn secure_overflow_cannot_reveal_word_length_in_gpu_masks() {
    let options = Replay::window()
        .mask_all_text_inputs(false)
        .mask_all_images(false);
    let Some([short, long]) = gpu_images(options, |s, _| {
        let value = if s.changed { "DIFFERENT SECRET" } else { "X" };
        let private = || {
            text(value)
                .size(16., 40.)
                .font(TextStyle::new(20., 600.))
                .color(Color::BLACK)
                .secure()
                .revealed(true)
                .replay_unmask()
        };
        el().w_full()
            .h_full()
            .fill(Color::WHITE)
            .child(private().absolute(16., 8.))
            .child(
                private()
                    .absolute(16., 76.)
                    .text_gradient(rune::Gradient::horizontal(Color::WHITE, Color::BLACK)),
            )
    }) else {
        return;
    };
    short.black(24, 24);
    long.black(24, 96);
    long.white(240, 64);
    assert!(
        short.pixels == long.pixels,
        "variable masks reveal the shape of private text"
    );
}

#[test]
fn gpu_blurs_propagate_masks_across_overlapping_filter_footprints() {
    let Some([dark, light]) = gpu_images(Replay::window(), |s, _| {
        let blur = |x| el().absolute(x, 32.).size(56., 64.).backdrop_blur(8.);
        el().w_full()
            .h_full()
            .fill(Color::WHITE)
            .child(
                el().size(48., 64.)
                    .absolute(16., 32.)
                    .fill(if s.changed {
                        Color::WHITE
                    } else {
                        Color::BLACK
                    })
                    .replay_mask(),
            )
            // Neither destination intersects the secret, but the first
            // reads the secret's edge and the second reads the first.
            .child(blur(68.))
            .child(blur(128.))
            .child(blur(240.))
    }) else {
        return;
    };
    dark.black(36, 64);
    dark.black(84, 64);
    dark.black(152, 64);
    dark.white(264, 64);
    assert!(dark.pixels == light.pixels);
}
