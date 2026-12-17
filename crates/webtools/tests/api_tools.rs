//! API tools (ADR 0076): the shipped Google Home entry against recorded answers whose values are
//! invented, and the checks a recipe passes when it loads. No session and no network: the answers
//! are files, and nothing here sends a request.
use serde_json::{Value, json};
use ssoxy_webtools::api::{body, map};
use ssoxy_webtools::failure::{Code, Failure};
use ssoxy_webtools::sites::{BUILT_IN, Sites};
use std::collections::BTreeMap;

const LIST: &str = include_str!("fixtures/api/google-home-list_devices.json");
const STATE: &str = include_str!("fixtures/api/google-home-get_device_state.json");

fn home() -> Sites {
    let text = BUILT_IN
        .iter()
        .find(|(n, _)| *n == "google-home")
        .expect("google-home is built in")
        .1;
    Sites::parse(text).expect("it loads")
}

fn answer(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn args(v: Value) -> Option<serde_json::Map<String, Value>> {
    v.as_object().cloned()
}

fn key() -> BTreeMap<String, String> {
    BTreeMap::from([("key".to_owned(), "AIzaInventedKey".to_owned())])
}

#[test]
fn google_home_ships_two_read_tools_and_says_it_is_unofficial() {
    let sites = home();
    let site = sites.iter().next().unwrap();
    let names: Vec<&str> = site.tools.keys().map(String::as_str).collect();
    assert_eq!(names, ["get_device_state", "list_devices"]);
    // The key is never in the file: the user sets it (ADR 0060).
    assert!(site.settings.contains_key("key"));
    let file = BUILT_IN
        .iter()
        .find(|(n, _)| *n == "google-home")
        .unwrap()
        .1;
    assert!(!file.contains("AIza"), "no key ships in the recipe");
    let official = site
        .official
        .as_ref()
        .expect("the official route is linked");
    assert!(
        official.note.contains("Premium Advanced"),
        "{}",
        official.note
    );
}

#[test]
fn the_devices_come_with_the_mapped_fields_and_nothing_else() {
    let sites = home();
    let site = sites.iter().next().unwrap();
    let tool = &site.tools["list_devices"];
    let got = map::result(tool, &answer(LIST)).unwrap();
    assert_eq!(got["devices_total"], 3);
    assert_eq!(got["more"], false);
    assert_eq!(
        got["devices"][0],
        json!({
            "id": "dev-001", "name": "Kitchen speaker", "type": "action.devices.types.SPEAKER",
            "maker": "Acme", "model": "Speaker One"
        })
    );
    assert_eq!(got["devices"][2]["name"], "Hall light");
    assert!(got.get("warnings").is_none(), "{got}");
    // The answer holds the home's address, the linked users' e-mails and each device's local
    // auth token: none of them is a mapped field, so none is in the result.
    let sent = got.to_string();
    for secret in [
        "INVENTED-LOCAL-AUTH-TOKEN",
        "example.invalid",
        "Invented Road",
        "project-1",
        "12.5",
    ] {
        assert!(
            !sent.contains(secret),
            "{secret} reached the result: {sent}"
        );
        assert!(LIST.contains(secret), "the recorded answer holds {secret}");
    }
}

#[test]
fn the_state_of_a_device_is_its_traits_and_their_parameters() {
    let sites = home();
    let site = sites.iter().next().unwrap();
    let tool = &site.tools["get_device_state"];
    let got = map::result(tool, &answer(STATE)).unwrap();
    assert_eq!(got["devices_total"], 2);
    let tv = &got["devices"][0];
    assert_eq!(tv["id"], "dev-001");
    let volume = &tv["traits"][1];
    assert_eq!(volume["name"], "home.platform.traits.Volume");
    assert_eq!(
        volume["parameters"][0],
        json!({"key": "level", "value": 0.35})
    );
    assert_eq!(
        volume["parameters"][1],
        json!({"key": "muted", "value": false})
    );
    assert_eq!(tv["traits"][2]["parameters"][0]["value"], "PLAYING");
    assert_eq!(
        got["devices"][1]["traits"][1]["parameters"][0]["value"],
        true
    );
    // A trait's attributes are not mapped: an invented secret in them stays out.
    assert!(!got.to_string().contains("INVENTED-TRAIT-ATTRIBUTE-SECRET"));
    assert!(STATE.contains("INVENTED-TRAIT-ATTRIBUTE-SECRET"));
}

#[test]
fn a_pointer_that_lands_on_a_whole_object_carries_nothing() {
    let site = Sites::parse(
        r#"{"entries": [{"id": "x", "name": "X", "tools": {"t": {
            "title": "t",
            "request": {"url": "https://api.example.test/a"},
            "result": {"each": "/items", "fields": {"name": "/name", "owner": "/owner"}}
        }}}]}"#,
    )
    .unwrap();
    let tool = &site.iter().next().unwrap().tools["t"];
    let got = map::result(
        tool,
        &json!({"items": [{"name": "a", "owner": {"email": "x@example.invalid", "token": "TOKEN"}}]}),
    )
    .unwrap();
    assert_eq!(got["items"][0], json!({"name": "a"}));
    let said = got["warnings"][0].as_str().unwrap();
    assert!(
        said.contains("owner") && !got.to_string().contains("TOKEN"),
        "{got}"
    );
}

