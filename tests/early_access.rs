#![cfg(feature = "early-access")]

mod support;
use posthog_rune::stateful::{CaptureOutcome, Persistence, PersonProfiles};
use posthog_rune::{
    Analytics, EarlyAccessCatalog as Catalog, EarlyAccessStage as Stage, PostHog, PostHogAppExt,
    PostHogElExt,
};
use rune::{App, AppSpec, Cx, El, Env, Key, KeyEvent, Runtime, col};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use support::{Project, wait_until};

const BETA: &str = "ferris-reactions";
const CONCEPT: &str = "draft-history";

fn catalog(origin: &str) -> Value {
    json!({"earlyAccessFeatures":[
        {"id":"1", "stage":"beta", "name":"Ferris reactions", "flagKey":BETA,
            "description":"Save your draft.", "imageUrl":format!("{origin}/preview.png"),
            "documentationUrl":"https://rustacean.net/", "payload":{"accent":"orange"},
            "assignee":{"name":"Ferris"}},
        {"id":"2", "stage":"concept", "name":"Draft history", "flagKey":CONCEPT},
        {"id":"3", "stage":"alpha", "name":"Compact", "flagKey":"compact",
            "documentationUrl":"javascript:alert()", "imageUrl":"file:///etc/hosts"},
        {"stage":"alpha", "name":"No flag", "flagKey":null},
        {"stage":"archived"}, {"stage":"draft"}, {"stage":"future"},
        {"stage":"general-availability","name":"Released", "flagKey":"released"}
    ]})
}

fn view(a: &Analytics, cx: &mut Cx<Analytics>) -> El {
    col()
        .w_full()
        .h_full()
        .with_early_access_features(cx, a)
        .observe_all_presses(a)
}

fn runtime(options: PostHog) -> Runtime<Analytics> {
    let size = (840., 910.);
    let mut rt = App::new(AppSpec::new("Early Access", size, Analytics::default, view))
        .posthog(options)
        .headless_runtime_with_on_ready(size, Env::default());
    rt.frame(0.);
    rt
}

fn element(rt: &Runtime<Analytics>, key: &str) -> Option<rune::ElementInfo> {
    rt.elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(key))
}

fn open(rt: &mut Runtime<Analytics>) {
    assert!(rt.state.show_early_access_features());
    assert!(!rt.state.show_early_access_features());
    wait_until(|| {
        rt.frame(0.);
        rt.state.get_early_access_features() != Catalog::Loading
            && !rt.state.early_access_images_loading()
    });
    rt.frame(0.);
}

#[test]
fn catalog_is_lazy_filtered_cached_and_explicitly_refreshable() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let project = Project::with_catalog(move |path, origin| {
        seen.lock().unwrap().push(path.to_owned());
        catalog(origin)
    });
    let rt = runtime(project.options().early_access(true));
    let a = &rt.state;
    assert_eq!(
        a.load_early_access_features(&[], true),
        Catalog::Ready(Arc::from([]))
    );
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(a.get_early_access_features(), Catalog::Loading);
    wait_until(|| a.get_early_access_features() != Catalog::Loading);
    let Catalog::Ready(items) = a.get_early_access_features() else {
        panic!("catalog failed")
    };
    assert_eq!(items.len(), 4);
    assert_eq!(items[0].payload["accent"], "orange");
    assert_eq!(items[0].assignee.as_ref().unwrap()["name"], "Ferris");
    assert_eq!(items[2].documentation_url, None);
    assert_eq!(items[2].image_url, None);
    assert_eq!(items[3].flag_key, None);
    assert!(!a.early_access_features_visible());
    let filter = [Stage::GeneralAvailability, Stage::Beta, Stage::Beta];
    assert_eq!(
        a.load_early_access_features(&filter, false),
        Catalog::Loading
    );
    wait_until(|| {
        a.load_early_access_features(&[Stage::Beta, Stage::GeneralAvailability], false)
            != Catalog::Loading
    });
    let Catalog::Ready(subset) = a.load_early_access_features(&filter, false) else {
        panic!()
    };
    assert_eq!(subset.len(), 2);
    assert_eq!(
        a.update_early_access_feature_enrollment("released", true),
        CaptureOutcome::Invalid
    );
    assert_eq!(a.reload_early_access_features(), Catalog::Loading);
    wait_until(|| a.get_early_access_features() != Catalog::Loading);
    let default = "/api/early_access_features/?token=phc_test&stage=alpha&stage=beta&stage=concept";
    assert_eq!(
        *requests.lock().unwrap(),
        [
            default,
            "/api/early_access_features/?token=phc_test&stage=beta&stage=general-availability",
            default
        ]
    );
    a.flush_blocking();
    assert!(project.events().is_empty());
}

