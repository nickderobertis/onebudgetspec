//! The measured types through the public API: a link's rules, what each type writes and
//! reads, where a link comes from, and every refusal of a figures document.

use std::path::PathBuf;

use onebudgetspec_core::comparison::BudgetRun;
use onebudgetspec_core::measured::{
    BudgetExtras, Extras, Figure, FiguresDocument, Link, MeasuredList, MeasuredReport, MeasuredRun,
    SavedAnalysis, read_figures,
};
use onebudgetspec_core::{Budget, BudgetsFile, CheckReport, ListReport, load};
use serde_json::{Value, json};

#[test]
fn a_link_is_an_http_or_https_address_with_a_host_and_a_short_label() {
    let link = Link::new("HTTPS://dashboards.example.test/a?b=c", "Dashboard").unwrap();
    assert_eq!(link.url(), "HTTPS://dashboards.example.test/a?b=c");
    assert_eq!(link.label(), "Dashboard");
    assert!(Link::new("http://x.test", "x").is_ok());
    for url in [
        "https://user:secret@x.test:8080/a?b=c#d",
        "https://[::1]:8080/",
        "https://x.test:/a",
        "https://x.test?a@b:c",
    ] {
        assert!(Link::new(url, "x").is_ok(), "{url}");
    }
    let long_url = format!("https://x.test/{}", "a".repeat(2048));
    for (url, label, reason) in [
        ("dashboards.example.test", "x", "has no scheme"),
        ("ftp://x.test", "x", "has the scheme ftp"),
        ("javascript://x.test", "x", "has the scheme javascript"),
        ("https://", "x", "names no host"),
        ("https:///path", "x", "names no host"),
        ("https://?query", "x", "names no host"),
        ("https://#fragment", "x", "names no host"),
        ("https://:8080/a", "x", "names no host"),
        ("https://user@/path", "x", "names no host"),
        ("https://user@:80", "x", "names no host"),
        ("https://a@b@x.test", "x", "more than one @"),
        ("https://[::1/a", "x", "never closes"),
        ("https://x]y.test", "x", "bracket outside"),
        ("https://x.test:80a", "x", "port that is not a number"),
        ("https://x.test:80:81", "x", "port that is not a number"),
        (long_url.as_str(), "x", "longer than 2048"),
        ("https://x.test/a b", "x", "whitespace"),
        ("https://x.test", " ", "empty label"),
        (
            "https://x.test",
            "a label longer than forty characters, by far",
            "longer than 40",
        ),
        ("https://x.test", "tab\there", "control character"),
    ] {
        let error = Link::new(url, label).unwrap_err();
        assert!(error.to_string().contains(reason), "{url}: {error}");
    }
    // Read from JSON, it is held to the same rules.
    assert!(serde_json::from_value::<Link>(json!({"url": "ftp://x.test", "label": "x"})).is_err());
    assert!(
        serde_json::from_value::<Link>(json!({"url": "https://x.test", "label": "x", "extra": 1}))
            .is_err()
    );
}