#[test]
fn a_changed_answer_is_said_not_passed_off_as_an_empty_home() {
    let sites = home();
    let site = sites.iter().next().unwrap();
    let tool = &site.tools["list_devices"];
    // The list moved: nothing at the pointer.
    let got = map::result(tool, &json!([1, [null, "home"]])).unwrap();
    assert_eq!(got["devices_total"], 0);
    assert!(
        got["warnings"][0].as_str().unwrap().contains("/1/6"),
        "{got}"
    );
    // The list is there and its elements are not what the fields read.
    let got = map::result(
        tool,
        &json!([1, [null, null, null, null, null, null, [[], []]]]),
    )
    .unwrap();
    assert!(
        got["warnings"][0]
            .as_str()
            .unwrap()
            .contains("none of the mapped fields"),
        "{got}"
    );
    // Not a list at all: the recipe needs an update.
    assert!(
        map::result(
            tool,
            &json!([1, [null, null, null, null, null, null, "no"]])
        )
        .is_err()
    );
}

#[test]
fn a_long_list_is_cut_and_says_so() {
    let site = Sites::parse(
        r#"{"entries": [{"id": "x", "name": "X", "tools": {"t": {
            "title": "t",
            "request": {"url": "https://api.example.test/a"},
            "result": {"each": "/items", "max": 2, "fields": {"n": "/n"}}
        }}}]}"#,
    )
    .unwrap();
    let tool = &site.iter().next().unwrap().tools["t"];
    let got = map::result(tool, &json!({"items": [{"n": 1}, {"n": 2}, {"n": 3}]})).unwrap();
    assert_eq!(
        (
            got["items"].as_array().unwrap().len(),
            got["items_total"].clone()
        ),
        (2, json!(3))
    );
    assert_eq!(got["more"], true);
}

#[test]
fn text_from_the_service_is_one_plain_line() {
    let site = Sites::parse(
        r#"{"entries": [{"id": "x", "name": "X", "tools": {"t": {
            "title": "t",
            "request": {"url": "https://api.example.test/a"},
            "result": {"fields": {"n": "/n"}}
        }}}]}"#,
    )
    .unwrap();
    let tool = &site.iter().next().unwrap().tools["t"];
    let long = "x".repeat(500);
    let got = map::result(tool, &json!({"n": format!("a\nb\u{202e}c\u{0}{long}")})).unwrap();
    let n = got["items"][0]["n"].as_str().unwrap();
    assert!(
        n.starts_with("a bc ") && !n.contains(['\n', '\u{202e}', '\0']),
        "{n:?}"
    );
    assert_eq!(n.chars().count(), 201);
}