#[test]
fn controls_update_person_and_actual_flags_without_exposures_or_passive_clicks() {
    let project = Project::with_catalog(|_, origin| catalog(origin));
    let mut rt = runtime(
        project
            .options()
            .early_access(true)
            .autocapture(true)
            .heatmaps(true)
            .rage_clicks(true),
    );
    open(&mut rt);
    assert_eq!(element(&rt, "ph-ea-image-0").unwrap().role, "img");
    assert_eq!(element(&rt, "ph-ea-doc-0").unwrap().role, "link");
    assert_eq!(element(&rt, "ph-ea-toggle-0").unwrap().role, "switch");
    assert!(element(&rt, "ph-ea-toggle-2").is_none());
    for expected in [true, false] {
        rt.click("ph-ea-toggle-0");
        assert_eq!(
            rt.state.early_access_feature_enrollment(BETA),
            Some(expected)
        );
        wait_until(|| {
            rt.state
                .flag(BETA)
                .is_some_and(|flag| flag.enabled == expected)
        });
        rt.frame(0.);
    }
    rt.click("ph-ea-coming-soon");
    rt.frame(0.);
    assert!(
        element(&rt, "ph-ea-toggle-0")
            .unwrap()
            .label
            .unwrap()
            .contains("Join waitlist")
    );
    rt.click("ph-ea-toggle-0");
    rt.frame(0.);
    assert_eq!(
        rt.state.early_access_feature_enrollment(CONCEPT),
        Some(true)
    );
    wait_until(|| rt.state.flag(CONCEPT).is_some_and(|f| !f.enabled));
    assert!(
        element(&rt, "ph-ea-toggle-0")
            .unwrap()
            .label
            .unwrap()
            .contains("Leave waitlist")
    );
    rt.click("ph-ea-toggle-0");
    rt.frame(0.);
    assert_eq!(
        rt.state.early_access_feature_enrollment(CONCEPT),
        Some(false)
    );
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Default::default(),
    });
    rt.frame(0.);
    assert!(!rt.state.early_access_features_visible());
    rt.state.flush_blocking();
    let events = project.events();
    assert_eq!(events.len(), 4);
    for (i, event) in events.iter().enumerate() {
        let (key, name, stage) = if i < 2 {
            (BETA, "Ferris reactions", "beta")
        } else {
            (CONCEPT, "Draft history", "concept")
        };
        assert_eq!(event["event"], "$feature_enrollment_update");
        assert_eq!(event["options"]["process_person_profile"], true);
        let props = &event["properties"];
        assert_eq!(props["$feature_flag"], key);
        assert_eq!(props["$feature_enrollment_stage"], stage);
        assert_eq!(props["$early_access_feature_name"], name);
        assert_eq!(props["$feature_enrollment"], i % 2 == 0);
        assert_eq!(
            props["$set"],
            json!({(format!("$feature_enrollment/{key}")): i%2==0})
        );
    }
}

