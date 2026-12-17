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
    // A line or paragraph separator is a space, like the other breaks, and not a missing one.
    let got = map::result(tool, &json!({"n": "Living room\u{2028}Lamp\u{2029}1"})).unwrap();
    assert_eq!(got["items"][0]["n"], "Living room Lamp 1");
    // So is a character that draws as a blank, as in a page's text: no run of them hides a line.
    let got = map::result(tool, &json!({"n": "a\u{2800}\u{3164}b"})).unwrap();
    assert_eq!(got["items"][0]["n"], "a b");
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
    for sep in ['\u{2028}', '\u{2029}'] {
        let said = refused(json!({"device_ids": [format!("a{sep}b")]}));
        assert!(said.contains("line separator"), "{said}");
    }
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
    assert!(format!("{:#}", Sites::parse(&text).unwrap_err()).contains("mcp__ssoxy__"));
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

#[test]
fn a_misspelt_key_inside_a_nested_field_is_refused_and_not_dropped() {
    // `only` filters what the agent may see: if a typo left it out, every element would come
    // through. A field is read by a reader that unknown-key warnings can't see into, so the keys
    // inside it are checked by the format itself.
    let with = |extra: Value| {
        let mut things = json!({"each": "/a", "fields": {"n": "/n"}});
        things
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({"entries": [{"id": "x", "name": "X", "tools": {"t": {
            "title": "t",
            "request": {"url": "https://a.test/"},
            "result": {"fields": {"things": things}}}}}]})
        .to_string()
    };
    let only = json!({"at": "/k", "values": ["a"]});
    Sites::parse(&with(json!({"only": only}))).expect("the right spelling loads");
    for (extra, key) in [
        (json!({"onlyy": only}), "onlyy"),
        (json!({"max_": 1}), "max_"),
        (
            json!({"only": {"at": "/k", "values": ["a"], "valuez": []}}),
            "valuez",
        ),
    ] {
        let e = format!("{:#}", Sites::parse(&with(extra)).unwrap_err());
        assert!(e.contains(key), "wanted {key} in {e}");
    }
    // A field that is none of the three shapes says what the shapes are.
    let bad = json!({"entries": [{"id": "x", "name": "X", "tools": {"t": {"title": "t",
        "request": {"url": "https://a.test/"}, "result": {"fields": {"n": 7}}}}}]});
    let e = format!("{:#}", Sites::parse(&bad.to_string()).unwrap_err());
    assert!(e.contains("pointer"), "{e}");
}

/// A tool in an entry, as a file: `tool` is the tool's JSON.
fn entry(tool: &Value) -> String {
    json!({"entries": [{"id": "x", "name": "X",
        "settings": {"key": {"title": "k", "about": "a"}},
        "tools": {"t": tool}}]})
    .to_string()
}

#[test]
fn a_name_that_will_not_fit_behind_the_hosts_prefix_is_refused() {
    let named = |id_len: usize| {
        let id = "i".repeat(id_len);
        let tool = json!({"title": "t", "request": {"url": "https://a.test/"},
            "result": {"fields": {"n": "/n"}}});
        json!({"entries": [{"id": id, "name": "X", "tools": {"t": tool}}]}).to_string()
    };
    // `mcp__ssoxy__` is 12 characters, and a host refuses a name over 64: 52 for `<id>_<tool>`.
    assert_eq!(ssoxy_webtools::api::recipe::NAME_MAX, 52);
    assert!(Sites::parse(&named(50)).is_ok(), "`<50>_t` is 52 long");
    let e = format!("{:#}", Sites::parse(&named(51)).unwrap_err());
    assert!(e.contains("mcp__ssoxy__"), "{e}");
}

