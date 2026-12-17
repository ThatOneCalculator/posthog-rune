#![cfg(feature = "surveys")]

mod support;
use posthog_rune::stateful::{Persistence, PersonProfiles};
use posthog_rune::{Analytics, FlagValue, PostHog, PostHogAppExt, PostHogElExt, SurveyStatus};
use rune::{App, AppSpec, Cx, El, Env, Key, KeyEvent, Runtime, col};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use support::{Project, wait_until};

const SIZE: (f32, f32) = (720., 520.);
const ID: &str = "survey-1";

fn survey() -> Value {
    json!({
        "id":ID, "type":"api", "name":"File export feedback", "schedule":"once",
        "current_iteration":2, "start_date":"2025-01-01T00:00:00Z",
        "appearance":{"displayThankYouMessage":true, "thankYouMessageHeader":"Thank you for your feedback!"},
        "questions":[{
            "type":"rating","id":"ease","question":"How easy was it to export your file?",
            "scale":5,"display":"number","lowerBoundLabel":"Very difficult","upperBoundLabel":"Very easy"
        }]
    })
}

fn project(definition: Value) -> Project {
    Project::with_surveys(
        move || json!({"surveys":[{"id":"unrelated","type":"unknown"},definition]}),
    )
}

fn view(analytics: &Analytics, cx: &mut Cx<Analytics>) -> El {
    col()
        .w_full()
        .h_full()
        .with_surveys(cx, analytics)
        .observe_all_presses(analytics)
}

fn runtime(options: PostHog) -> Runtime<Analytics> {
    at_size(options, SIZE)
}

fn at_size(options: PostHog, size: (f32, f32)) -> Runtime<Analytics> {
    let mut rt = App::new(AppSpec::new("Survey test", size, Analytics::default, view))
        .posthog(options)
        .headless_runtime_with_on_ready(size, Env::default());
    rt.frame(0.);
    rt
}

fn request(rt: &mut Runtime<Analytics>, expected: SurveyStatus) {
    assert!(rt.state.show_survey(ID));
    assert!(!rt.state.show_survey(ID));
    wait_until(|| {
        rt.frame(0.);
        !matches!(
            rt.state.survey_status(),
            SurveyStatus::Loading | SurveyStatus::Ready
        )
    });
    assert_eq!(rt.state.survey_status(), expected);
    rt.frame(0.);
}

fn key(rt: &mut Runtime<Analytics>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Default::default(),
    });
    rt.frame(0.);
}

fn received(rt: &Runtime<Analytics>, project: &Project) -> Vec<Value> {
    rt.state.flush_blocking();
    project.events()
}

fn element(rt: &Runtime<Analytics>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(key))
        .expect("missing control")
}

fn rect(rt: &Runtime<Analytics>, key: &str) -> [f32; 4] {
    element(rt, key).rect
}

#[test]
fn survey_font_is_scoped_to_the_card_and_reaches_rich_text_and_fields() {
    // Compare the actual shaped faces with native reference labels. This also
    // works on CI machines with only the bundled font available.
    const STACK: &str =
        r#""Missing Survey Face", "Courier New", "Liberation Mono", Menlo, "DejaVu Sans Mono""#;
    fn references(analytics: &Analytics, cx: &mut Cx<Analytics>) -> El {
        col()
            .w_full()
            .h_full()
            .child(rune::text("Host").key("host"))
            .child(
                rune::text("Reference")
                    .key("reference")
                    .font(rune::TextStyle::new(14., 500.).family(rune::Family::Named(STACK))),
            )
            .with_surveys(cx, analytics)
    }
    let mut s = survey();
    s["appearance"]["fontFamily"] = STACK.into();
    s["appearance"]["displayIntroScreen"] = true.into();
    s["appearance"]["introScreenHeader"] = "Start here".into();
    s["questions"] = json!([{
        "id":"feedback","type":"open","question":"Any thoughts?",
        "description":"<h3>Heading</h3><b>Rich text</b>","descriptionContentType":"html",
        "placeholder":"Type here"
    }]);
    let project = project(s);
    let spec = AppSpec::new("Survey fonts", SIZE, Analytics::default, references);
    let mut rt = App::new(spec)
        .posthog(project.options().surveys(true))
        .headless_runtime_with_on_ready(SIZE, Env::default());
    rt.frame(0.);
    let family =
        |rt: &Runtime<Analytics>, key: &str| element(rt, key).text_style.unwrap().family.unwrap();
    let host = family(&rt, "host");
    let reference = family(&rt, "reference");
    let check = |rt: &Runtime<Analytics>, labels: &[&str]| {
        let nodes = rt.elements();
        for label in labels {
            let node = nodes
                .iter()
                .find(|n| n.text.as_deref() == Some(label))
                .unwrap_or_else(|| panic!("missing label {label}"));
            assert_eq!(
                node.text_style.as_ref().unwrap().family.as_ref(),
                Some(&reference),
                "{label}"
            );
        }
        assert_eq!(family(rt, "host"), host);
    };
    request(&mut rt, SurveyStatus::Visible);
    check(&rt, &["Start here", "Get started"]);
    rt.click("ph-survey-submit");
    check(
        &rt,
        &[
            "Any thoughts?",
            "Heading",
            "Rich text",
            "Submit",
            "Survey by",
        ],
    );
    assert_eq!(family(&rt, "ph-survey-input"), reference);
    rt.click("ph-survey-input");
    rt.paste("OK");
    rt.click("ph-survey-submit");
    check(&rt, &["Thank you for your feedback!", "Close"]);
}