#[test]
fn the_request_has_the_session_signed_as_the_app_and_the_users_key() {
    let sites = home();
    let site = sites.iter().next().unwrap();
    let tool = &site.tools["list_devices"];
    let given = body::given(tool, None).unwrap();
    let req = body::prepare(
        "google-home",
        tool,
        &site.settings,
        &given,
        &key(),
        "config.jsonc",
    )
    .unwrap();
    assert_eq!(req.method, "POST");
    assert_eq!(
        req.url.host_str(),
        Some("googlehomefoyer-pa.clients6.google.com")
    );
    assert!(req.url.path().ends_with(".StructuresService/GetHomeGraph"));
    assert_eq!(
        req.sapisid_origin.as_deref(),
        Some("https://home.google.com")
    );
    let header = |n: &str| {
        req.headers
            .iter()
            .find(|(h, _)| h == n)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(header("X-Goog-Api-Key"), Some("AIzaInventedKey"));
    assert_eq!(header("Content-Type"), Some("application/json+protobuf"));
    assert_eq!(
        req.body.as_deref(),
        Some(r#"[null,null,null,null,null,null,[["user.invite.unrestricted"]],1]"#)
    );
    assert_eq!(req.secrets, ["AIzaInventedKey"]);
}

#[test]
fn a_list_of_ids_becomes_one_element_each_in_the_body() {
    let sites = home();
    let site = sites.iter().next().unwrap();
    let tool = &site.tools["get_device_state"];
    let given = body::given(
        tool,
        args(json!({"device_ids": ["dev-001", "dev-002"]})).as_ref(),
    )
    .unwrap();
    let req = body::prepare("google-home", tool, &site.settings, &given, &key(), "c").unwrap();
    assert_eq!(req.body.as_deref(), Some(r#"[[["dev-001"],["dev-002"]]]"#));
}

#[test]
fn a_param_is_checked_like_an_actions_param() {
    let sites = home();
    let site = sites.iter().next().unwrap();
    let tool = &site.tools["get_device_state"];
    let refused = |v: Value| {
        let e = body::given(tool, args(v).as_ref()).unwrap_err();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::InvalidInput, "{f:?}");
        f.message
    };
    assert!(refused(json!({})).contains("missing param `device_ids`"));
    assert!(refused(json!({"device_ids": []})).contains("empty"));
    assert!(refused(json!({"device_ids": "dev-001"})).contains("list of strings"));
    assert!(refused(json!({"device_ids": ["a\nb"]})).contains("control"));
    assert!(refused(json!({"device_ids": ["a\u{202e}"]})).contains("invisible"));
    assert!(refused(json!({"device_ids": [".."]})).contains("`..`"));
    assert!(refused(json!({"device_ids": ["a"], "other": 1})).contains("no param `other`"));
    let many: Vec<String> = (0..21).map(|i| format!("d{i}")).collect();
    assert!(refused(json!({"device_ids": many})).contains("over 20"));
}

#[test]
fn a_missing_setting_says_what_it_is_and_where_to_put_it_and_holds_no_value() {
    let sites = home();
    let site = sites.iter().next().unwrap();
    let tool = &site.tools["list_devices"];
    let given = body::given(tool, None).unwrap();
    for values in [
        BTreeMap::new(),
        BTreeMap::from([("key".to_owned(), "  ".to_owned())]),
    ] {
        let e = body::prepare(
            "google-home",
            tool,
            &site.settings,
            &given,
            &values,
            "C:/c.jsonc",
        )
        .map(|_| ())
        .unwrap_err();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::InvalidInput);
        assert!(
            f.message.contains("`key`") && f.message.contains("X-Goog-Api-Key"),
            "{}",
            f.message
        );
        let user = f.user.unwrap();
        assert!(
            user.contains("settings") && user.contains("C:/c.jsonc"),
            "{user}"
        );
        assert!(f.agent.unwrap().contains("for the user to set"));
    }
}

#[test]
fn a_value_goes_into_a_url_encoded_and_never_into_its_host() {
    let site = Sites::parse(
        r#"{"entries": [{"id": "x", "name": "X",
            "settings": {"token": {"title": "t", "about": "a"}},
            "tools": {"t": {
            "title": "t",
            "params": {"q": {"title": "q"}},
            "request": {"url": "https://api.example.test/a/{q}?t={token}"},
            "result": {"fields": {"n": "/n"}}
        }}}]}"#,
    )
    .unwrap();
    let site = site.iter().next().unwrap();
    let tool = &site.tools["t"];
    let given = body::given(tool, args(json!({"q": "a b/../c?d#e@evil.test"})).as_ref()).unwrap();
    let values = BTreeMap::from([("token".to_owned(), "t&k=1".to_owned())]);
    let req = body::prepare("x", tool, &site.settings, &given, &values, "c").unwrap();
    assert_eq!(req.url.host_str(), Some("api.example.test"));
    assert_eq!(req.url.path(), "/a/a%20b%2F..%2Fc%3Fd%23e%40evil.test");
    assert_eq!(req.url.query(), Some("t=t%26k%3D1"));
    assert_eq!(req.method, "GET");
    assert!(req.body.is_none());
}