#[test]
fn a_recipe_that_would_send_nothing_it_was_asked_is_refused_when_it_loads() {
    let refused = |tool: Value, why: &str| {
        let e = format!("{:#}", Sites::parse(&entry(&tool)).unwrap_err());
        assert!(e.contains(why), "wanted {why:?} in {e}");
    };
    let base = |request: Value, params: Value| {
        json!({"title": "t", "params": params, "request": request,
            "result": {"fields": {"n": "/n"}}})
    };
    // A param that no address, header or fill names.
    refused(
        base(
            json!({"url": "https://a.test/"}),
            json!({"q": {"title": "q"}}),
        ),
        "`params.q` goes nowhere",
    );
    // An `each` with no `{item}`: the same element, whatever the list holds.
    refused(
        base(
            json!({"url": "https://a.test/", "json": [[]],
                "fill": [{"at": "/0", "param": "ids", "each": ["x"]}]}),
            json!({"ids": {"title": "i", "type": "list"}}),
        ),
        "no `\"{item}\"`",
    );
    // A body that can grow past what a body may be, from a big `each` times many items.
    let big = "x".repeat(2000);
    refused(
        base(
            json!({"url": "https://a.test/", "json": [[]],
                "fill": [{"at": "/0", "param": "ids", "each": [{"a": "{item}", "b": big}]}]}),
            json!({"ids": {"title": "i", "type": "list"}}),
        ),
        "can grow to",
    );
    // What is used loads: an address, a header, a fill.
    for ok in [
        base(
            json!({"url": "https://a.test/{q}"}),
            json!({"q": {"title": "q"}}),
        ),
        base(
            json!({"url": "https://a.test/", "headers": {"X-Q": "{q}"}}),
            json!({"q": {"title": "q"}}),
        ),
        base(
            json!({"url": "https://a.test/", "json": [null], "fill": [{"at": "/0", "param": "q"}]}),
            json!({"q": {"title": "q"}}),
        ),
    ] {
        Sites::parse(&entry(&ok)).expect("a param that is used loads");
    }
}

#[test]
fn the_google_home_tools_fit_the_result_budget_with_room() {
    // The most `list_devices` keeps: 200 devices, as a real home names them (a UUID for an id).
    let sites = home();
    let site = sites.iter().next().unwrap();
    let uuid = |n: usize| format!("{n:08x}-1111-4222-8333-444455556666");
    let devices: Vec<Value> = (0..200)
        .map(|n| {
            let mut d = vec![Value::Null; 17];
            d[0] = json!([uuid(n)]);
            d[3] = json!(format!("Living room lamp number {n}"));
            d[5] = json!("action.devices.types.LIGHT");
            d[16] = json!(["Philips", "Hue white and color ambiance"]);
            Value::Array(d)
        })
        .collect();
    let list = json!([null, [null, null, null, null, null, null, devices]]);
    let got = map::result(&site.tools["list_devices"], &list).unwrap();
    assert!(got.get("warnings").is_none(), "{got}");
    assert_eq!(got["more"], false);
    assert_eq!(got["devices"].as_array().unwrap().len(), 200);
    let size = got.to_string().len();
    // A third of the budget to spare, at least, over what the biggest home needs.
    assert!(size <= map::RESULT_BYTES * 2 / 3, "{size} bytes");
    // The state of the most devices a call takes, with every trait the entry keeps.
    let traits = |n: usize| {
        json!([
            [
                "home.platform.traits.OnOff",
                [["on", [null, null, null, true]]],
                null
            ],
            [
                "home.platform.traits.Volume",
                [
                    ["level", [null, 0.35]],
                    ["muted", [null, null, null, false]]
                ],
                null
            ],
            [
                "home.platform.traits.MediaState",
                [
                    ["playback", [null, null, "PLAYING"]],
                    ["position", [null, n]]
                ],
                null
            ],
            [
                "home.platform.traits.DeviceStatus",
                [["online", [null, null, null, true]]],
                null
            ]
        ])
    };
    let state: Vec<Value> = (0..20).map(|n| json!([[uuid(n)], traits(n)])).collect();
    let got = map::result(&site.tools["get_device_state"], &json!([state])).unwrap();
    assert!(got.get("warnings").is_none(), "{got}");
    let size = got.to_string().len();
    assert!(size <= map::RESULT_BYTES / 2, "{size} bytes");
}