#[test]
fn rating_renders_once_and_sends_a_native_posthog_response() {
    let project = project(survey());
    let mut rt = runtime(
        project
            .options()
            .surveys(true)
            .autocapture(true)
            .heatmaps(true)
            .rage_clicks(true)
            .initial_screen("Export"),
    );
    request(&mut rt, SurveyStatus::Visible);
    let [x, y, w, h] = rect(&rt, "ph-survey-submit");
    assert_eq!([x, y, w, h], [415., 439., 250., 39.]);
    assert_eq!(rect(&rt, "ph-survey-close"), [670., 315., 38., 38.]);
    rt.click("ph-survey-submit");
    assert_eq!(rt.state.survey_status(), SurveyStatus::Visible);
    rt.click("ph-survey-rating-4");
    rt.click("ph-survey-submit");
    assert_eq!(rt.state.survey_status(), SurveyStatus::ThankYou);
    rt.click("ph-survey-submit");
    assert_eq!(rt.state.survey_status(), SurveyStatus::Idle);
    request(&mut rt, SurveyStatus::Ineligible);
    let events = received(&rt, &project);
    assert_eq!(
        events.iter().map(|e| &e["event"]).collect::<Vec<_>>(),
        ["$screen", "survey shown", "survey sent"]
    );
    let shown = &events[1]["properties"];
    let sent = &events[2]["properties"];
    assert_eq!(shown["$survey_id"], ID);
    assert!(shown["$set"]["$survey_last_seen_date"].is_string());
    assert_eq!(sent["$screen_name"], "Export");
    assert_eq!(sent["$survey_name"], "File export feedback");
    assert_eq!(sent["$survey_iteration"], 2);
    assert_eq!(sent["$survey_completed"], true);
    assert_eq!(sent["$survey_response_ease"], 4);
    assert_eq!(
        sent["$survey_questions"],
        json!([{"id":"ease","question":"How easy was it to export your file?"}])
    );
    assert_eq!(sent["$set"]["$survey_responded/survey-1/2"], true);
    assert_eq!(events[2]["session_id"], events[1]["session_id"]);
    assert!(events[2]["session_id"].is_string());
    assert!(uuid::Uuid::parse_str(sent["$survey_submission_id"].as_str().unwrap()).is_ok());
}

#[test]
fn optional_questions_and_changed_branches_only_send_the_current_path() {
    let mut survey = survey();
    survey["appearance"]["allowGoBack"] = true.into();
    survey["appearance"]["shuffleQuestions"] = true.into();
    survey["enable_partial_responses"] = true.into();
    survey["questions"] = json!([
        {"id":"choice","type":"single_choice","question":"Where?","choices":["Web","Desktop"],
         "branching":{"type":"response_based","responseValues":{"1":2}}},
        {"id":"why","type":"open","question":"Why?"},
        {"id":"sources","type":"multiple_choice","question":"Which ones?","choices":["A","B","C"]},
        {"id":"note","type":"open","question":"Anything else?","optional":true}
    ]);
    let project = project(survey);
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Visible);
    rt.click("ph-survey-choice-0");
    rt.click("ph-survey-submit");
    rt.click("ph-survey-input");
    key(&mut rt, Key::Text("  Browser  ".into()));
    rt.click("ph-survey-submit");
    rt.click("ph-survey-back");
    rt.click("ph-survey-back");
    rt.click("ph-survey-choice-1");
    rt.click("ph-survey-submit");
    rt.click("ph-survey-choice-0");
    rt.click("ph-survey-choice-1");
    rt.click("ph-survey-choice-0");
    rt.click("ph-survey-choice-2");
    rt.click("ph-survey-submit");
    rt.click("ph-survey-skip");
    rt.click("ph-survey-close");
    let events = received(&rt, &project);
    assert_eq!(events.len(), 6);
    let partial = &events[2]["properties"];
    assert_eq!(partial["$survey_response_why"], "Browser");
    let id = &partial["$survey_submission_id"];
    for e in &events[1..] {
        assert_eq!(e["event"], "survey sent");
        assert_eq!(&e["properties"]["$survey_submission_id"], id);
    }
    assert_eq!(partial["$survey_completed"], false);
    let final_props = &events.last().unwrap()["properties"];
    assert_eq!(final_props["$survey_completed"], true);
    assert_eq!(final_props["$survey_response_choice"], "Desktop");
    assert_eq!(final_props["$survey_response_sources"], json!(["B", "C"]));
    for name in ["$survey_response_note", "$survey_response_why"] {
        assert!(final_props.get(name).is_none());
    }
}

#[test]
fn dismissal_uses_the_iteration_and_no_answer_properties() {
    let mut definition = survey();
    definition["current_iteration"] = 0.into();
    let project = project(definition);
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Visible);
    rt.click("ph-survey-rating-2");
    key(&mut rt, Key::Escape);
    assert_eq!(rt.state.survey_status(), SurveyStatus::Idle);
    request(&mut rt, SurveyStatus::Ineligible);
    let events = received(&rt, &project);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1]["event"], "survey dismissed");
    let props = &events[1]["properties"];
    assert_eq!(props["$set"]["$survey_dismissed/survey-1"], true);
    assert!(props.get("$survey_response_ease").is_none());
}

