use super::*;

#[derive(Default)]
struct Form {
    analytics: Analytics,
    query: TextEdit,
    case: &'static str,
}

impl posthog_rune::PostHogState for Form {
    fn analytics(&mut self) -> &mut Analytics {
        &mut self.analytics
    }
}

fn editable_form(project: &Project, config: WindowReplay) -> Runtime<Form> {
    let size = (256., 96.);
    let spec = AppSpec::new("Input replay", size, Form::default, |s, _| {
        let mut field = text_input(&s.query, TextStyle::new(14., 400.))
            .key("search")
            .label("Search")
            .single_line()
            .size(192., 48.)
            .absolute(16., 16.)
            .fill(Color::WHITE)
            .color(Color::BLACK);
        field = if s.case == "ordinary" {
            field.on_edit(|s: &mut Form| &mut s.query)
        } else {
            field.on_replay_edit(|s: &mut Form| &mut s.query)
        };
        field = match s.case {
            "secure" => field.secure().revealed(true),
            "transparent" => field.color(Color::TRANSPARENT),
            "offscreen" => field.absolute(-48., 16.),
            "narrow" => field.size(12., 48.),
            "conceal" => field.conceal(std::iter::once(0..s.query.text.len())),
            "replace" if !s.query.text.is_empty() => {
                field.replace_range(0..s.query.text.len(), "…")
            }
            _ => field,
        };
        let mut root = el().w_full().h_full().child(field.replay_unmask());
        if s.case == "covered" {
            root = root.child(el().absolute(16., 16.).size(192., 48.).fill(Color::BLACK));
        }
        if s.case == "duplicate" {
            root = root.child(el().key("other").child(el().key("search").size(8., 8.)));
        }
        if s.case == "masked" {
            root.replay_mask()
        } else {
            root
        }
    });
    let app = App::new(spec).posthog(
        project
            .options()
            .configure(|cfg| cfg.session_replay.throttle_delay = Duration::ZERO)
            .session_replay(config),
    );
    let mut rt = app.headless_runtime(size, Env::new(true, 1.));
    rt.frame(0.);
    rt.update(|_, tx| tx.focus("search", false));
    rt.frame(0.);
    wait_until(|| rt.state.analytics.session_replay().is_active());
    rt
}

fn type_in_form(rt: &mut Runtime<Form>, value: &str) {
    rt.key(rune::KeyEvent {
        key: rune::Key::Text(value.into()),
        mods: Default::default(),
    });
    rt.frame(0.);
}

fn form_records(project: &Project, rt: &Runtime<Form>, config: &WindowReplay) -> Vec<Value> {
    let client = &rt.state.analytics;
    assert_eq!(
        config.capture_drawn(client, rt),
        Ok(SubmitOutcome::Accepted)
    );
    client.flush_blocking();
    project.events().last().unwrap()["properties"]["$snapshot_data"]
        .as_array()
        .unwrap()[2..]
        .to_vec()
}

#[test]
fn text_replay_records_the_committed_public_value_only_after_an_edit() {
    let project = Project::new();
    let config = Replay::window().capture_keyboard(true);
    let mut rt = editable_form(&project, config.clone());
    assert!(form_records(&project, &rt, &config).is_empty());
    type_in_form(&mut rt, "ca");
    type_in_form(&mut rt, "fé");
    assert_eq!(rt.state.query.text, "café");
    let records = form_records(&project, &rt, &config);
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0]["data"],
        serde_json::json!({
            "tag":"rune:input", "payload":{"text":"café"}
        })
    );
    assert!(form_records(&project, &rt, &config).is_empty());
    rt.ime(rune::Ime::Preedit("draft".into(), None, vec![]));
    rt.frame(0.);
    assert!(form_records(&project, &rt, &config).is_empty());
    rt.ime(rune::Ime::Commit("茶".into()));
    rt.frame(0.);
    assert_eq!(rt.state.query.text, "café茶");
    assert_eq!(
        form_records(&project, &rt, &config)[0]["data"]["payload"]["text"],
        "café茶"
    );
    rt.update(|s, _| s.query.replace_text("prefill"));
    rt.frame(0.);
    assert!(form_records(&project, &rt, &config).is_empty());
}

#[test]
fn text_replay_honors_field_opt_in_privacy_and_the_final_mask_plan() {
    let project = Project::new();
    for case in [
        "off",
        "ordinary",
        "masked",
        "secure",
        "fixed",
        "covered",
        "transparent",
        "offscreen",
        "narrow",
        "conceal",
        "replace",
        "duplicate",
        "transition",
        "stale",
        "consent",
    ] {
        let mut config = Replay::window().capture_keyboard(case != "off");
        if case == "fixed" {
            config = config.mask([80, 8, 8, 40]);
        }
        let mut rt = editable_form(&project, config.clone());
        rt.update(|s, _| s.case = case);
        rt.frame(0.);
        type_in_form(&mut rt, "never send");
        assert_eq!(rt.state.query.text, "never send", "{case}");
        match case {
            "transition" => {
                rt.state.analytics.screen("Other");
            }
            "stale" => {
                rt.update(|s, _| s.query.replace_text("replacement"));
            }
            "consent" => {
                rt.state.analytics.opt_out();
                rt.state.analytics.opt_in();
                rt.state.analytics.session_replay().start();
            }
            _ => {}
        }
        rt.frame(0.);
        rt.state.analytics.flush_blocking();
        assert!(form_records(&project, &rt, &config).is_empty(), "{case}");
    }
}