#[test]
fn a_result_past_the_budget_is_cut_between_items_and_says_so() {
    let tool: ssoxy_webtools::api::Tool = serde_json::from_value(json!({
        "title": "t", "request": {"url": "https://a.test/"},
        "result": {"each": "/items", "max": 200, "fields": {
            "a": "/a", "list": {"each": "/l", "fields": {"v": "/v"}}}}
    }))
    .unwrap();
    let long = "x\"y".repeat(60);
    let items: Vec<Value> = (0..200)
        .map(|_| json!({"a": long, "l": (0..30).map(|_| json!({"v": long})).collect::<Vec<_>>()}))
        .collect();
    let got = map::result(&tool, &json!({"items": items})).unwrap();
    // Exact: the items as they are written fit, and no item is half of one.
    let kept = got["items"].as_array().unwrap();
    let written = serde_json::to_string(&got["items"]).unwrap().len();
    assert!(written <= map::RESULT_BYTES, "{written} bytes");
    assert!(!kept.is_empty() && kept.len() < 200, "{} kept", kept.len());
    assert!(kept.iter().all(|i| i == &kept[0]), "an item was cut in two");
    // One more item would not have fit.
    assert!(written + serde_json::to_string(&kept[0]).unwrap().len() + 1 > map::RESULT_BYTES);
    assert_eq!(got["more"], true, "{got}");
    assert_eq!(got["items_total"], 200);
    assert!(
        got["warnings"].to_string().contains("cut at 64 KiB"),
        "{got}"
    );
    // A cut is no change of the service's answer.
    assert!(
        !got["warnings"].to_string().contains("none of the mapped"),
        "{got}"
    );
}

#[test]
fn a_pointer_reads_the_escapes_of_rfc_6901() {
    let tool: ssoxy_webtools::api::Tool = serde_json::from_value(json!({
        "title": "t", "request": {"url": "https://a.test/"},
        "result": {"fields": {"slash": "/a~1b", "tilde": "/m~0n", "both": "/~01"}}
    }))
    .unwrap();
    let a = json!({"a/b": "one", "m~n": 2, "~1": true});
    let got = map::result(&tool, &a).unwrap();
    assert_eq!(
        got["items"][0],
        json!({"slash": "one", "tilde": 2, "both": true})
    );
}

#[test]
fn an_only_that_meets_a_value_that_is_not_a_string_leaves_that_element_out() {
    let tool: ssoxy_webtools::api::Tool = serde_json::from_value(json!({
        "title": "t", "request": {"url": "https://a.test/"},
        "result": {"fields": {"things": {"each": "/things",
            "only": {"at": "/k", "values": ["1", "a"]},
            "fields": {"n": "/n"}}}}
    }))
    .unwrap();
    let a = json!({"things": [
        {"k": "a", "n": "kept"},
        {"k": 1, "n": "a number is not the string 1"},
        {"k": ["a"], "n": "a list is not a"},
        {"k": null, "n": "null"},
        {"n": "no key"}
    ]});
    let got = map::result(&tool, &a).unwrap();
    assert_eq!(got["items"][0]["things"], json!([{"n": "kept"}]));
    assert!(got["warnings"].to_string().contains("left out"), "{got}");
}

#[test]
fn what_a_person_sees_before_adding_a_file_names_the_address_the_choices_and_the_setting() {
    let text = json!({"entries": [{"id": "x", "name": "X",
        "official": {"note": "A paid plan", "url": "https://example.test/pricing"},
        "settings": {"key": {"title": "k", "about": "Where to find it."}},
        "tools": {"get": {
            "title": "Get a thing", "about": "Say which one.",
            "params": {"op": {"title": "o"}, "ids": {"title": "i", "type": "list"}},
            "request": {"url": "https://api.example.test/v1/{op}",
                "headers": {"X-Key": "{key}"}, "json": [[]], "sapisid_origin": "https://example.test",
                "fill": [{"at": "/0", "param": "ids", "each": ["{item}"]}]},
            "result": {"fields": {"n": "/n"}}}}}]})
    .to_string();
    let sites = Sites::parse(&text).unwrap();
    let site = sites.iter().next().unwrap();
    let said = site.tools["get"].disclosure(site, "get");
    for part in [
        "x_get: POST https://api.example.test/v1/{op}, signed as https://example.test",
        "the agent chooses: ids (body) \"i\"; op (address) \"o\"",
        "sends your setting key (if it is unset, the agent is told: \"k: Where to find it.\") to api.example.test",
        "tells the agent: Get a thing Say which one. (of X, an unofficial use of its web app API)",
        "an official route: A paid plan (https://example.test/pricing)",
    ] {
        assert!(said.contains(part), "wanted {part:?} in\n{said}");
    }
    assert!(
        !said.chars().any(|c| c.is_control() && c != '\n'),
        "{said:?}"
    );
}