#[test]
fn a_recipe_that_could_go_wrong_live_is_refused_when_it_loads() {
    let entry = |tool: &str, extra: &str| {
        format!(r#"{{"entries": [{{"id": "x", "name": "X", {extra} "tools": {{"t": {tool}}}}}]}}"#)
    };
    let refused = |tool: &str, extra: &str, why: &str| {
        let e = Sites::parse(&entry(tool, extra)).unwrap_err();
        let e = format!("{e:#}");
        assert!(e.contains(why), "wanted {why:?} in {e}");
    };
    let ok = |url: &str, rest: &str| {
        format!(
            r#"{{"title": "t", {rest} "request": {{"url": "{url}"}}, "result": {{"fields": {{"n": "/n"}}}}}}"#
        )
    };
    refused(
        &ok("https://api.example.test/a", r#""access": "write","#),
        "",
        "access: write",
    );
    refused(&ok("http://api.example.test/a", ""), "", "must be https");
    // `url` and `site` are what `ssoxy web mcp` logs of any tool's arguments (ADR 0044).
    for name in ["url", "site", "item"] {
        refused(
            &ok(
                "https://api.example.test/a",
                &format!(r#""params": {{"{name}": {{"title": "p"}}}},"#),
            ),
            "",
            "not one of",
        );
    }
    refused(
        &ok(
            "https://{h}.example.test/a",
            r#""params": {"h": {"title": "h"}},"#,
        ),
        "",
        "scheme or the host",
    );
    refused(
        &ok("https://api.example.test/{nope}", ""),
        "",
        "no setting and no string",
    );
    refused(
        r#"{"title": "t", "request": {"url": "https://a.test/", "method": "GET", "json": [1]}, "result": {"fields": {"n": "/n"}}}"#,
        "",
        "no body",
    );
    refused(
        r#"{"title": "t", "request": {"url": "https://a.test/", "headers": {"Cookie": "a=b"}}, "result": {"fields": {"n": "/n"}}}"#,
        "",
        "the session is the credential",
    );
    refused(
        r#"{"title": "t", "params": {"p": {"title": "p"}}, "request": {"url": "https://a.test/", "json": [null], "fill": [{"at": "/5", "param": "p"}]}, "result": {"fields": {"n": "/n"}}}"#,
        "",
        "finds nothing in `json`",
    );
    refused(
        r#"{"title": "t", "request": {"url": "https://a.test/", "json": [null], "fill": [{"at": "/0", "param": "p"}]}, "result": {"fields": {"n": "/n"}}}"#,
        "",
        "which the tool doesn't have",
    );
    refused(
        r#"{"title": "t", "request": {"url": "https://a.test/"}, "result": {"fields": {"Bad Name": "/n"}}}"#,
        "",
        "lowercase letters",
    );
    refused(
        r#"{"title": "t", "request": {"url": "https://a.test/"}, "result": {"fields": {"n": "n"}}}"#,
        "",
        "no JSON Pointer",
    );
    refused(
        r#"{"title": "a\nb", "request": {"url": "https://a.test/"}, "result": {"fields": {"n": "/n"}}}"#,
        "",
        "one line",
    );
    refused(
        r#"{"title": "t", "request": {"url": "https://a.test/", "sapisid_origin": "https://a.test/path"}, "result": {"fields": {"n": "/n"}}}"#,
        "",
        "origin",
    );
    // A name that MCP hosts refuse: the entry's id is up to 64 characters, and the tool follows.
    let long = "i".repeat(60);
    let text = format!(
        r#"{{"entries": [{{"id": "{long}", "name": "X", "tools": {{"tool_name": {}}}}}]}}"#,
        ok("https://a.test/", "")
    );
    assert!(format!("{:#}", Sites::parse(&text).unwrap_err()).contains("MCP hosts"));
}

#[test]
fn every_built_in_tool_has_a_recorded_answer_that_its_mapping_reads_whole() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/api");
    let all = Sites::built_in().unwrap();
    let mut tools = 0;
    for site in all.iter().filter(|s| !s.tools.is_empty()) {
        for (name, tool) in &site.tools {
            tools += 1;
            let file = dir.join(format!("{}-{name}.json", site.id));
            let text = std::fs::read_to_string(&file).unwrap_or_else(|_| {
                panic!(
                    "record an answer for `{}_{name}` in {}",
                    site.id,
                    file.display()
                )
            });
            let got = map::result(tool, &answer(&text)).unwrap();
            assert!(got.get("warnings").is_none(), "{}_{name}: {got}", site.id);
            let items = map::items(tool, &got);
            assert!(
                !items.is_empty(),
                "{}_{name} read no item of its recorded answer",
                site.id
            );
            // Every mapped field is in some item: a pointer that finds nothing is a recipe that
            // has drifted from the answer it was written for.
            for field in tool.result.fields.keys() {
                assert!(
                    items.iter().any(|item| item.get(field).is_some()),
                    "{}_{name}: no item of the recorded answer has `{field}`",
                    site.id
                );
            }
        }
    }
    assert!(tools >= 2, "the built-in catalog ships a tool entry");
}

/// A tool as a file says it, without the checks of loading: what a call must survive if a file
/// ever got past them.
fn unchecked(json: Value) -> ssoxy_webtools::api::recipe::Tool {
    serde_json::from_value(json).unwrap()
}

#[test]
fn a_fill_that_takes_away_the_place_of_the_next_one_is_refused_when_it_loads() {
    let two = |template: &str, first: &str, second: &str| {
        format!(
            r#"{{"entries": [{{"id": "x", "name": "X", "tools": {{"t": {{
            "title": "t",
            "params": {{"a": {{"title": "a"}}, "b": {{"title": "b"}}}},
            "request": {{"url": "https://a.test/", "json": {template},
                "fill": [{{"at": "{first}", "param": "a"}}, {{"at": "{second}", "param": "b"}}]}},
            "result": {{"fields": {{"n": "/n"}}}}}}}}}}]}}"#
        )
    };
    // `/0` is a string after the first fill: there is no `/0/0` in it.
    let e = format!(
        "{:#}",
        Sites::parse(&two("[[null]]", "/0", "/0/0")).unwrap_err()
    );
    assert!(e.contains("finds nothing in `json`"), "{e}");
    // The other way round, and two places that don't overlap, are fine.
    assert!(Sites::parse(&two("[[null]]", "/0/0", "/0")).is_ok());
    assert!(Sites::parse(&two("[null, null]", "/0", "/1")).is_ok());
}