/// The cases every way in holds a link and a `measured_at` to: this file's tests hold the
/// binary's readers to them, and each SDK's reporter tests hold its own checks to them.
fn measured_values() -> Value {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/measured-values.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// The schema states `Link::new`'s rules, so the SDKs' reporters can hold a link to them
/// from the generated schema: the two agree with every shared case, and on the lengths.
#[test]
fn the_link_schema_accepts_exactly_what_link_new_accepts() {
    let schema = serde_json::to_value(schemars::schema_for!(Link)).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let long_url = format!("https://x.test/{}", "a".repeat(2033));
    let longer_url = format!("https://x.test/{}", "a".repeat(2034));
    let shared = measured_values()["links"].as_array().unwrap().clone();
    let lengths = [
        json!({"url": long_url, "label": "x", "valid": true}),
        json!({"url": longer_url, "label": "x", "valid": false}),
    ];
    for case in shared.iter().chain(&lengths) {
        let (url, label) = (
            case["url"].as_str().unwrap(),
            case["label"].as_str().unwrap(),
        );
        let valid = case["valid"].as_bool().unwrap();
        assert_eq!(
            Link::new(url, label).is_ok(),
            valid,
            "Link::new {url:?} {label:?}"
        );
        let link = json!({"url": url, "label": label});
        assert_eq!(
            validator.is_valid(&link),
            valid,
            "the schema {url:?} {label:?}"
        );
        let figures = json!({"figures": [{"id": "x", "value": 1, "link": link}]});
        let read = read_figures(figures.to_string().as_bytes());
        assert_eq!(read.is_ok(), valid, "read_figures {url:?} {label:?}");
    }
}

/// A figure's `measured_at`, read as a result file's is, accepts exactly the shared cases.
#[test]
fn a_measured_at_is_read_as_every_shared_case_states() {
    for case in measured_values()["measured_at"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        let figures = json!({"figures": [{"id": "x", "value": 1, "measured_at": text}]});
        let read = read_figures(figures.to_string().as_bytes());
        assert_eq!(
            read.is_ok(),
            case["valid"].as_bool().unwrap(),
            "{text:?}: {read:?}"
        );
    }
}

#[test]
fn extras_and_budget_extras_default_to_none_and_commit_related() {
    let extras = Extras::default();
    assert!(extras.is_empty());
    assert_eq!(extras.sample_range(), None);
    let mut extras = Extras::default();
    extras.samples = vec![3.0, 1.5, 2.0];
    assert!(!extras.is_empty());
    assert_eq!(extras.sample_range(), Some((1.5, 3.0)));
    let budget = BudgetExtras::default();
    assert!(budget.commit_related);
    assert_eq!(budget.link, None);
    assert!(SavedAnalysis::default().is_empty());
}

fn saved_report() -> Value {
    json!({
        "schema_version": 1,
        "results": [{
            "id": "p95", "file": "budgets.yaml", "labels": [], "unit": "ms", "direction": "max",
            "threshold": 15.0, "verdict": "over", "actual": 16.0, "headroom": -1.0,
            "headroom_percent": -6.666_666_666_666_667, "detail": null, "error": null,
            "started_at": "2026-01-02T03:04:05Z", "ended_at": "2026-01-02T03:04:06Z",
            "host": {"load1": null, "cpus": 2, "mem_available_mib": null, "conditions": {}},
        }],
    })
}

#[test]
fn a_report_without_extras_writes_today_s_document_and_setting_empty_extras_removes_them() {
    let today: CheckReport = serde_json::from_value(saved_report()).unwrap();
    let mut report = MeasuredReport::new(today.clone());
    assert_eq!(
        serde_json::to_string_pretty(&report).unwrap(),
        serde_json::to_string_pretty(&today).unwrap()
    );
    let mut extras = Extras::default();
    extras.samples = vec![14.0, 12.0];
    report.set_extras("budgets.yaml", "p95", extras.clone());
    assert_eq!(report.extras("budgets.yaml", "p95"), Some(&extras));
    let written = serde_json::to_value(&report).unwrap();
    assert_eq!(written["results"][0]["samples"], json!([14.0, 12.0]));
    let read: MeasuredReport = serde_json::from_value(written.clone()).unwrap();
    assert_eq!(read, report);
    // Today's type reads it, leaving the samples out.
    assert_eq!(
        serde_json::from_value::<CheckReport>(written).unwrap(),
        today
    );
    report.set_extras("budgets.yaml", "p95", Extras::default());
    assert_eq!(report.extras("budgets.yaml", "p95"), None);
    assert_eq!(report.exit_code(), 1);
}

#[test]
fn a_run_keeps_every_addition_and_a_result_s_link_wins_over_its_budget_s() {
    let report: CheckReport = serde_json::from_value(saved_report()).unwrap();
    let catalog = json!({"schema_version": 1, "budgets": [{
        "id": "p95", "file": "budgets.yaml", "description": null, "labels": [],
        "measure": "reported", "command": ["node", "p95.js"], "unit": "ms", "direction": "max",
        "threshold": 15.0, "timeout_seconds": null,
    }]});
    let list: ListReport = serde_json::from_value(catalog).unwrap();
    let today = BudgetRun {
        schema_version: 1,
        repository: "example/widgets".into(),
        head_sha: "cccc".into(),
        base_ref: "main".into(),
        run_id: "run-1".into(),
        run_url: "https://ci.example.test/1".into(),
        attempt: 1,
        completed_at: "2026-01-02T03:05:00Z".into(),
        catalog: list.budgets.clone(),
        results: report.clone(),
        unavailable: Vec::new(),
        enforcement_exclude_labels: Vec::new(),
        result_notes: Vec::new(),
    };
    let mut run = MeasuredRun::new(today.clone());
    assert_eq!(
        serde_json::to_string(&run).unwrap(),
        serde_json::to_string(&today).unwrap()
    );
    assert_eq!(run.link("budgets.yaml", "p95"), None);
    let budget_link = Link::new("https://dashboards.example.test/p95", "Dashboard").unwrap();
    let mut budget = BudgetExtras::default();
    budget.commit_related = false;
    budget.link = Some(budget_link.clone());
    run.set_budget_extras("budgets.yaml", "p95", budget.clone());
    assert_eq!(run.link("budgets.yaml", "p95"), Some(&budget_link));
    let result_link = Link::new("https://reports.example.test/1", "Report").unwrap();
    let mut extras = Extras::default();
    extras.link = Some(result_link.clone());
    run.set_extras("budgets.yaml", "p95", extras);
    assert_eq!(run.link("budgets.yaml", "p95"), Some(&result_link));
    let mut analysis = SavedAnalysis::default();
    analysis.min_measurements = Some(7);
    run.analysis = Some(analysis);

    let written = serde_json::to_value(&run).unwrap();
    assert_eq!(written["analysis"], json!({"min_measurements": 7}));
    assert_eq!(written["catalog"][0]["commit_related"], false);
    let read: MeasuredRun = serde_json::from_value(written.clone()).unwrap();
    assert_eq!(read, run);
    assert_eq!(read.budget_extras("budgets.yaml", "p95"), Some(&budget));
    // A saved analysis is read back only with its values in the configuration's ranges, and
    // the schema the SDKs validate a saved run with states the same ranges.
    let schema = serde_json::to_value(schemars::schema_for!(SavedAnalysis)).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&written["analysis"]));
    assert!(validator.is_valid(&json!({"confidence": 0.5, "min_noise_ratio": 0.01})));
    for (key, value, reason) in [
        ("min_noise_ratio", json!(-1.0), "is not above 0"),
        ("noise_floor_percent", json!(0.0), "is not above 0"),
        ("confidence", json!(1.5), "is not between 0 and 1"),
        ("min_measurements", json!(1), "is under 2"),
        ("min_measurements_after", json!(0), "is under 2"),
        ("confidence", json!(0.0), "is not between 0 and 1"),
        ("confidence", json!(1.0), "is not between 0 and 1"),
    ] {
        assert!(
            !validator.is_valid(&json!({ key: value })),
            "the schema accepts {key} {value}"
        );
        let mut stated = written.clone();
        stated["analysis"] = json!({ key: value });
        let error = serde_json::from_value::<MeasuredRun>(stated).unwrap_err();
        assert!(
            error.to_string().contains(&format!("analysis.{key} "))
                && error.to_string().contains(reason),
            "{key}: {error}"
        );
    }
    assert_eq!(serde_json::from_value::<BudgetRun>(written).unwrap(), today);

    // An empty analysis is left out, and the defaults remove what was set.
    run.analysis = Some(SavedAnalysis::default());
    run.set_budget_extras("budgets.yaml", "p95", BudgetExtras::default());
    run.set_extras("budgets.yaml", "p95", Extras::default());
    assert_eq!(
        serde_json::to_string(&run).unwrap(),
        serde_json::to_string(&today).unwrap()
    );

    // A run from a report and a list keeps both their extras.
    let mut measured = MeasuredReport::new(report);
    let mut sampled = Extras::default();
    sampled.samples = vec![15.5];
    measured.set_extras("budgets.yaml", "p95", sampled.clone());
    let mut listed = MeasuredList::new(list);
    listed.set_budget_extras("budgets.yaml", "p95", budget.clone());
    assert_eq!(listed.budget_extras("budgets.yaml", "p95"), Some(&budget));
    let joined = MeasuredRun::from_parts(today, measured, listed);
    assert_eq!(joined.budget_extras("budgets.yaml", "p95"), Some(&budget));
    assert_eq!(joined.extras("budgets.yaml", "p95"), Some(&sampled));
    assert_eq!(joined.run.catalog.len(), 1);
}