#[test]
fn an_address_that_can_write_over_the_screen_is_refused_and_never_shown_raw() {
    let load = |tool: Value| Sites::parse(&entry(&tool)).map(|_| ());
    let with_url = |url: &str| {
        json!({"title": "t", "request": {"url": url},
            "result": {"fields": {"n": "/n"}}})
    };
    // Escape sequences that move the cursor and erase lines, a line break that starts a forged
    // line, a bidirectional override, and the tab that `Url::parse` drops without a word: none is
    // an address a person can be shown or a request can hold.
    for hostile in [
        "https://a.test/\u{1b}[1A\u{1b}[2Kforged",
        "https://a.test/ok\nforged: line",
        "https://a.test/\u{202e}gnp.exe",
        "https://a.test/a\tb",
        // A viewer starts a new line at these two, which are neither controls nor formatting.
        "https://a.test/a\u{2028}forged",
        "https://a.test/a\u{2029}forged",
    ] {
        let e = format!("{:#}", load(with_url(hostile)).unwrap_err());
        assert!(e.contains("control or invisible"), "{hostile:?}: {e}");
        // The refusal itself shows the address with the characters spelt out.
        assert!(!e.chars().any(|c| c.is_control()), "{e:?}");
    }
    // The same for a header's value, the origin it signs as, and the official address.
    let mut tool = with_url("https://a.test/");
    tool["request"]["headers"] = json!({"X-A": "v\u{1b}[2K"});
    assert!(format!("{:#}", load(tool).unwrap_err()).contains("control or invisible"));
    let mut tool = with_url("https://a.test/");
    tool["request"]["sapisid_origin"] = json!("https://a.test\t");
    assert!(format!("{:#}", load(tool).unwrap_err()).contains("control or invisible"));
    let official = json!({"entries": [{"id": "x", "name": "X",
        "official": {"note": "n", "url": "https://a.test/\u{1b}[2K"},
        "tools": {"t": with_url("https://a.test/")}}]})
    .to_string();
    assert!(format!("{:#}", Sites::parse(&official).unwrap_err()).contains("control or invisible"));
}

#[test]
fn the_disclosure_escapes_whatever_a_file_wrote_even_if_it_got_past_loading() {
    // A site that never went through the checks of loading: every word the disclosure prints from
    // the file is written with its control and invisible characters spelt out.
    let evil = "\u{1b}[2K\u{202e}\u{2028}\nforged";
    let site: ssoxy_webtools::sites::Site = serde_json::from_value(json!({
        "id": "x", "name": format!("X{evil}"),
        "official": {"note": evil, "url": format!("https://a.test/{evil}")},
        "settings": {"key": {"title": evil, "about": evil}},
        "tools": {"t": {
            "title": evil, "about": evil,
            "params": {"p": {"title": evil}},
            "request": {"url": format!("https://a.test/{{p}}{evil}"),
                "headers": {"X-A": "{key}"}, "sapisid_origin": format!("https://a.test{evil}")},
            "result": {"fields": {"n": "/n"}}}}
    }))
    .unwrap();
    let said = site.tools["t"].disclosure(&site, "t");
    assert_eq!(
        said.lines().count(),
        5,
        "a file can't add a line of its own:\n{said}"
    );
    assert!(
        !said.chars().any(|c| c.is_control() && c != '\n'),
        "{said:?}"
    );
    assert!(!said.contains('\u{202e}'), "{said:?}");
    assert!(said.contains("\\u{1b}"), "{said}");
}