#[test]
fn disabled_or_opted_out_makes_no_request_and_stale_responses_cannot_reopen() {
    let count = Arc::new(AtomicUsize::new(0));
    let attempts = count.clone();
    let (release, gate) = mpsc::channel();
    let server = Project::with_surveys(move || {
        if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
            let _ = gate.recv();
        }
        json!({"surveys":[survey()]})
    });
    let disabled = runtime(server.options());
    assert_eq!(disabled.state.survey_status(), SurveyStatus::Disabled);
    assert!(!disabled.state.show_survey(ID));
    let mut rt = runtime(server.options().surveys(true).opt_out_by_default(true));
    assert!(!rt.state.show_survey(ID));
    assert_eq!(count.load(Ordering::SeqCst), 0);
    rt.state.opt_in();
    assert!(rt.state.clone().show_survey(ID));
    wait_until(|| count.load(Ordering::SeqCst) > 0);
    rt.state.opt_out();
    release.send(()).unwrap();
    rt.state.opt_in();
    request(&mut rt, SurveyStatus::Visible);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    rt.state.opt_out();
    rt.frame(0.);
    assert!(rt.find("ph-survey-close").is_none());
    rt.state.opt_in();
    request(&mut rt, SurveyStatus::Visible);
    rt.state.identify("a-new-user");
    rt.frame(0.);
    assert!(rt.find("ph-survey-submit").is_none());
    request(&mut rt, SurveyStatus::Visible);
    rt.state.reset();
    rt.frame(0.);
    assert!(rt.find("ph-survey-close").is_none());
    rt.state.shutdown_blocking(None);
    assert!(!rt.state.show_survey(ID));
}

#[test]
fn variant_targeting_respects_all_flags_without_exposure_and_wait_periods_cross_surveys() {
    let mut targeted = survey();
    targeted["linked_flag_key"] = "editor".into();
    targeted["targeting_flag_key"] = "target".into();
    targeted["internal_targeting_flag_key"] = "internal".into();
    targeted["conditions"] = json!({"linkedFlagVariant":"treatment"});
    let mut repeat = targeted.clone();
    repeat["id"] = "repeat".into();
    repeat["internal_targeting_flag_key"] = "excluded".into();
    repeat["schedule"] = "always".into();
    repeat["conditions"]["seenSurveyWaitPeriodInDays"] = 1.into();
    let project = Project::with_surveys(move || json!({"surveys":[targeted,repeat]}));
    let options = |variant: &str, target: bool, internal: bool| {
        project.options().surveys(true).configure(|c| {
            c.bootstrap_feature_flags = Some(
                [
                    ("editor".into(), FlagValue::String(variant.to_owned())),
                    ("target".into(), FlagValue::Boolean(target)),
                    ("internal".into(), FlagValue::Boolean(internal)),
                    ("excluded".into(), FlagValue::Boolean(false)),
                ]
                .into_iter()
                .collect(),
            );
        })
    };
    request(
        &mut runtime(options("control", true, true)),
        SurveyStatus::Ineligible,
    );
    request(
        &mut runtime(options("treatment", false, true)),
        SurveyStatus::Ineligible,
    );
    request(
        &mut runtime(options("treatment", true, false)),
        SurveyStatus::Ineligible,
    );
    let mut rt = runtime(options("treatment", true, true));
    request(&mut rt, SurveyStatus::Visible);
    rt.click("ph-survey-close");
    assert!(rt.state.show_survey("repeat"));
    wait_until(|| {
        rt.frame(0.);
        rt.state.survey_status() != SurveyStatus::Loading
    });
    assert_eq!(rt.state.survey_status(), SurveyStatus::Ineligible);
    assert!(
        received(&rt, &project)
            .iter()
            .all(|e| e["event"].as_str().unwrap().starts_with("survey "))
    );
}

#[test]
fn missing_delayed_web_only_or_invalid_definitions_never_display() {
    let empty = Project::new();
    request(
        &mut runtime(empty.options().surveys(true)),
        SurveyStatus::Unavailable,
    );
    for (key, value, expected) in [
        ("archived", json!(true), SurveyStatus::Unavailable),
        (
            "start_date",
            json!("2999-01-01T00:00:00Z"),
            SurveyStatus::Unavailable,
        ),
        ("type", json!("popover"), SurveyStatus::Unsupported),
        (
            "conditions",
            json!({"url":"/dashboard"}),
            SurveyStatus::Unsupported,
        ),
        (
            "conditions",
            json!({"events":{"values":[{"name":"action"}]}}),
            SurveyStatus::Unsupported,
        ),
        (
            "questions",
            json!([{"type":"link","id":"q","question":"Go?","link":"file:///local"}]),
            SurveyStatus::Unsupported,
        ),
        (
            "questions",
            json!([{"type":"open","id":"q","question":"Why?","branching":{"type":"specific_question","index":0}}]),
            SurveyStatus::Unsupported,
        ),
        (
            "questions",
            json!([{"type":"open","question":"Missing ID"}]),
            SurveyStatus::Unsupported,
        ),
    ] {
        let mut d = survey();
        d[key] = value;
        let p = project(d);
        let mut rt = runtime(p.options().surveys(true));
        request(&mut rt, expected);
        assert!(rt.find("ph-survey-submit").is_none());
        assert!(received(&rt, &p).is_empty());
    }
}

#[test]
fn nps_zero_and_instant_submit_honor_privacy_and_repeatable_settings() {
    let mut d = survey();
    d["schedule"] = "always".into();
    d["appearance"] = json!({"whiteLabel":true,"displayThankYouMessage":false});
    d["questions"][0]["scale"] = 10.into();
    d["questions"][0]["skipSubmitButton"] = true.into();
    let project = project(d);
    let mut rt = runtime(project.options().surveys(true).configure(|c| {
        c.person_profiles = PersonProfiles::Never;
        c.before_send(|event| (event.event_name() != "survey shown").then_some(event));
    }));
    for value in [0, 10] {
        request(&mut rt, SurveyStatus::Visible);
        assert!(rt.find("ph-survey-submit").is_none());
        assert!(rt.find("ph-survey-brand").is_none());
        rt.click(&format!("ph-survey-rating-{value}"));
        assert_eq!(rt.state.survey_status(), SurveyStatus::Idle);
    }
    let events = received(&rt, &project);
    assert_eq!(events.len(), 2);
    for (event, value) in events.iter().zip([0, 10]) {
        assert_eq!(event["event"], "survey sent");
        assert_eq!(event["properties"]["$survey_response_ease"], value);
        assert!(event["properties"].get("$set").is_none());
    }
}