#[test]
fn a_call_that_finds_no_place_for_a_fill_fails_and_does_not_panic() {
    // Past the checks of loading, as if a file had got by: the place of the second fill is gone.
    let tool = unchecked(json!({
        "title": "t",
        "params": {"a": {"title": "a"}, "b": {"title": "b"}},
        "request": {"url": "https://a.test/", "json": [[null]],
            "fill": [{"at": "/0", "param": "a"}, {"at": "/0/0", "param": "b"}]},
        "result": {"fields": {"n": "/n"}}
    }));
    let given = body::given(&tool, args(json!({"a": "1", "b": "2"})).as_ref()).unwrap();
    let e = body::prepare("x", &tool, &BTreeMap::new(), &given, &BTreeMap::new(), "c")
        .map(|_| ())
        .unwrap_err();
    let f = Failure::of(&e);
    assert_eq!(f.code, Code::InvalidInput, "{f:?}");
    assert!(f.message.contains("finds nothing"), "{}", f.message);
}

#[test]
fn a_value_that_looks_like_json_stays_in_its_place_in_the_body() {
    let tool = unchecked(json!({
        "title": "t",
        "params": {"q": {"title": "q"}, "ids": {"title": "i", "type": "list"}},
        "request": {"url": "https://a.test/", "json": [[null], []],
            "fill": [{"at": "/0/0", "param": "q"}, {"at": "/1", "param": "ids", "each": ["{item}"]}]},
        "result": {"fields": {"n": "/n"}}
    }));
    let evil = r#""],[null"#;
    let other = r#"}, {\"#;
    let given = body::given(
        &tool,
        args(json!({"q": evil, "ids": [evil, other]})).as_ref(),
    )
    .unwrap();
    let req = body::prepare("x", &tool, &BTreeMap::new(), &given, &BTreeMap::new(), "c").unwrap();
    let sent: Value = serde_json::from_str(req.body.as_deref().unwrap()).unwrap();
    assert_eq!(
        sent,
        json!([[evil], [[evil], [other]]]),
        "the body grew a place of its own: {sent}"
    );
}