/// Requires two dedicated 0% rollout flags. Only the beta should grant
/// access on enrollment. A fresh test person joins and leaves both.
#[test]
#[ignore = "writes enrollment events to a configured PostHog test project"]
fn hosted_early_access() {
    use std::time::Instant;
    let token = std::env::var("POSTHOG_PROJECT_TOKEN").expect("set POSTHOG_PROJECT_TOKEN");
    assert!(token.starts_with("phc_"), "use a project token");
    let host = std::env::var("POSTHOG_HOST").expect("set POSTHOG_HOST");
    let beta = std::env::var("POSTHOG_EARLY_ACCESS_BETA").expect("set POSTHOG_EARLY_ACCESS_BETA");
    let concept =
        std::env::var("POSTHOG_EARLY_ACCESS_CONCEPT").expect("set POSTHOG_EARLY_ACCESS_CONCEPT");
    let allowed = [beta.clone(), concept.clone()];
    let person = format!("rune-early-access-test-{}", uuid::Uuid::new_v4());
    println!("Test person {person}");
    let (send, received) = mpsc::channel();
    let mut rt = runtime(
        PostHog::new(token)
            .host(host)
            .early_access(true)
            .configure(move |c| {
                c.persistence = Persistence::Memory;
                c.bootstrap_identified_id = Some(person);
                c.preload_feature_flags = false;
                c.on_feature_flags(move |result| {
                    let _ = send.send(result.errors_loading);
                });
                c.before_send(move |mut event| {
                    if event.event_name() != "$feature_enrollment_update"
                        || !allowed.iter().any(|k| {
                            event
                                .properties()
                                .get("$feature_flag")
                                .is_some_and(|v| v == k)
                        })
                    {
                        return None;
                    }
                    let _ = event.insert_prop("rune_early_access_check", true);
                    let _ = event.insert_prop("$geoip_disable", true);
                    Some(event)
                });
            }),
    );
    let deadline = Instant::now() + Duration::from_secs(35);
    assert!(rt.state.show_early_access_features());
    while rt.state.get_early_access_features() == Catalog::Loading
        || rt.state.early_access_images_loading()
    {
        assert!(Instant::now() < deadline, "timed out fetching previews");
        std::thread::sleep(Duration::from_millis(20));
    }
    rt.frame(0.);
    let Catalog::Ready(items) = rt.state.get_early_access_features() else {
        panic!("could not fetch catalog")
    };
    let index = |key: &str, stage: Stage| {
        let i = items
            .iter()
            .filter(|item| (item.stage == Stage::Concept) == (stage == Stage::Concept))
            .position(|item| item.flag_key.as_deref() == Some(key) && item.stage == stage)
            .expect("test entry missing or wrong stage");
        format!("ph-ea-toggle-{i}")
    };
    let beta_control = index(&beta, Stage::Beta);
    let concept_control = index(&concept, Stage::Concept);
    let mut results = Vec::new();
    for (tab, control, key, next) in [
        ("ph-ea-previews", &beta_control, &beta, true),
        ("ph-ea-coming-soon", &concept_control, &concept, true),
        ("ph-ea-coming-soon", &concept_control, &concept, false),
        ("ph-ea-previews", &beta_control, &beta, false),
    ] {
        rt.click(tab);
        rt.frame(0.);
        rt.click(control);
        assert_eq!(rt.state.early_access_feature_enrollment(key), Some(next));
        rt.state.flush_blocking();
        let failed = received
            .recv_timeout(Duration::from_secs(20))
            .expect("no flag evaluation");
        rt.frame(0.);
        let gate = rt.state.flag(key).map(|f| f.enabled);
        println!("Choice {key} = {next}, flag {gate:?}, evaluation error {failed}");
        results.push((failed, gate));
    }
    println!(
        "Drain {:?}",
        rt.state.shutdown_blocking(Some(Duration::from_secs(15)))
    );
    assert_eq!(
        results,
        [
            (false, Some(true)),
            (false, Some(false)),
            (false, Some(false)),
            (false, Some(false))
        ]
    );
}