#[test]
fn suppression_survives_restart_and_is_scoped_to_person_and_iteration() {
    let dir = tempfile::tempdir().unwrap();
    let iteration = Arc::new(AtomicUsize::new(0));
    let active = iteration.clone();
    let project = Project::with_surveys(move || {
        let mut definition = survey();
        definition["current_iteration"] = active.load(Ordering::SeqCst).into();
        json!({"surveys":[definition]})
    });
    let app = || {
        runtime(project.options().surveys(true).configure(|c| {
            c.persistence = Persistence::Directory(dir.path().into());
            c.bootstrap_identified_id = Some("PRIVATE PERSON".into());
        }))
    };
    {
        let mut rt = app();
        request(&mut rt, SurveyStatus::Visible);
        rt.click("ph-survey-close");
        rt.state.shutdown_blocking(None);
    }
    let mut rt = app();
    request(&mut rt, SurveyStatus::Ineligible);
    iteration.store(1, Ordering::SeqCst);
    request(&mut rt, SurveyStatus::Visible);
    rt.click("ph-survey-close");
    rt.state.reset();
    rt.state.identify("other");
    assert_eq!(rt.state.get_distinct_id(), "other");
    request(&mut rt, SurveyStatus::Visible);
    for file in std::fs::read_dir(dir.path().join("posthog-rune-surveys")).unwrap() {
        let data = std::fs::read_to_string(file.unwrap().path()).unwrap();
        for secret in ["phc_test", "PRIVATE PERSON", "other", ID, "How easy"] {
            assert!(!data.contains(secret));
        }
    }
}

