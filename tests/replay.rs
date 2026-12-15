#![cfg(feature = "session-replay")]

mod support;

use base64::{Engine, engine::general_purpose::STANDARD};
use posthog_rune::stateful::FrameUnavailable;
use posthog_rune::{Analytics, PostHogAppExt, Replay};
use rune::{App, AppSpec, Color, Env, Runtime, el, row};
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
    assert_eq!(frames[0]["event"], "$snapshot");
    let screenshot = &frames[0]["properties"]["$snapshot_data"][1]["data"]["wireframes"][0];
    let data = screenshot["base64"]
        .as_str()
        .unwrap()
        .strip_prefix("data:image/jpeg;base64,")
        .unwrap();
    let jpeg = STANDARD.decode(data).unwrap();
    let mut decoder = jpeg_decoder::Decoder::new(jpeg.as_slice());
    let pixels = decoder.decode().unwrap();
    let info = decoder.info().unwrap();
    assert_eq!((info.width, info.height), (128, 64));
    let pixel = |x: usize| &pixels[(32 * 128 + x) * 3..][..3];
    assert!(pixel(32)[0] > 240 && pixel(32)[1] < 10 && pixel(32)[2] < 10);
    assert!(pixel(96).iter().all(|channel| *channel < 10));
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