#[test]
fn direct_enrollment_does_not_require_a_catalog_or_send_a_second_event() {
    let project = Project::new();
    let rt = runtime(project.options().early_access(true));
    assert_eq!(
        rt.state.update_early_access_feature_enrollment(" ", true),
        CaptureOutcome::Invalid
    );
    assert!(matches!(
        rt.state.update_early_access_feature_enrollment(BETA, true),
        CaptureOutcome::Accepted { .. }
    ));
    wait_until(|| rt.state.flag(BETA).is_some_and(|f| f.enabled));
    rt.state.flush_blocking();
    let events = project.events();
    assert_eq!(events.len(), 1);
    let props = &events[0]["properties"];
    assert_eq!(props["$feature_flag"], BETA);
    assert_eq!(props["$set"]["$feature_enrollment/ferris-reactions"], true);
    assert!(props.get("$early_access_feature_name").is_none());
    assert!(props.get("$feature_enrollment_stage").is_none());
}

#[test]
fn disabled_opted_out_never_and_rejected_enrollments_respect_the_sdk() {
    let project = Project::with_catalog(|_, origin| catalog(origin));
    let disabled = runtime(project.options());
    assert_eq!(
        disabled.state.get_early_access_features(),
        Catalog::Disabled
    );
    assert!(!disabled.state.show_early_access_features());
    assert_eq!(
        disabled
            .state
            .update_early_access_feature_enrollment(BETA, true),
        CaptureOutcome::Disabled
    );
    let mut rt = runtime(
        project
            .options()
            .early_access(true)
            .opt_out_by_default(true)
            .configure(|c| {
                c.before_send(|_| None);
            }),
    );
    assert_eq!(rt.state.get_early_access_features(), Catalog::Disabled);
    assert!(!rt.state.show_early_access_features());
    assert_eq!(
        rt.state.update_early_access_feature_enrollment(BETA, true),
        CaptureOutcome::OptedOut
    );
    rt.state.opt_in();
    open(&mut rt);
    rt.click("ph-ea-toggle-0");
    rt.frame(0.);
    assert!(rt.elements().iter().any(|e| {
        e.text
            .as_deref()
            .is_some_and(|t| t.contains("Couldn’t save"))
    }));
    assert_eq!(rt.state.early_access_feature_enrollment(BETA), None);
    assert!(rt.state.flag(BETA).is_none());
    rt.state.opt_out();
    assert!(!rt.state.early_access_features_visible());
    rt.state.opt_in();
    rt.state.shutdown_blocking(None);
    assert_eq!(rt.state.get_early_access_features(), Catalog::Disabled);
    assert_eq!(
        rt.state.update_early_access_feature_enrollment(BETA, true),
        CaptureOutcome::Closed
    );
    let mut rt = runtime(
        project
            .options()
            .early_access(true)
            .configure(|c| c.person_profiles = PersonProfiles::Never),
    );
    open(&mut rt);
    assert!(element(&rt, "ph-ea-toggle-0").is_none());
    assert!(element(&rt, "ph-ea-doc-0").is_some());
    assert_eq!(
        rt.state.update_early_access_feature_enrollment(BETA, true),
        CaptureOutcome::Disabled
    );
    rt.click("ph-ea-close");
    assert!(!rt.state.early_access_features_visible());
    rt.state.flush_blocking();
    assert!(project.events().is_empty());
}