/// Run only against a disposable API survey with one numeric 1–5 rating.
/// This sends real events. The result still needs checking in Surveys.
#[test]
#[ignore = "submits a synthetic response to the explicitly configured PostHog project"]
fn hosted_api_survey() {
    use std::time::{Duration, Instant};
    let token = std::env::var("POSTHOG_PROJECT_TOKEN").expect("set POSTHOG_PROJECT_TOKEN");
    assert!(token.starts_with("phc_"), "use a project token");
    let id = std::env::var("POSTHOG_SURVEY_ID").expect("set POSTHOG_SURVEY_ID");
    let host = std::env::var("POSTHOG_HOST").expect("set POSTHOG_HOST");
    let (send, received) = mpsc::channel();
    let allowed = id.clone();
    let mut rt = runtime(
        PostHog::new(token)
            .host(host)
            .surveys(true)
            .configure(move |c| {
                c.persistence = Persistence::Memory;
                c.preload_feature_flags = true;
                c.bootstrap_anonymous_id =
                    Some(format!("rune-survey-test-{}", uuid::Uuid::new_v4()));
                c.before_send(move |mut event| {
                    if !matches!(event.event_name(), "survey shown" | "survey sent")
                        || event.properties().get("$survey_id")?.as_str()? != allowed
                    {
                        return None;
                    }
                    let _ = event.insert_prop("rune_survey_check", true);
                    let _ = event.insert_prop("$geoip_disable", true);
                    let _ = send.send((event.event_name().to_owned(), event.properties().clone()));
                    Some(event)
                });
            }),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while rt.state.get_feature_flags().is_none() {
        assert!(Instant::now() < deadline, "could not load project flags");
        rt.frame(0.);
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(rt.state.show_survey(&id));
    while matches!(
        rt.state.survey_status(),
        SurveyStatus::Loading | SurveyStatus::Ready
    ) {
        assert!(Instant::now() < deadline, "timed out fetching survey");
        rt.frame(0.);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(rt.state.survey_status(), SurveyStatus::Visible);
    rt.click("ph-survey-rating-4");
    rt.click("ph-survey-submit");
    let events: Vec<_> = received.try_iter().collect();
    assert_eq!(
        events
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["survey shown", "survey sent"]
    );
    let props = &events[1].1;
    assert_eq!(props["$survey_completed"], true);
    let qid = props["$survey_questions"][0]["id"].as_str().unwrap();
    assert_eq!(props[&format!("$survey_response_{qid}")], 4);
    println!(
        "Survey {id}, question {qid}, submission {}",
        props["$survey_submission_id"]
    );
    println!(
        "Drain: {:?}",
        rt.state.shutdown_blocking(Some(Duration::from_secs(15)))
    );
}

#[test]
fn targeted_survey_waits_for_preloaded_flags_without_a_second_request() {
    use std::time::Duration;
    use tiny_http::{Response, Server};
    let server = Server::http(("127.0.0.1", 0)).unwrap();
    let mut rt = runtime(
        PostHog::new("phc_test")
            .host(format!("http://{}", server.server_addr()))
            .surveys(true)
            .configure(|c| {
                c.persistence = Persistence::Memory;
                c.preload_feature_flags = true;
                c.bootstrap_feature_flags =
                    Some([("eligible".into(), FlagValue::Boolean(true))].into());
                c.request_timeout = Duration::from_secs(4);
                c.before_send(|_| None);
            }),
    );
    assert!(rt.state.show_survey(ID));
    let mut flags = None;
    let mut fetched = false;
    while !fetched || flags.is_none() {
        let mut req = server
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        match req.url().split('?').next().unwrap() {
            "/api/surveys/" => {
                let mut s = survey();
                s["targeting_flag_key"] = "eligible".into();
                req.respond(Response::from_string(json!({"surveys":[s]}).to_string()))
                    .unwrap();
                fetched = true;
            }
            "/flags/" => {
                assert!(flags.is_none());
                let data: Value = serde_json::from_reader(req.as_reader()).unwrap();
                assert_eq!(
                    data["person_properties"]["desktop_os"],
                    std::env::consts::OS
                );
                flags = Some(req);
            }
            "/array/phc_test/config" => req
                .respond(Response::from_string(r#"{"hasFeatureFlags":true}"#))
                .unwrap(),
            other => panic!("unexpected endpoint {other}"),
        }
    }
    for _ in 0..6 {
        rt.frame(0.);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(rt.state.survey_status(), SurveyStatus::Loading);
    flags
        .unwrap()
        .respond(Response::from_string(
            r#"{"featureFlags":{"eligible":true}}"#,
        ))
        .unwrap();
    wait_until(|| {
        rt.frame(0.);
        !matches!(
            rt.state.survey_status(),
            SurveyStatus::Loading | SurveyStatus::Ready
        )
    });
    assert_eq!(rt.state.survey_status(), SurveyStatus::Visible);
    assert!(server.try_recv().unwrap().is_none());

    // The Rust SDK clears all targeting and makes one automatic request on
    // reset. Its result must not admit a survey on the new identity.
    rt.state.reset();
    rt.frame(0.);
    assert_eq!(rt.state.survey_status(), SurveyStatus::Idle);
    for targeted in [false, true] {
        let mut req = server
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert!(req.url().starts_with("/flags/"));
        let data: Value = serde_json::from_reader(req.as_reader()).unwrap();
        assert_eq!(data["distinct_id"], rt.state.get_distinct_id());
        assert_eq!(
            data["person_properties"]["desktop_os"].as_str(),
            targeted.then_some(std::env::consts::OS)
        );
        req.respond(Response::from_string(
            r#"{"featureFlags":{"eligible":true}}"#,
        ))
        .unwrap();
    }
}

#[test]
fn no_impression_before_mount_and_cancel_does_not_record_a_dismissal() {
    let project = project(survey());
    let mut rt = App::new(AppSpec::new("No host", SIZE, Analytics::default, |_, _| {
        col()
    }))
    .posthog(project.options().surveys(true))
    .headless_runtime_with_on_ready(SIZE, Env::default());
    rt.frame(0.);
    assert!(rt.state.show_survey(ID));
    wait_until(|| {
        rt.frame(0.);
        rt.state.survey_status() == SurveyStatus::Ready
    });
    rt.state.cancel_survey();
    rt.frame(0.);
    assert_eq!(rt.state.survey_status(), SurveyStatus::Idle);
    assert!(received(&rt, &project).is_empty());
}

#[test]
fn long_survey_scrolls_on_small_windows_and_preserves_the_close_target() {
    let mut def = survey();
    def["questions"] = json!([{"id":"small","type":"single_choice","question":"Select an option.",
        "choices":["A","B","C","D","E","F","G","H"]}]);
    let project = project(def);
    let mut rt = at_size(project.options().surveys(true), (280., 220.));
    request(&mut rt, SurveyStatus::Visible);
    let close = rect(&rt, "ph-survey-close");
    assert!(close[1] >= 0. && close[0] + close[2] <= 280.);
    assert_eq!(rect(&rt, "ph-survey-content")[2], 240.);
    assert!(rt.try_click("ph-survey-submit").is_err());
    rt.click("ph-survey-choice-0");
    rt.update(|_, tx| tx.scroll_to_bottom_instant("ph-survey-content"));
    rt.frame(0.);
    assert_eq!(rect(&rt, "ph-survey-close"), close);
    rt.click("ph-survey-submit");
    assert_eq!(rt.state.survey_status(), SurveyStatus::ThankYou);
    rt.click("ph-survey-close");
    assert_eq!(
        received(&rt, &project)[1]["properties"]["$survey_response_small"],
        "A"
    );
}

#[test]
fn custom_choices_intro_and_keyboard_input_use_the_same_submission() {
    let mut d = survey();
    d["appearance"] = json!({"displayIntroScreen":true,"introScreenHeader":"Welcome",
        "introScreenButtonText":"Start","position":"middle_center","submitButtonColor":"#0070f3",
        "displayThankYouMessage":false});
    d["questions"] = json!([
        {"id":"custom","type":"single_choice","question":"Preferred device?",
         "hasOpenChoice":true,"choices":["Desktop","Other"]},
        {"id":"rating","type":"rating","display":"emoji","scale":2,"question":"Good?",
         "skipSubmitButton":true,"branching":{"type":"response_based","responseValues":{"positive":"end"}}},
        {"id":"feedback","type":"open","question":"Why not?"}
    ]);
    let project = project(d);
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Visible);
    let [x, y, w, h] = rect(&rt, "ph-survey-content");
    assert!((2. * x + w - SIZE.0).abs() <= 1. && (2. * y + h - SIZE.1).abs() <= 1.);
    rt.click("ph-survey-submit");
    rt.click("ph-survey-input");
    rt.ime(rune::Ime::Commit("Tablet".into()));
    rt.frame(0.);
    rt.click("ph-survey-submit");
    rt.click("ph-survey-rating-1");
    assert_eq!(rt.state.survey_status(), SurveyStatus::Idle);
    let events = received(&rt, &project);
    assert_eq!(events.len(), 2);
    let sent = &events[1]["properties"];
    assert_eq!(sent["$survey_response_custom"], "Tablet");
    assert_eq!(sent["$survey_response_rating"], 1);
    assert!(sent.get("$survey_response_feedback").is_none());
}

#[test]
fn other_can_be_cleared_with_escape_and_follows_the_selected_options() {
    let mut d = survey();
    d["questions"] = json!([{"id":"tools","type":"multiple_choice","question":"Which tools?",
        "choices":["Editor","Terminal","Other"],"hasOpenChoice":true}]);
    let project = project(d);
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Visible);
    rt.click("ph-survey-choice-2");
    key(&mut rt, Key::Text("discard".into()));
    key(&mut rt, Key::Escape);
    assert_eq!(rt.state.survey_status(), SurveyStatus::Visible);
    rt.click("ph-survey-choice-2");
    key(&mut rt, Key::Text("Browser".into()));
    rt.click("ph-survey-choice-1");
    rt.click("ph-survey-submit");
    let events = received(&rt, &project);
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[1]["properties"]["$survey_response_tools"],
        json!(["Terminal", "Browser"])
    );
}

#[test]
fn open_text_matches_js_length_rules_and_primary_return_submits() {
    let mut d = survey();
    d["questions"] = json!([{"id":"why","type":"open","question":"Why?",
        "validation":[{"type":"min_length","value":3},{"type":"max_length","value":6}]}]);
    let project = project(d);
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Visible);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Enter 3-6 characters"))
    );
    // An open question takes focus unless the definition disables it.
    rt.paste("🙂");
    rt.frame(0.);
    rt.click("ph-survey-submit");
    assert_eq!(rt.state.survey_status(), SurveyStatus::Visible);
    rt.update(|_, tx| tx.focus("ph-survey-input", false));
    rt.frame(0.);
    // Only four UTF-16 units remain. Pasting must not split a surrogate pair.
    rt.paste("a🙂b🙂");
    rt.frame(0.);
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: rune::Mods {
            cmd: true,
            ..Default::default()
        },
    });
    rt.frame(0.);
    assert_eq!(rt.state.survey_status(), SurveyStatus::ThankYou);
    let events = received(&rt, &project);
    assert_eq!(events[1]["properties"]["$survey_response_why"], "🙂a🙂b");
}