#[test]
fn every_malformed_figures_document_is_refused_naming_the_figure() {
    for (text, reason) in [
        ("not json", "not valid JSON"),
        ("[]", "an array rather than a JSON object"),
        (r#"{"figures": [], "extra": 1}"#, "unknown key \"extra\""),
        (r#"{"figure": []}"#, "unknown key \"figure\""),
        ("{}", "no \"figures\" array"),
        (
            r#"{"figures": [3]}"#,
            "figures[0] (\"\"): a number rather than an object",
        ),
        (r#"{"figures": [{"value": 1}]}"#, "it has no \"id\""),
        (
            r#"{"figures": [{"id": 7, "value": 1}]}"#,
            "\"id\" is a number",
        ),
        (
            r#"{"figures": [{"id": "a"}]}"#,
            "figures[0] (\"a\"): the figure has no \"value\"",
        ),
        (
            r#"{"figures": [{"id": "a", "value": 1, "detail": 2}]}"#,
            "\"detail\" is a number",
        ),
        (
            r#"{"figures": [{"id": "a", "value": 1, "samples": 2}]}"#,
            "rather than an array of numbers",
        ),
        (
            r#"{"figures": [{"id": "a", "value": 1, "measured_at": 2}]}"#,
            "rather than an RFC 3339 string",
        ),
        (
            r#"{"figures": [{"id": "a", "value": 1, "link": "x"}]}"#,
            "rather than an object of url and label",
        ),
        (
            r#"{"figures": [{"id": "a", "value": 1, "link": {"url": "https://x.test"}}]}"#,
            "it has no \"label\"",
        ),
        (
            r#"{"figures": [{"id": "a", "value": 1, "link": {"url": 1, "label": "x"}}]}"#,
            "its \"url\" is a number",
        ),
        (
            r#"{"figures": [{"id": "a", "value": 1, "link": {"url": "https://x.test", "label": "x", "at": 1}}]}"#,
            "a link holds only url and label",
        ),
    ] {
        let error = read_figures(text.as_bytes()).unwrap_err().to_string();
        assert!(error.contains(reason), "{text}: {error}");
    }
    let figures = read_figures(
        br#"{"figures": [{"id": "a", "value": 1, "samples": null, "detail": null, "measured_at": null, "link": null}]}"#,
    )
    .unwrap();
    assert_eq!(figures, [Figure::new("a", 1.0)]);
}

#[test]
fn recording_refuses_an_unknown_budget_and_a_non_finite_sample() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budgets.yaml");
    std::fs::write(
        &path,
        "schema_version: 1\nbudgets:\n  - id: score\n    measure: reported\n    command: [node, score.js]\n    unit: points\n    direction: min\n    threshold: 90\n",
    )
    .unwrap();
    let budgets = load(&[PathBuf::from(&path)], false).unwrap();
    let selected = budgets.all();
    let mut figure = Figure::new("score", 92.0);
    figure.extras.samples = vec![91.0, f64::INFINITY];
    let error = selected.record_measured(&[figure]).unwrap_err();
    assert_eq!((error.index, error.id.as_str()), (0, "score"));
    assert!(error.reason.contains("samples[1] inf"), "{error}");
    assert!(
        error.to_string().contains("nothing was recorded"),
        "{error}"
    );
    let error = selected
        .record_measured(&[Figure::new("missing", 1.0)])
        .unwrap_err();
    assert!(error.reason.contains("no selected budget"), "{error}");
    let report = selected.record_measured(&[]).unwrap();
    assert!(report.report.results.is_empty());
}

/// Today's `Budget` and `BudgetsFile`, deserialized directly rather than through `load`,
/// read a budget carrying `commit_related` and `link` as the budget without them, and still
/// refuse any other unknown member, an addition of the wrong shape and a link `load` refuses.
#[test]
fn today_s_budget_and_budgets_file_read_the_additions_and_leave_them_out() {
    let plain = json!({
        "id": "p95", "measure": "reported", "command": ["node", "p95.js"], "unit": "ms",
        "direction": "max", "threshold": 15.0,
    });
    let mut added = plain.clone();
    added["commit_related"] = json!(false);
    added["link"] = json!({"url": "https://dash.example.test/p95", "label": "Dashboard"});
    let budget: Budget = serde_json::from_value(plain.clone()).unwrap();
    assert_eq!(
        serde_json::from_value::<Budget>(added.clone()).unwrap(),
        budget
    );
    let file = |budget: &Value| json!({"schema_version": 1, "budgets": [budget]});
    let today: BudgetsFile = serde_json::from_value(file(&plain)).unwrap();
    assert_eq!(today.budgets, vec![budget]);
    assert_eq!(
        serde_json::from_value::<BudgetsFile>(file(&added)).unwrap(),
        today
    );
    // The same as YAML, the form a budgets file is written in.
    let yaml = "schema_version: 1\nbudgets:\n  - id: p95\n    measure: reported\n    \
        command: [node, p95.js]\n    unit: ms\n    direction: max\n    threshold: 15\n    \
        commit_related: false\n    link: {url: \"https://dash.example.test/p95\", label: Dashboard}\n";
    assert_eq!(serde_saphyr::from_str::<BudgetsFile>(yaml).unwrap(), today);
    for (key, value) in [
        ("owner", json!("me")),
        ("commit_related", json!("no")),
        ("link", json!("https://dash.example.test/p95")),
        (
            "link",
            json!({"url": "https://dash.example.test/p95", "label": "D", "extra": 1}),
        ),
        (
            "link",
            json!({"url": "ftp://dash.example.test/p95", "label": "D"}),
        ),
        (
            "link",
            json!({"url": "https://dash.example.test/p95", "label": "a".repeat(41)}),
        ),
    ] {
        let mut refused = plain.clone();
        refused[key] = value;
        let error = serde_json::from_value::<Budget>(refused.clone()).unwrap_err();
        if key == "owner" {
            assert!(error.to_string().contains("owner"), "{error}");
        }
        if refused[key]["url"]
            .as_str()
            .is_some_and(|url| url.starts_with("ftp"))
        {
            assert!(error.to_string().contains("budget \"p95\""), "{error}");
            assert!(error.to_string().contains("scheme ftp"), "{error}");
        }
        assert!(serde_json::from_value::<BudgetsFile>(file(&refused)).is_err());
    }
}

/// The generated Python model dumps an absent addition as `null`; reading it back is reading
/// no addition, so a document that SDK loaded and saved again is not refused.
#[test]
fn an_addition_dumped_as_null_reads_as_absent() {
    let mut report = saved_report();
    for (key, value) in [
        ("samples", Value::Null),
        ("measured_at", Value::Null),
        ("link", Value::Null),
    ] {
        report["results"][0][key] = value;
    }
    let read: MeasuredReport = serde_json::from_value(report).unwrap();
    assert_eq!(read.extras("budgets.yaml", "p95"), None);
    let list = json!({"schema_version": 1, "budgets": [{
        "id": "p95", "file": "budgets.yaml", "description": null, "labels": [],
        "measure": "reported", "command": ["node", "p95.js"], "unit": "ms", "direction": "max",
        "threshold": 15.0, "timeout_seconds": null, "commit_related": null, "link": null,
    }]});
    let read: MeasuredList = serde_json::from_value(list).unwrap();
    assert_eq!(read.budget_extras("budgets.yaml", "p95"), None);
}

/// The figures schema, `read_figures` and `FiguresDocument` state one contract: over every
/// case here, the schema accepts a document exactly when `read_figures` reads it and the
/// public document type deserializes it, `null` members included.
#[test]
fn the_figures_schema_accepts_exactly_what_read_figures_reads() {
    let schema = serde_json::to_value(schemars::schema_for!(FiguresDocument)).unwrap();
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap();
    let link = json!({"url": "https://x.test/r", "label": "R"});
    let figure = |extra: Value| {
        let mut figure = json!({"id": "p95", "value": 1.5});
        figure
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({ "figures": [figure] })
    };
    let documents = [
        json!({"figures": []}),
        figure(json!({})),
        figure(
            json!({"samples": [1, 2.5], "measured_at": "2026-02-03T04:05:06Z",
                      "link": link, "detail": "median of 2"}),
        ),
        figure(json!({"samples": null, "measured_at": null, "link": null, "detail": null})),
        figure(json!({"samples": []})),
        figure(json!({"measured_at": "2026-02-03T04:05:06.250+01:00"})),
        json!({"figures": [{"value": 1}]}),
        json!({"figures": [{"id": 7, "value": 1}]}),
        json!({"figures": [{"id": "p95"}]}),
        figure(json!({"value": "1"})),
        figure(json!({"samples": "1"})),
        figure(json!({"samples": [1, "2"]})),
        figure(json!({"samples": [null]})),
        figure(json!({"measured_at": "soon"})),
        figure(json!({"measured_at": 1_700_000_000})),
        figure(json!({"link": {"url": "ftp://x.test/r", "label": "R"}})),
        figure(json!({"link": {"url": "https://x.test/r"}})),
        figure(json!({"link": "https://x.test/r"})),
        figure(json!({"detail": 3})),
        figure(json!({"unit": "ms"})),
        json!({"figures": [], "extra": 1}),
        json!({"figures": {}}),
        json!({"figures": [3]}),
        json!([]),
        json!({}),
    ];
    for document in documents {
        let by_reader = read_figures(document.to_string().as_bytes()).is_ok();
        let by_schema = validator.is_valid(&document);
        let by_type = serde_json::from_value::<FiguresDocument>(document.clone()).is_ok();
        assert_eq!(by_reader, by_schema, "{document}");
        assert_eq!(by_type, by_schema, "{document}");
    }
}