#[test]
fn selections_are_per_person_and_survive_a_restart_without_plaintext_ids() {
    let project = Project::new();
    let dir = tempfile::tempdir().unwrap();
    let app = || {
        runtime(project.options().early_access(true).configure(|c| {
            c.persistence = Persistence::Directory(dir.path().to_owned());
            c.bootstrap_identified_id = Some("test-person-ferris".to_owned());
        }))
    };
    {
        let rt = app();
        assert!(matches!(
            rt.state
                .update_early_access_feature_enrollment(CONCEPT, true),
            CaptureOutcome::Accepted { .. }
        ));
        rt.state.shutdown_blocking(None);
    }
    let rt = app();
    assert_eq!(
        rt.state.early_access_feature_enrollment(CONCEPT),
        Some(true)
    );
    rt.state.reset();
    assert_eq!(rt.state.early_access_feature_enrollment(CONCEPT), None);
    rt.state.identify("other-person");
    assert_eq!(rt.state.early_access_feature_enrollment(CONCEPT), None);
    let file = std::fs::read_dir(dir.path().join("posthog-rune-early-access"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let json = std::fs::read_to_string(file.path()).unwrap();
    for secret in ["phc_test", CONCEPT, "test-person-ferris"] {
        assert!(!json.contains(secret));
    }
}

#[test]
fn failed_request_retries_from_the_panel_and_empty_results_are_valid() {
    let count = std::sync::atomic::AtomicUsize::new(0);
    let project = Project::with_catalog(move |_, _| {
        if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            json!({"unexpected":[]})
        } else {
            json!({"earlyAccessFeatures":[]})
        }
    });
    let mut rt = runtime(project.options().early_access(true));
    open(&mut rt);
    assert_eq!(rt.state.get_early_access_features(), Catalog::Failed);
    rt.click("ph-ea-retry");
    wait_until(|| rt.state.get_early_access_features() != Catalog::Loading);
    rt.frame(0.);
    assert_eq!(
        rt.state.get_early_access_features(),
        Catalog::Ready(Arc::from([]))
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("No beta features available"))
    );
    rt.click("ph-ea-coming-soon");
    rt.frame(0.);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("No upcoming features"))
    );
    assert!(project.events().is_empty());
}

#[test]
fn identity_change_discards_late_results_and_coalesces_in_flight_reloads() {
    let (start, started) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let project = Project::with_catalog(move |_, _| {
        start.send(()).unwrap();
        let name = wait.recv_timeout(Duration::from_secs(4)).unwrap();
        json!({"earlyAccessFeatures":[{"name":name,"stage":"beta","flagKey":BETA}]})
    });
    let rt = runtime(project.options().early_access(true));
    assert!(rt.state.show_early_access_features());
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(rt.state.reload_early_access_features(), Catalog::Loading);
    rt.state.identify("new-person");
    assert!(!rt.state.early_access_features_visible());
    assert_eq!(rt.state.get_early_access_features(), Catalog::Loading);
    release.send("Old").unwrap();
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(rt.state.get_early_access_features(), Catalog::Loading);
    release.send("New").unwrap();
    wait_until(|| rt.state.get_early_access_features() != Catalog::Loading);
    let Catalog::Ready(items) = rt.state.get_early_access_features() else {
        panic!()
    };
    assert_eq!(items[0].name, "New");
    assert!(started.try_recv().is_err());
}