#[test]
fn enter_activates_focused_controls_and_desktop_text_can_decline_autofocus() {
    let mut d = survey();
    d["appearance"]["disableAutofocus"] = true.into();
    d["questions"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"comment","type":"open","question":"Why?"}));
    let project = project(d);
    let mut rt = at_size(project.options().surveys(true), (1024., 720.));
    request(&mut rt, SurveyStatus::Visible);
    rt.update(|_, tx| tx.focus("ph-survey-rating-2", true));
    rt.frame(0.);
    key(&mut rt, Key::Right);
    key(&mut rt, Key::Enter);
    rt.update(|_, tx| tx.focus("ph-survey-submit", true));
    rt.frame(0.);
    key(&mut rt, Key::Enter);
    assert_eq!(rect(&rt, "ph-survey-input")[3], 82.);
    key(&mut rt, Key::Text("ignored".into()));
    rt.click("ph-survey-input");
    key(&mut rt, Key::Text("feedback".into()));
    rt.click("ph-survey-submit");
    let events = received(&rt, &project);
    let props = &events[1]["properties"];
    assert_eq!(props["$survey_response_ease"], 3);
    assert_eq!(props["$survey_response_comment"], "feedback");
}

#[test]
fn cancelled_delay_cannot_resurrect_a_hidden_card_and_failures_can_retry() {
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let project = Project::with_surveys(move || {
        let mut d = survey();
        match calls.fetch_add(1, Ordering::SeqCst) {
            0 => return json!({"not_surveys":[]}),
            1 => d["appearance"]["surveyPopupDelaySeconds"] = 30.into(),
            _ => {}
        }
        json!({"surveys":[d]})
    });
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Failed);
    assert!(rt.state.show_survey(ID));
    wait_until(|| count.load(Ordering::SeqCst) == 2);
    rt.state.cancel_survey();
    request(&mut rt, SurveyStatus::Visible);
    assert_eq!(received(&rt, &project).len(), 1);
}

#[test]
fn delayed_popups_and_thank_you_timers_only_affect_their_own_presentation() {
    use std::time::{Duration, Instant};

    let mut def = survey();
    def["schedule"] = "always".into();
    def["appearance"]["surveyPopupDelaySeconds"] = 0.05.into();
    def["appearance"]["autoDisappear"] = true.into();
    let project = project(def);
    let mut reopened = runtime(project.options().surveys(true));
    let mut automatic = runtime(project.options().surveys(true));

    for rt in [&mut reopened, &mut automatic] {
        let start = Instant::now();
        request(rt, SurveyStatus::Visible);
        assert!(start.elapsed() >= Duration::from_millis(50));
        rt.click("ph-survey-rating-4");
        rt.click("ph-survey-submit");
        assert_eq!(rt.state.survey_status(), SurveyStatus::ThankYou);
    }

    // Close only the first card, then request the same survey again.
    reopened.click("ph-survey-close");
    request(&mut reopened, SurveyStatus::Visible);
    let deadline = Instant::now() + Duration::from_secs(10);
    while automatic.state.survey_status() == SurveyStatus::ThankYou {
        assert!(Instant::now() < deadline, "thank-you card stayed open");
        std::thread::sleep(Duration::from_millis(50));
        automatic.frame(0.);
        reopened.frame(0.);
    }
    assert_eq!(automatic.state.survey_status(), SurveyStatus::Idle);
    assert_eq!(reopened.state.survey_status(), SurveyStatus::Visible);
    automatic.state.flush_blocking();
    let events = received(&reopened, &project);
    assert_eq!(events.len(), 5);
    assert!(!events.iter().any(|e| e["event"] == "survey dismissed"));
}

