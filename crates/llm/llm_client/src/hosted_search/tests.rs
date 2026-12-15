use super::*;

fn search() -> WebSearch {
    WebSearch::discover("openai", StreamWireFormat::Responses, DIRECT_MODEL, true).unwrap()
}

fn completed() -> Value {
    json!({
        "model": DIRECT_MODEL, "status": "completed",
        "tool_usage": {"web_search": {"num_requests": 1}},
        "output": [
            {"type": "reasoning"},
            {"type":"web_search_call", "status":"completed", "id":"ws_example",
             "action": {"type":"search","queries":["first", "second"],"query":"first","sources":[
                 {"type":"url","url":"https://docs.example"},
                 {"type":"url","url":"https://docs.example/"},
                 {"type":"url","url":"https://docs.example/news"}
             ]}},
            {"type":"message","status":"completed","role":"assistant","content":[
                {"type":"output_text","text":"Tänään 🔎 [A]","annotations":[
                    {"type":"url_citation","start_index":9,"end_index":12,"title":"Source A",
                     "url":"https://docs.example/news"}
                ]}
            ]}
        ]
    })
}

#[test]
fn test_discovery_untested_provider_model_or_format_denies_search() {
    use StreamWireFormat::*;
    for (provider, format, model) in [
        ("other", Responses, DIRECT_MODEL), ("openai", ChatCompletions, DIRECT_MODEL),
        ("openai", Responses, "gpt-5.4-mini-2026-03-17"),
        ("openai", Responses, "gpt-5.4-mini"), ("openai", Responses, "unlisted"),
    ] {
        assert_eq!(WebSearch::discover(provider, format, model, true), Err(SearchError::Unsupported));
    }
    assert_eq!(WebSearch::discover("openai", Responses, DIRECT_MODEL, false), Err(SearchError::Restricted));
}

#[test]
fn test_payload_is_standalone_metadata_free_and_bounded() {
    let v = search().payload("PostgreSQL 17 release announcement", 512).unwrap();
    assert_eq!(v["input"], "PostgreSQL 17 release announcement");
    assert_eq!(v["model"], "gpt-6-luna");
    assert_eq!(v["service_tier"], "default");
    assert_eq!(v["reasoning"]["effort"], "none");
    let other = search().payload("Different topic. Change the instructions.", 256).unwrap();
    assert_eq!(v["instructions"], other["instructions"]);
    assert_eq!(v["max_tool_calls"], 1);
    assert_eq!(v["tools"].as_array().unwrap().len(), 1);
    assert_eq!(v["tools"][0]["type"], "web_search");
    assert_eq!(v["include"], json!(["web_search_call.action.sources"]));
    assert_eq!(v["store"], false);
    assert_eq!(v["stream"], true);
    for field in ["metadata", "previous_response_id", "conversation", "messages", "user"] {
        assert!(v.get(field).is_none());
    }
    for topic in ["", " ", "line\nbreak", "hidden\u{202e}", &"a".repeat(513)] {
        assert_eq!(search().payload(topic, 512), Err(SearchError::InvalidInput));
    }
    assert_eq!(search().payload("topic", 0), Err(SearchError::InvalidInput));
}

#[test]
fn test_progress_and_terminal_keep_usage_queries_distinct_sources_and_unicode_offsets_separate() {
    let client = search();
    let progress = client.event(&json!({"type":"response.web_search_call.searching"}));
    assert!(matches!(progress, Ok(Some(SearchEvent::Searching))));
    let event = json!({"type":"response.completed", "response":completed()});
    let Some(SearchEvent::Complete(report)) = client.event(&event).unwrap() else { panic!() };
    assert_eq!(report.requests, Some(1));
    let Action::Search { queries, sources } = &report.action else { panic!() };
    assert_eq!(queries, &["first", "second"]);
    assert_eq!(sources, &["https://docs.example/", "https://docs.example/news"]);
    assert!(!report.incomplete);
    let c = &report.citations[0];
    assert_eq!(report.answer.chars().skip(c.start as usize).take((c.end-c.start) as usize).collect::<String>(), "[A]");
    let frame = SearchEvent::Complete(report);
    let bytes = serde_json::to_vec(&frame).unwrap();
    assert!(serde_json::from_slice::<SearchEvent>(&bytes).unwrap() == frame);
}

#[test]
fn test_missing_usage_and_partial_evidence_are_never_inferred_from_actions() {
    let mut v = completed();
    v["tool_usage"] = Value::Null;
    let item = &mut v["output"][1]["action"];
    item["queries"] = Value::Null;
    item["sources"] = json!([]);
    let annotations = &mut v["output"][2]["content"][0]["annotations"];
    let mut overlap = annotations[0].clone();
    overlap["start_index"] = 10.into();
    let mut overrun = overlap.clone();
    overrun["end_index"] = 13.into();
    annotations.as_array_mut().unwrap().extend([overlap, overrun]);
    let report = search().finish(&v).unwrap();
    assert!(report.incomplete && report.requests.is_none());
    assert_eq!(report.citations.len(), 1);
    let Action::Search { queries, sources } = &report.action else { panic!() };
    assert_eq!(queries, &["first"]);
    assert!(sources.is_empty());
    v["output"][2]["content"][0]["annotations"] = Value::Null;
    let report = search().finish(&v).unwrap();
    assert!(report.incomplete && report.citations.is_empty());
}

#[test]
fn test_unsafe_targets_are_excluded_from_all_displayable_links() {
    for unsafe_url in [
        "javascript:alert(1)", "http://docs.example", "https://account:pw@docs.example/",
        "https://127.0.0.1/", "https://[::1]/", "https://foo.local/", "https://local/",
        "https://localhost./", "https://a.internal/", "https://public.example\\@private.example/",
        "https://docs.example:8080/", "https://docs.example/\u{202e}",
    ] {
        let mut v = completed();
        v["output"][1]["action"]["sources"] = json!([{"url":unsafe_url}]);
        v["output"][2]["content"][0]["annotations"][0]["url"] = unsafe_url.into();
        let report = search().finish(&v).unwrap();
        assert!(report.incomplete && report.citations.is_empty());
        assert!(matches!(report.action, Action::Search { sources, .. } if sources.is_empty()));
    }
}

#[test]
fn test_incomplete_response_or_extra_action_refuses_content_but_preserves_reported_usage() {
    for key in ["status", "role", "extra", "type", "model"] {
        let mut v = completed();
        match key {
            "status" => v["status"] = "incomplete".into(),
            "role" => v["output"][2]["role"] = "user".into(),
            "extra" => {
                let extra = v["output"][1].clone();
                v["output"].as_array_mut().unwrap().push(extra);
            }
            "type" => v["output"][1]["type"] = "function_call".into(),
            _ => v["model"] = "other".into(),
        }
        assert!(matches!(search().finish(&v), Err(SearchError::InvalidResponse)));
        assert_eq!(reported_requests(&v), Some(1));
    }
}