#[test]
fn custom_state_observes_catalog_selection_and_flag_updates_on_the_rune_thread() {
    #[derive(Default)]
    struct AppState {
        analytics: Analytics,
        callbacks: usize,
        enabled: bool,
    }
    impl posthog_rune::PostHogState for AppState {
        fn analytics(&mut self) -> &mut Analytics {
            &mut self.analytics
        }
        fn on_early_access_changed(&mut self, _: &mut rune::Tx) {
            self.callbacks += 1;
        }
        fn on_flags_changed(&mut self, _: &mut rune::Tx) {
            self.enabled = self.analytics.flag(BETA).is_some_and(|f| f.enabled);
        }
    }
    let size = (640., 600.);
    let project = Project::with_catalog(|path, _| {
        let name = if path.ends_with("stage=beta") {
            "Updated"
        } else {
            "Old name"
        };
        json!({"earlyAccessFeatures":[{"stage":"beta","name":name,"flagKey":BETA}]})
    });
    let spec = AppSpec::new("Callbacks", size, AppState::default, |_, _| col());
    let mut rt = App::new(spec)
        .posthog(project.options().early_access(true))
        .headless_runtime_with_on_ready(size, Env::default());
    rt.frame(0.);
    assert_eq!(
        rt.state.analytics.get_early_access_features(),
        Catalog::Loading
    );
    wait_until(|| {
        rt.frame(0.);
        rt.state.callbacks == 1
    });
    assert_eq!(
        rt.state
            .analytics
            .load_early_access_features(&[Stage::Beta], false),
        Catalog::Loading
    );
    wait_until(|| {
        rt.frame(0.);
        rt.state.callbacks == 2
    });
    rt.state
        .analytics
        .update_early_access_feature_enrollment(BETA, true);
    wait_until(|| {
        rt.frame(0.);
        rt.state.enabled && rt.state.callbacks == 3
    });
    rt.state.analytics.flush_blocking();
    assert_eq!(
        project.events()[0]["properties"]["$early_access_feature_name"],
        "Updated"
    );
}

#[test]
fn images_are_visible_tab_only_and_late_downloads_cannot_reopen_a_closed_panel() {
    use tiny_http::{Response, Server};
    let images = Server::http(("127.0.0.1", 0)).unwrap();
    let src = format!("http://{}/preview.png", images.server_addr());
    let project = Project::with_catalog(move |_, _| {
        json!({"earlyAccessFeatures":[
            {"name":"Draft history", "stage":"concept", "flagKey":CONCEPT, "imageUrl":src}
        ]})
    });
    let mut rt = runtime(project.options().early_access(true));
    open(&mut rt);
    assert!(images.try_recv().unwrap().is_none());
    rt.click("ph-ea-coming-soon");
    assert!(rt.state.early_access_images_loading());
    let req = images
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();
    assert_eq!(req.url(), "/preview.png");
    assert!(req.headers().iter().all(|h| !h.field.equiv("Referer")
        && !h.field.equiv("Authorization")
        && !h.value.as_str().contains("phc_test")));
    rt.state.hide_early_access_features();
    assert!(!rt.state.early_access_images_loading());
    req.respond(Response::from_data(
        include_bytes!("../docs/heatmap.png").as_slice(),
    ))
    .unwrap();
    open(&mut rt);
    assert!(element(&rt, "ph-ea-image-0").is_none());
    rt.click("ph-ea-coming-soon");
    let req = images
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();
    req.respond(Response::empty(404)).unwrap();
    wait_until(|| !rt.state.early_access_images_loading());
    rt.frame(0.);
    assert!(element(&rt, "ph-ea-image-0").is_none());
    assert!(element(&rt, "ph-ea-toggle-0").is_some());
    assert!(project.events().is_empty());
}

#[test]
fn a_reset_in_before_send_cannot_enroll_the_next_person() {
    let project = Project::new();
    let client = Arc::new(Mutex::new(None::<Analytics>));
    let in_hook = client.clone();
    let rt = runtime(project.options().early_access(true).configure(|c| {
        c.before_send(move |event| {
            if event.event_name() == "$feature_enrollment_update" {
                in_hook.lock().unwrap().take().unwrap().reset();
            }
            Some(event)
        });
    }));
    *client.lock().unwrap() = Some(rt.state.clone());
    let previous = rt.state.get_distinct_id();
    let outcome = rt.state.update_early_access_feature_enrollment(BETA, true);
    assert!(matches!(outcome, CaptureOutcome::Accepted { .. }));
    assert_ne!(previous, rt.state.get_distinct_id());
    assert_eq!(rt.state.early_access_feature_enrollment(BETA), None);
    rt.state.reload_feature_flags();
    wait_until(|| rt.state.flag("editor").is_some());
    assert!(rt.state.flag(BETA).is_none());
    rt.state.flush_blocking();
    assert_eq!(project.events()[0]["distinct_id"], previous);
}