#[test]
fn themed_link_waits_for_a_press_and_reports_the_action() {
    const URL: &str = "https://example.com/survey-guide";
    let mut def = survey();
    def["questions"] = json!([{"id":"docs","type":"link","question":"More?",
        "buttonText":"Read the guide","link":URL}]);
    def["appearance"] = json!({"position":"top_left","boxPadding":"12px 16px 18px 20px",
        "whiteLabel":true,"maxWidth":"340px","hideCancelButton":true});
    let project = project(def);
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Visible);
    assert_eq!(rect(&rt, "ph-survey-content")[..3], [30., 30., 340.]);
    let [x, _, width, _] = rect(&rt, "ph-survey-submit");
    assert_eq!([x, width], [51., 302.]);
    assert!(rt.find("ph-survey-close").is_none());
    assert!(rt.find("ph-survey-brand").is_none());
    assert!(rt.take_url_requests().is_empty());
    rt.click("ph-survey-submit");
    // Rune records requests without opening an external browser in headless mode.
    assert_eq!(rt.take_url_requests(), [URL]);
    assert_eq!(rt.state.survey_status(), SurveyStatus::Idle);
    let events = received(&rt, &project);
    assert_eq!(
        events[1]["properties"]["$survey_response_docs"],
        "link clicked"
    );
}

#[test]
fn shuffle_preserves_answer_ids_back_and_other_position() {
    let mut def = survey();
    def["appearance"] = json!({"displayIntroScreen":true,"introScreenHeader":"Start",
        "shuffleQuestions":true,"allowGoBack":true});
    def["questions"] = json!([
        {"id":"first","question":"Rating?","type":"rating","scale":5,"display":"number"},
        {"id":"second","question":"Pick one","type":"single_choice","choices":["A","B","Other"],
         "shuffleOptions":true,"hasOpenChoice":true}
    ]);
    let project = project(def);
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Visible);
    rt.click("ph-survey-submit");
    // Two entries must reverse, even when a shuffle initially kept the same order.
    let order = |rt: &Runtime<Analytics>| {
        let mut indices = [0, 1, 2];
        indices.sort_by_key(|i| rect(rt, &format!("ph-survey-choice-{i}"))[1] as i32);
        indices
    };
    assert_eq!(order(&rt), [1, 0, 2]);
    rt.click("ph-survey-choice-1");
    rt.click("ph-survey-submit");
    rt.click("ph-survey-back");
    assert_eq!(order(&rt), [1, 0, 2]);
    rt.click("ph-survey-submit");
    rt.click("ph-survey-rating-4");
    rt.click("ph-survey-submit");
    let events = received(&rt, &project);
    assert_eq!(events.len(), 2);
    let sent = &events[1]["properties"];
    assert_eq!(sent["$survey_response_first"], 4);
    assert_eq!(sent["$survey_response_second"], "B");
    assert_eq!(sent["$survey_questions"][0]["id"], "first");
    assert_eq!(sent["$survey_questions"][1]["id"], "second");
}

#[test]
fn html_descriptions_use_their_own_content_type_and_links_require_activation() {
    let mut def = survey();
    let url = "https://example.com/help?a=1&b=2";
    def["appearance"] = json!({
        "displayIntroScreen":true,"introScreenHeader":"Welcome",
        "introScreenDescription":"<u>literal</u> &amp; <img src='/survey-preview.png'>",
        "introScreenDescriptionContentType":"text",
        "displayThankYouMessage":true,"thankYouMessageHeader":"All done",
        "thankYouMessageDescription":"<a href='https://example.com/help?a=1&amp;b=2'><u>Read the documentation</u></a>",
        "thankYouMessageDescriptionContentType":"html"
    });
    def["questions"][0]["description"] = "<b>Thank</b> you &amp; <u>hello</u>!<script>no</script><br><a href='javascript:invalid()'>Plain</a>".into();
    let project = project(def);
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Visible);
    let key = "ph-survey-description-0";
    let description = |rt: &Runtime<Analytics>| element(rt, key).text.unwrap();
    assert_eq!(
        description(&rt),
        "<u>literal</u> &amp; <img src='/survey-preview.png'>"
    );
    assert!(!rt.state.survey_images_loading());
    rt.click("ph-survey-submit");
    assert_eq!(description(&rt), "Thank you & hello!\nPlain");
    assert!(!element(&rt, key).focusable);
    rt.click("ph-survey-rating-3");
    rt.click("ph-survey-submit");
    assert_eq!(description(&rt), "Read the documentation");
    assert!(rt.take_url_requests().is_empty());
    rt.click(key);
    assert_eq!(rt.take_url_requests(), [url]);
    assert_eq!(rt.state.survey_status(), SurveyStatus::ThankYou);
}