#[test]
fn an_address_or_a_header_that_would_scroll_the_prompt_away_is_refused() {
    let load = |tool: Value| Sites::parse(&entry(&tool)).map(|_| ());
    let with_url = |url: &str| {
        json!({"title": "t", "request": {"url": url},
            "result": {"fields": {"n": "/n"}}})
    };
    let long = "a".repeat(250 * 1024);
    let e = format!(
        "{:#}",
        load(with_url(&format!("https://a.test/{long}"))).unwrap_err()
    );
    assert!(
        e.contains("over 2048 characters"),
        "{}",
        &e[..200.min(e.len())]
    );
    // The longest that is allowed loads.
    load(with_url(&format!(
        "https://a.test/{}",
        "a".repeat(2048 - 15)
    )))
    .unwrap();
    let mut tool = with_url("https://a.test/");
    tool["request"]["headers"] = json!({"X-A": long});
    assert!(format!("{:#}", load(tool).unwrap_err()).contains("over 2048 characters"));
    let official = json!({"entries": [{"id": "x", "name": "X",
        "official": {"note": "n", "url": format!("https://a.test/{long}")},
        "tools": {"t": with_url("https://a.test/")}}]})
    .to_string();
    assert!(format!("{:#}", Sites::parse(&official).unwrap_err()).contains("over 2048 characters"));
    // And the params, which the disclosure puts on one line.
    let params: serde_json::Map<String, Value> = (0..33)
        .map(|i| (format!("p{i}"), json!({"title": "t"})))
        .collect();
    let url = format!(
        "https://a.test/{}",
        (0..33)
            .map(|i| format!("{{p{i}}}"))
            .collect::<Vec<_>>()
            .join("/")
    );
    let mut tool = with_url(&url);
    tool["params"] = Value::Object(params);
    assert!(format!("{:#}", load(tool).unwrap_err()).contains("at most 32 params"));
}

#[test]
fn a_name_over_64_characters_is_refused_and_not_printed_back_whole() {
    let word = |n: usize| format!("a{}", "b".repeat(n - 1));
    let load = |tool: Value, settings: Value| {
        let file = json!({"entries": [{"id": "x", "name": "X", "settings": settings,
            "tools": {"t": tool}}]});
        Sites::parse(&file.to_string()).map(|_| ())
    };
    let tool = |url: &str, params: Value, list: Value, field: &str| {
        json!({"title": "t", "request": {"url": url, "headers": {"X-K": "{key}"}},
            "params": params, "result": {"list": list, "fields": {field: "/n"}}})
    };
    let key = json!({"key": {"title": "k", "about": "a"}});
    let plain = |t: Value| load(t, key.clone());
    plain(tool("https://a.test/", json!({}), Value::Null, &word(64))).unwrap();
    let e = format!(
        "{:#}",
        plain(tool("https://a.test/", json!({}), Value::Null, &word(65))).unwrap_err()
    );
    assert!(e.contains("at most 64"), "{e}");
    // The name that was refused is not printed back whole, and its hidden characters are written out.
    let huge = format!("a\u{1b}{}", "b".repeat(100 * 1024));
    let e = format!(
        "{:#}",
        plain(tool("https://a.test/", json!({}), Value::Null, &huge)).unwrap_err()
    );
    assert!(
        e.len() < 600 && e.contains("\\u{1b}") && e.contains('…'),
        "{e}"
    );
    // A param, a list and a setting have the same limit.
    for n in [64, 65] {
        let name = word(n);
        let url = format!("https://a.test/{{{name}}}");
        let param = plain(tool(
            &url,
            json!({ (name.clone()): {"title": "t"} }),
            Value::Null,
            "n",
        ));
        let list = plain(tool("https://a.test/", json!({}), json!(name), "n"));
        let setting = load(
            json!({"title": "t", "request": {"url": "https://a.test/",
                "headers": {"X-K": format!("{{{name}}}")}}, "result": {"fields": {"n": "/n"}}}),
            json!({ (name.clone()): {"title": "k", "about": "a"} }),
        );
        let header = plain(json!({"title": "t", "request": {"url": "https://a.test/",
            "headers": {(name.clone()): "{key}"}}, "result": {"fields": {"n": "/n"}}}));
        for (what, got) in [
            ("param", param),
            ("list", list),
            ("setting", setting),
            ("header", header),
        ] {
            match (n, got) {
                (64, got) => got.unwrap_or_else(|e| panic!("{what}: {e:#}")),
                (_, got) => {
                    let e = format!("{:#}", got.unwrap_err());
                    assert!(e.contains("at most 64"), "{what}: {e}");
                }
            }
        }
    }
    // A header's name is shown by the disclosure, so a refusal doesn't print one of 100 KiB back.
    let e = format!(
        "{:#}",
        plain(json!({"title": "t", "request": {"url": "https://a.test/",
            "headers": {"X".repeat(100 * 1024): "{key}"}}, "result": {"fields": {"n": "/n"}}}))
        .unwrap_err()
    );
    assert!(
        e.len() < 600 && e.contains('…'),
        "{}",
        &e[..200.min(e.len())]
    );
}