#[test]
fn a_value_is_filled_once_and_never_read_for_a_name_of_its_own() {
    let tool = unchecked(json!({
        "title": "t",
        "params": {"q": {"title": "q"}},
        "request": {"url": "https://a.test/{q}", "headers": {"X-Note": "{q}-{key}"}, "method": "GET"},
        "result": {"fields": {"n": "/n"}}
    }));
    let settings = BTreeMap::from([(
        "key".to_owned(),
        ssoxy_webtools::api::Setting {
            title: "k".into(),
            about: "a".into(),
        },
    )]);
    let given = body::given(&tool, args(json!({"q": "{key}"})).as_ref()).unwrap();
    let req = body::prepare("x", &tool, &settings, &given, &key(), "c").unwrap();
    let note = &req.headers.iter().find(|(n, _)| n == "X-Note").unwrap().1;
    assert_eq!(note, "{key}-AIzaInventedKey");
    assert!(!req.url.as_str().contains("AIza"), "{}", req.url);
}

#[test]
fn only_the_traits_the_recipe_knows_reach_the_agent() {
    let sites = home();
    let site = sites.iter().next().unwrap();
    let tool = &site.tools["get_device_state"];
    let mut a = answer(STATE);
    // A trait the recipe has no fixture for, with a value that must never come through.
    a[0][0][1].as_array_mut().unwrap().push(json!([
        "home.platform.traits.CameraStream",
        [[
            "streamUrl",
            [null, null, "https://stream.invalid/SECRETSTREAM"]
        ]],
        null
    ]));
    let got = map::result(tool, &a).unwrap();
    let all = got.to_string();
    assert!(
        !all.contains("SECRETSTREAM") && !all.contains("CameraStream"),
        "{all}"
    );
    assert_eq!(got["devices"][0]["traits"].as_array().unwrap().len(), 3);
    let said = got["warnings"].to_string();
    assert!(
        said.contains("left out") && said.contains("`traits`"),
        "{said}"
    );
}