#[test]
fn images_load_once_on_the_visible_page_scale_and_fall_back_on_errors() {
    use std::time::Duration;
    use tiny_http::{Response, Server};
    let cdn = Server::http(("127.0.0.1", 0)).unwrap();
    let origin = format!("http://{}", cdn.server_addr());
    let mut def = survey();
    def["appearance"] = json!({"displayIntroScreen":true,"introScreenHeader":"Welcome",
        "allowGoBack":true,"shuffleQuestions":true,"displayThankYouMessage":true,
        "thankYouMessageDescription":format!("<img src='{origin}/missing' alt='Could not load'>")});
    def["questions"][0]["description"] = format!(
        "<a href='https://example.com/full'><img src='{origin}/chart' width='120' alt='Chart'></a>\
         <img src='{origin}/chart' height='37' alt='Copy'>"
    )
    .into();
    def["questions"][0]["branching"] = json!({"type":"specific_question","index":2});
    def["questions"].as_array_mut().unwrap().extend([
        json!({"type":"open","question":"Skipped","id":"skipped",
            "description":format!("<img src='{origin}/never'>")}),
        json!({"type":"rating","id":"more","question":"Continue?","scale":5,"display":"number"}),
    ]);
    let project = project(def);
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Visible);
    assert!(!rt.state.survey_images_loading());
    assert!(cdn.try_recv().unwrap().is_none());
    rt.click("ph-survey-submit");
    let next = || cdn.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
    let req = next();
    assert_eq!(req.url(), "/chart");
    assert!(
        !req.headers()
            .iter()
            .any(|h| h.field.equiv("Authorization") || h.field.equiv("Referer"))
    );
    assert!(rt.state.survey_images_loading());
    // A delayed download never blocks form input.
    rt.click("ph-survey-rating-4");
    req.respond(Response::from_data(
        include_bytes!("../docs/heatmap.png").as_slice(),
    ))
    .unwrap();
    let settle = |rt: &mut Runtime<Analytics>| {
        wait_until(|| {
            rt.frame(0.);
            !rt.state.survey_images_loading()
        });
        rt.frame(0.);
    };
    settle(&mut rt);
    let key = "ph-survey-description-0";
    let image = element(&rt, key);
    assert_eq!(image.role, "link");
    assert_eq!(image.label.as_deref(), Some("Chart"));
    assert_eq!(image.rect[2], 120.);
    assert!((image.rect[3] - 120. * 925. / 1400.).abs() < 1.);
    assert_eq!(rect(&rt, "ph-survey-description-1")[2..], [56., 37.]);
    assert!(rt.take_url_requests().is_empty());
    rt.click(key);
    assert_eq!(rt.take_url_requests(), ["https://example.com/full"]);
    rt.click("ph-survey-submit");
    rt.click("ph-survey-back");
    assert!(rt.find(key).is_some());
    assert!(!rt.state.survey_images_loading());
    rt.click("ph-survey-submit");
    rt.click("ph-survey-rating-2");
    rt.click("ph-survey-submit");
    let req = next();
    assert_eq!(req.url(), "/missing");
    req.respond(Response::empty(404)).unwrap();
    settle(&mut rt);
    assert_eq!(element(&rt, key).text.as_deref(), Some("Could not load"));
    assert!(cdn.try_recv().unwrap().is_none());
    let events = received(&rt, &project);
    assert_eq!(events[1]["properties"]["$survey_response_ease"], 4);
    assert!(!events.iter().any(|e| e.to_string().contains(&origin)));
}

#[test]
fn cancelled_image_download_cannot_update_a_replacement_or_request_another_image() {
    use std::time::Duration;
    use tiny_http::{Response, Server};
    let cdn = Server::http(("127.0.0.1", 0)).unwrap();
    let origin = format!("http://{}", cdn.server_addr());
    let mut first = survey();
    first["questions"][0]["description"] =
        format!("<img src='{origin}/pending' alt='Old image'><img src='{origin}/later'>").into();
    let mut second = survey();
    second["id"] = "another".into();
    second["questions"][0]["description"] = "Replacement".into();
    let project = Project::with_surveys(move || json!({"surveys":[first,second]}));
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Visible);
    let req = cdn.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
    assert_eq!(req.url(), "/pending");
    assert!(rt.state.survey_images_loading());
    rt.state.cancel_survey();
    assert!(!rt.state.survey_images_loading());
    assert!(rt.state.show_survey("another"));
    wait_until(|| {
        rt.frame(0.);
        rt.state.survey_status() == SurveyStatus::Visible
    });
    req.respond(Response::empty(404)).unwrap();
    assert!(
        cdn.recv_timeout(Duration::from_millis(150))
            .unwrap()
            .is_none()
    );
    rt.frame(0.);
    assert_eq!(
        element(&rt, "ph-survey-description-0").text.as_deref(),
        Some("Replacement")
    );
}

#[test]
fn inline_images_and_structured_text_render_without_turning_literal_markdown_into_links() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut def = survey();
    let svg = STANDARD.encode(r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="teal"/></svg>"#);
    def["questions"][0]["description"] = format!(
        "<img src='data:image/svg+xml;base64,{svg}' style='width: 50%' alt='Embedded'>\
        <img src='file:///nonexistent.jpg' alt='Local fallback'>\
        <img src='data:image/svg+xml,%3Csvg%20xmlns=%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width=%2240%22%20height=%2220%22%3E%3Crect%20width=%2240%22%20height=%2220%22%2F%3E%3C%2Fsvg%3E' alt='Encoded'>\
        <h3>Details</h3><ul><li>[literal](https://example.com)</li></ul>\
        <blockquote><em>Nested style</em></blockquote>\
        <pre>one\n~~~\n  [literal](https://example.com)</pre>"
    )
    .into();
    let project = project(def);
    let mut rt = runtime(project.options().surveys(true));
    request(&mut rt, SurveyStatus::Visible);
    wait_until(|| {
        rt.frame(0.);
        !rt.state.survey_images_loading()
    });
    rt.frame(0.);
    let picture = element(&rt, "ph-survey-description-0");
    assert_eq!(picture.role, "img");
    assert_eq!(picture.label.as_deref(), Some("Embedded"));
    assert_eq!(picture.rect[2], 125.);
    assert!((picture.rect[3] - 62.5).abs() <= 0.5);
    assert_eq!(
        element(&rt, "ph-survey-description-1").text.as_deref(),
        Some("Local fallback")
    );
    let encoded = element(&rt, "ph-survey-description-2");
    assert_eq!(encoded.role, "img");
    assert_eq!(encoded.rect[2..], [40., 20.]);
    assert_eq!(
        element(&rt, "ph-survey-description-3").text.as_deref(),
        Some("Details")
    );
    assert!(rt.elements().iter().any(|e| {
        e.text
            .as_deref()
            .is_some_and(|s| s.contains("[literal](https://example.com)"))
    }));
    assert!(rt.take_url_requests().is_empty());
}