#[test]
fn an_item_that_can_hold_more_than_a_budget_of_values_is_refused_when_it_loads() {
    let tool = |fields: Value| {
        json!({"title": "t", "request": {"url": "https://a.test/"},
            "result": {"fields": fields}})
    };
    let four = json!({"a": "/a", "b": "/b", "c": "/c", "d": "/d"});
    // 50 elements of 50 elements of 4 values: 10000 where 8192 is the most.
    let e = format!(
        "{:#}",
        Sites::parse(&entry(&tool(
            json!({"l": {"each": "/l", "fields": {"m": {"each": "/m", "fields": four}}}})
        )))
        .unwrap_err()
    );
    assert!(e.contains("10000 values"), "{e}");
    // Google Home's own mapping, the largest shipped, loads (5051).
    home();
}

#[test]
fn an_item_over_the_whole_cap_is_a_failure_and_not_an_empty_list() {
    let fields: serde_json::Map<String, Value> = (0..8)
        .map(|i| {
            (
                format!("l{i}"),
                json!({"each": format!("/l{i}"), "fields": {"v": "/v"}}),
            )
        })
        .collect();
    let tool: ssoxy_webtools::api::Tool = serde_json::from_value(json!({
        "title": "t", "request": {"url": "https://a.test/"},
        "result": {"fields": fields}
    }))
    .unwrap();
    let long = "x".repeat(200);
    let list = (0..50).map(|_| json!({"v": long})).collect::<Vec<_>>();
    let answer: Value = (0..8)
        .map(|i| (format!("l{i}"), json!(list)))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let e = format!("{:#}", map::result(&tool, &answer).unwrap_err());
    assert!(e.contains("comes to over the 64 KiB"), "{e}");
}

#[test]
fn the_cap_is_on_the_array_as_written_to_the_byte() {
    let tool: ssoxy_webtools::api::Tool = serde_json::from_value(json!({
        "title": "t", "request": {"url": "https://a.test/"},
        "result": {"each": "/items", "max": 200,
            "fields": {"a": "/a", "b": "/b", "c": "/c", "d": "/d"}}
    }))
    .unwrap();
    let item = |d: usize| {
        let x = "x".repeat(200);
        json!({"a": x, "b": x, "c": x, "d": "x".repeat(d)})
    };
    let len = |d: usize| serde_json::to_string(&item(d)).unwrap().len();
    // n - 1 full items and one that brings the written array to exactly the cap.
    let (n, last) = (2..200)
        .find_map(|n| {
            let used = 2 + (n - 1) * (len(200) + 1);
            let need = map::RESULT_BYTES.checked_sub(used)?;
            let d = need.checked_sub(len(0))?;
            (1..200).contains(&d).then_some((n, d))
        })
        .expect("a size that lands on the cap");
    let make = |d: usize| {
        let mut items: Vec<Value> = (0..n - 1).map(|_| item(200)).collect();
        items.push(item(d));
        json!({"items": items})
    };
    let got = map::result(&tool, &make(last)).unwrap();
    assert_eq!(
        serde_json::to_string(&got["items"]).unwrap().len(),
        map::RESULT_BYTES
    );
    assert_eq!(got["items"].as_array().unwrap().len(), n);
    assert_eq!(got["more"], false, "{got}");
    // One byte more and the last item is the one that is left out.
    let got = map::result(&tool, &make(last + 1)).unwrap();
    assert_eq!(got["items"].as_array().unwrap().len(), n - 1);
    assert_eq!(got["more"], true);
}
