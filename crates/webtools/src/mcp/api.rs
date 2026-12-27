//! The API tools of the catalog's entries (ADR 0076) as MCP tools beside `search` and `fetch`,
//! named `<entry id>_<tool>`. Only an entry the user turned on is served: its hosts are allowed,
//! and either every setting its tools need is set or the user listed the host by name. A wildcard
//! (`*`, `*.google.com`) alone turns nothing on, so the list a host reads stays as short as what
//! the user opted into. Every call is one request made with the
//! user's session by `ssoxy request` ([`crate::api::send`]), and only the fields the recipe maps
//! come back.
use super::{Server, lean, or_failure, run};
use crate::act::Acts;
use crate::api::body::{self, Prepared};
use crate::api::recipe::{Kind, Tool as Recipe};
use crate::api::send::Requests;
use crate::api::{Setting, map};
use crate::failure::{Code, Failure};
use crate::sites::Site;
use anyhow::Result;
use rmcp::handler::server::router::tool::ToolRoute;
use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// How many calls are in flight at once, over all tools. Each is a process, and holds up to
/// 16 MiB of answer and a `Value` several times that, so an agent that asks for twenty devices'
/// states at once gets four at a time and the rest wait their turn.
pub const CALLS_AT_ONCE: usize = 4;

/// The settings by entry and name: `web.settings`, or none when the config file can't be read.
type Settings = BTreeMap<String, BTreeMap<String, String>>;

/// What serving API tools needs of the process around it.
pub struct Api {
    requests: Arc<dyn Requests>,
    /// The config file, for the message that asks the user for a setting.
    config: String,
    /// The user's settings, `web.settings` of the config file, read at each call: none when the
    /// file can't be read, which is not the same as no setting being set.
    settings: Arc<dyn Fn() -> Option<Settings> + Send + Sync>,
    /// Whoever is in flight holds a permit ([`CALLS_AT_ONCE`]).
    calls: tokio::sync::Semaphore,
    /// Whether the user allowed a host (`allow` in the config file).
    allowed: Box<dyn Fn(&str) -> bool + Send + Sync>,
    /// Whether the user listed a host by its own name in `allow`, not through a wildcard.
    listed: Box<dyn Fn(&str) -> bool + Send + Sync>,
}

impl Api {
    pub fn new(
        requests: Arc<dyn Requests>,
        config: impl Into<String>,
        settings: impl Fn() -> Option<Settings> + Send + Sync + 'static,
        allowed: impl Fn(&str) -> bool + Send + Sync + 'static,
        listed: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        Api {
            requests,
            config: config.into(),
            settings: Arc::new(settings),
            calls: tokio::sync::Semaphore::new(CALLS_AT_ONCE),
            allowed: Box::new(allowed),
            listed: Box::new(listed),
        }
    }
}

/// What a call needs to run, shared by the closures of a server's routes.
struct Call {
    site: String,
    tool: Recipe,
    settings: BTreeMap<String, Setting>,
    api: Arc<Api>,
}

impl Call {
    /// The tool's answer for the agent's `args`.
    async fn make(&self, args: Option<JsonObject>) -> Result<Value> {
        let given = body::given(&self.tool, args.as_ref())?;
        let Some(all) = (self.api.settings)() else {
            return Err(unreadable(&self.api.config));
        };
        let values = all.get(&self.site).cloned().unwrap_or_default();
        let prepared = body::prepare(
            &self.site,
            &self.tool,
            &self.settings,
            &given,
            &values,
            &self.api.config,
        )?;
        self.answer(&prepared).await
    }

    async fn answer(&self, req: &Prepared) -> Result<Value> {
        // Waits its turn; a call that is cancelled while it waits gives nothing up.
        let _turn = self.api.calls.acquire().await.map_err(|_| {
            Failure::new(Code::Other, "ssoxy is shutting down: no API call can start")
        })?;
        let reply = self.api.requests.send(req).await?;
        if reply.status >= 400 {
            let host = req.url.host_str().unwrap_or_default().to_owned();
            let f = Failure {
                status: Some(reply.status),
                ..Failure::new(
                    Code::HttpStatus,
                    format!("{host} answered {}", reply.status),
                )
                .host(host.clone())
            };
            // What a refusal of the web app's own API usually means, and when to back off, as the
            // pages of a site say it (`rate_limited` for 429, `retry_after_s` for a 5xx).
            let wait = crate::failure::RATE_LIMIT_WAIT_S;
            return Err(match reply.status {
                429 => Failure {
                    status: Some(429),
                    retry_after_s: Some(wait),
                    ..Failure::new(
                        Code::RateLimited,
                        format!("{host} asked ssoxy to slow down (HTTP 429)"),
                    )
                    .host(host)
                    .agent(format!(
                        "Wait {wait} seconds before the next call to this service, or use another \
                         source."
                    ))
                },
                400 | 401 | 403 => f.agent(
                    "The service refused the request: the user's sign-in may have lapsed, or a \
                     setting of this tool (the web app's API key) is wrong or has changed. Ask \
                     the user to open the service in their browser and check.",
                ),
                500..=599 => Failure {
                    retry_after_s: Some(wait),
                    ..f.agent(format!(
                        "The service failed on its side. Try again after {wait} seconds, or use \
                         another source."
                    ))
                },
                _ => f,
            }
            .into());
        }
        let answer: Value = serde_json::from_slice(&reply.body).map_err(|_| {
            Failure::new(
                Code::Other,
                "the service's answer is not JSON: it may have changed",
            )
        })?;
        map::result(&self.tool, &answer)
    }
}

/// The failure of a call when the config file can't be read: it names the file, and says nothing
/// of what is in it or of what the parser found there, which may be a setting.
fn unreadable(config: &str) -> anyhow::Error {
    Failure::new(
        Code::Other,
        format!("ssoxy could not read the config file {config}, which holds the tool's settings"),
    )
    .agent(
        "This is for the user to fix: don't look for another way. Tell them what the message \
         says, then call again once they have.",
    )
    .user(format!(
        "fix {config}: it is not valid JSON with comments, so ssoxy can't read it. ssoxy reads it \
         again at the next call."
    ))
    .into()
}

impl<B: Acts + 'static> Server<B> {
    /// Serves the API tools of the entries in the catalog whose hosts the user allowed.
    pub fn with_api(mut self, api: Api) -> Self {
        let api = Arc::new(api);
        for site in self.web.sites().iter().filter(|s| !s.tools.is_empty()) {
            let hosts: Vec<String> = site.tools.values().filter_map(Recipe::host).collect();
            // A built-in entry is there for everybody: only one the user added says it waits.
            let says = |why: String| {
                if site.source.is_some() {
                    ssoxy_core::eprintln!(
                        "ssoxy web: the API tools of `{}` are not served {why}",
                        site.id
                    );
                }
            };
            if let Some(blocked) = hosts.iter().find(|h| !(api.allowed)(h)) {
                says(format!(
                    "until you allow `{blocked}`: `{}`",
                    ssoxy_core::allow::add_command(blocked)
                ));
                continue;
            }
            // Turned on: every setting a tool needs is set, or the user named the host, which the
            // docs tell them to do. A wildcard in `allow` (the Calendar recipes ask for
            // `*.google.com`) covers the host but is no wish for these tools.
            let needs: Vec<String> = (site.tools.values())
                .flat_map(|t| t.needs(&site.settings))
                .collect();
            let all = (api.settings)().unwrap_or_default();
            let set = |n: &String| {
                (all.get(&site.id))
                    .and_then(|v| v.get(n))
                    .is_some_and(|v| !v.trim().is_empty())
            };
            let named = hosts.iter().all(|h| (api.listed)(h));
            if !named && !needs.iter().all(set) {
                says(format!(
                    "until you set `web.settings.{}` ({}) or allow the host by its name \
                     (`{}`): `allow` covers it with a wildcard only",
                    site.id,
                    needs.join(", "),
                    ssoxy_core::allow::add_command(hosts.first().map_or("", String::as_str))
                ));
                continue;
            }
            for (name, tool) in &site.tools {
                let mcp = Recipe::mcp_name(&site.id, name);
                if self.tool_router.has_route(&mcp) {
                    ssoxy_core::eprintln!(
                        "ssoxy web: `{mcp}` is a tool already: its API tool is left out"
                    );
                    continue;
                }
                let call = Arc::new(Call {
                    site: site.id.clone(),
                    tool: tool.clone(),
                    settings: site.settings.clone(),
                    api: api.clone(),
                });
                let route = ToolRoute::new_dyn(describe(site, name, tool), move |ctx| {
                    let call = call.clone();
                    Box::pin(async move {
                        let args = ctx.arguments;
                        let done = call.make(args);
                        Ok(run(ctx.request_context, done, |_| false).await?.into())
                    })
                });
                self.tool_router.add_route(route);
            }
        }
        self
    }
}

/// The MCP tool for `tool` of `site`.
fn describe(site: &Site, name: &str, tool: &Recipe) -> Tool {
    let official = match &site.official {
        Some(o) => format!(" Official route: {} ({}).", o.note, o.url),
        None => String::new(),
    };
    let about = tool
        .about
        .as_deref()
        .map(|a| format!(" {a}"))
        .unwrap_or_default();
    let text = format!(
        "{}.{about} Unofficial: this uses {}'s web app API with the user's session, which the \
         service can change without notice.{official}",
        tool.title.trim_end_matches('.'),
        site.name
    );
    // `access: read` is the file author's word, and a `POST` to a `$rpc` endpoint reads as well as
    // writes. So only an entry that ships with ssoxy, which was reviewed, tells the host that its
    // tools only read; a user's file leaves the hints out, and the host takes the cautious default
    // (it may change things), so it asks before a call as it would for any tool it can't vouch for.
    let title = format!("{}: {}", site.name, tool.title);
    let annotations = match site.source {
        None => ToolAnnotations::with_title(title)
            .read_only(true)
            .destructive(false)
            .idempotent(true)
            .open_world(true),
        Some(_) => ToolAnnotations::with_title(title),
    };
    let output = or_failure(&output_schema(tool));
    let mut route = Tool::new(
        Recipe::mcp_name(&site.id, name),
        text,
        Arc::new(lean(&input_schema(tool))),
    )
    .annotate(annotations);
    route.output_schema = Some(Arc::new(lean(&output)));
    route
}

/// The arguments: one property per param.
fn input_schema(tool: &Recipe) -> JsonObject {
    let mut props = serde_json::Map::new();
    for (name, p) in &tool.params {
        let max = p.max_length.unwrap_or(crate::api::recipe::VALUE_MAX);
        let mut prop = match p.kind {
            Kind::String => json!({ "type": "string", "minLength": 1, "maxLength": max }),
            Kind::Integer => {
                let mut v = json!({ "type": "integer" });
                if let Some(m) = p.min {
                    v["minimum"] = json!(m);
                }
                if let Some(m) = p.max {
                    v["maximum"] = json!(m);
                }
                v
            }
            Kind::Boolean => json!({ "type": "boolean" }),
            Kind::List => json!({
                "type": "array",
                "items": { "type": "string", "minLength": 1, "maxLength": max },
                "minItems": 1,
                "maxItems": p.max_items.unwrap_or(crate::api::recipe::LIST_MAX),
            }),
        };
        prop["description"] = json!(p.title);
        props.insert(name.clone(), prop);
    }
    let schema = json!({
        "type": "object",
        "properties": props,
        "required": tool.params.keys().collect::<Vec<_>>(),
        "additionalProperties": false,
    });
    schema.as_object().cloned().unwrap_or_default()
}

/// The answer: the list of items with the fields the recipe maps, and the usual counts.
fn output_schema(tool: &Recipe) -> JsonObject {
    fn item(fields: &BTreeMap<String, crate::api::recipe::Field>) -> Value {
        let props: serde_json::Map<String, Value> = fields
            .iter()
            .map(|(k, f)| {
                let v = match f {
                    crate::api::recipe::Field::Each(n) => {
                        json!({ "type": "array", "items": item(&n.fields) })
                    }
                    _ => json!({}),
                };
                (k.clone(), v)
            })
            .collect();
        json!({ "type": "object", "properties": props })
    }
    let list = tool.result.list_name();
    let schema = json!({
        "type": "object",
        "properties": {
            list: { "type": "array", "items": item(&tool.result.fields) },
            format!("{list}_total"): { "type": "integer", "description": "How many the service has." },
            "more": { "type": "boolean", "description": "The service has more than the list shows." },
            "warnings": { "type": "array", "items": { "type": "string" } },
        },
        "required": [list, format!("{list}_total"), "more"],
    });
    schema.as_object().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::send::Reply;
    use crate::mcp::tests::TestHost;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    const LIST: &str = include_str!("../../tests/fixtures/api/google-home-list_devices.json");
    const STATE: &str = include_str!("../../tests/fixtures/api/google-home-get_device_state.json");

    /// What the service answers, and the requests it was sent.
    struct Fake {
        answers: Mutex<Vec<(u16, String)>>,
        seen: Mutex<Vec<Prepared>>,
    }

    impl Requests for Fake {
        fn send<'a>(
            &'a self,
            req: &'a Prepared,
        ) -> Pin<Box<dyn Future<Output = Result<Reply>> + Send + 'a>> {
            Box::pin(async move {
                self.seen.lock().unwrap().push(Prepared {
                    url: req.url.clone(),
                    method: req.method.clone(),
                    headers: req.headers.clone(),
                    body: req.body.clone(),
                    sapisid_origin: req.sapisid_origin.clone(),
                    secrets: req.secrets.clone(),
                });
                let (status, body) = self.answers.lock().unwrap().remove(0);
                Ok(Reply {
                    status,
                    body: body.into_bytes(),
                })
            })
        }
    }

    fn serving(
        answers: Vec<(u16, &str)>,
        key: Option<&str>,
        allowed: bool,
        listed: bool,
    ) -> (Server<crate::tools::tests::Fake>, Arc<Fake>) {
        let key = key.map(str::to_owned);
        serving_with(
            answers,
            move || {
                Some(match &key {
                    Some(k) => BTreeMap::from([(
                        "google-home".to_owned(),
                        BTreeMap::from([("key".to_owned(), k.clone())]),
                    )]),
                    None => BTreeMap::new(),
                })
            },
            allowed,
            listed,
        )
    }

    /// [`serving`], with the settings the closure says (none: the config can't be read).
    fn serving_with(
        answers: Vec<(u16, &str)>,
        settings: impl Fn() -> Option<Settings> + Send + Sync + 'static,
        allowed: bool,
        listed: bool,
    ) -> (Server<crate::tools::tests::Fake>, Arc<Fake>) {
        let fake = Arc::new(Fake {
            answers: Mutex::new(
                answers
                    .into_iter()
                    .map(|(s, b)| (s, b.to_owned()))
                    .collect(),
            ),
            seen: Mutex::default(),
        });
        let api = Api::new(
            fake.clone(),
            "config.jsonc",
            settings,
            move |_| allowed,
            move |_| listed,
        );
        let server = Server::new(
            crate::tools::tests::web(vec![]),
            crate::tools::actions::Acting::new(
                std::env::temp_dir().join("ssoxy-unused-actions.jsonl"),
            ),
        )
        .with_api(api);
        (server, fake)
    }

    fn host(server: Server<crate::tools::tests::Fake>) -> TestHost {
        TestHost::current(server, json!({ "elicitation": { "form": {} } }))
    }

    async fn call(host: &mut TestHost, tool: &str, args: Value) -> Value {
        host.ask("tools/call", json!({ "name": tool, "arguments": args }))
            .await
    }

    /// `access: read` is a file's own word: only a built-in entry tells the host a tool reads.
    #[test]
    fn a_users_file_gets_no_read_only_hint_and_a_built_in_one_does() {
        let hints = |sites: &crate::sites::Sites| {
            let site = sites.iter().find(|s| s.id == "google-home").unwrap();
            let (name, tool) = site.tools.iter().next().unwrap();
            let a = describe(site, name, tool).annotations.unwrap();
            (a.read_only_hint, a.destructive_hint, a.idempotent_hint)
        };
        assert_eq!(
            hints(&crate::sites::Sites::built_in().unwrap()),
            (Some(true), Some(false), Some(true))
        );
        // The same file as the user's, in place of the built-in one.
        let dir = tempfile::tempdir().unwrap();
        let text = crate::sites::BUILT_IN
            .iter()
            .find(|(n, _)| *n == "google-home")
            .unwrap()
            .1;
        std::fs::write(dir.path().join("google-home.jsonc"), text).unwrap();
        let theirs = crate::sites::Sites::load(dir.path()).unwrap();
        assert_eq!(hints(&theirs), (None, None, None));
    }

    #[tokio::test]
    async fn the_tools_are_served_only_once_their_hosts_are_allowed() {
        let (server, _) = serving(vec![], None, false, false);
        let names: Vec<String> = server
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        assert!(
            !names.iter().any(|n| n.starts_with("google-home")),
            "{names:?}"
        );
        let (server, _) = serving(vec![], None, true, true);
        let tools = server.tool_router.list_all();
        let home: Vec<_> = tools
            .iter()
            .filter(|t| t.name.starts_with("google-home_"))
            .collect();
        let names: Vec<&str> = home.iter().map(|t| t.name.as_ref()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(
            names.contains(&"google-home_list_devices")
                && names.contains(&"google-home_get_device_state")
        );
        for t in &home {
            let said = t.description.as_deref().unwrap();
            assert!(said.contains("Unofficial"), "{said}");
            assert!(
                said.contains("developers.home.google.com/mcp/home"),
                "{said}"
            );
            let a = t.annotations.as_ref().unwrap();
            assert_eq!(
                (a.read_only_hint, a.destructive_hint),
                (Some(true), Some(false))
            );
            assert!(t.output_schema.is_some());
        }
        let state = home
            .iter()
            .find(|t| t.name == "google-home_get_device_state")
            .unwrap();
        assert_eq!(
            state.input_schema["properties"]["device_ids"]["type"],
            "array"
        );
        assert_eq!(state.input_schema["required"], json!(["device_ids"]));
        // The built-in tools are all still there.
        assert!(tools.iter().any(|t| t.name == "fetch"));
    }

    #[tokio::test]
    async fn a_call_makes_one_request_and_returns_only_the_mapped_fields() {
        let (server, fake) = serving(vec![(200, LIST)], Some("AIzaInventedKey"), true, true);
        let mut host = host(server);
        let got = call(&mut host, "google-home_list_devices", json!({})).await;
        assert_eq!(got["isError"], false, "{got}");
        let v = &got["structuredContent"];
        assert_eq!(v["devices_total"], 3);
        assert_eq!(v["devices"][1]["name"], "Living room TV");
        // The same JSON as text, and neither holds what the answer had besides.
        let text = got["content"][0]["text"].as_str().unwrap();
        for secret in [
            "INVENTED-LOCAL-AUTH-TOKEN",
            "example.invalid",
            "Invented Road",
            "AIzaInventedKey",
        ] {
            assert!(
                !text.contains(secret) && !v.to_string().contains(secret),
                "{secret}: {text}"
            );
        }
        let seen = fake.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].sapisid_origin.as_deref(),
            Some("https://home.google.com")
        );
        assert!(
            seen[0]
                .headers
                .iter()
                .any(|(n, v)| n == "X-Goog-Api-Key" && v == "AIzaInventedKey")
        );
    }

    #[tokio::test]
    async fn the_state_of_the_devices_asked_for_comes_back() {
        let (server, fake) = serving(vec![(200, STATE)], Some("k"), true, true);
        let mut host = host(server);
        let got = call(
            &mut host,
            "google-home_get_device_state",
            json!({"device_ids": ["dev-001", "dev-002"]}),
        )
        .await;
        assert_eq!(got["isError"], false, "{got}");
        assert_eq!(
            got["structuredContent"]["devices"][0]["traits"][0]["parameters"][0]["value"],
            true
        );
        assert_eq!(
            fake.seen.lock().unwrap()[0].body.as_deref(),
            Some(r#"[[["dev-001"],["dev-002"]]]"#)
        );
        // Wrong params never reach the service.
        let bad = call(
            &mut host,
            "google-home_get_device_state",
            json!({"device_ids": "dev-001"}),
        )
        .await;
        assert_eq!(bad["isError"], true);
        assert_eq!(
            bad["structuredContent"]["error"]["code"], "invalid_input",
            "{bad}"
        );
        assert_eq!(fake.seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_missing_setting_is_a_failure_that_says_how_to_set_it() {
        let (server, fake) = serving(vec![], None, true, true);
        let mut host = host(server);
        let got = call(&mut host, "google-home_list_devices", json!({})).await;
        assert_eq!(got["isError"], true, "{got}");
        let e = &got["structuredContent"]["error"];
        assert_eq!(e["code"], "invalid_input");
        assert!(e["message"].as_str().unwrap().contains("`key`"), "{e}");
        assert!(e["user"].as_str().unwrap().contains("config.jsonc"), "{e}");
        assert!(fake.seen.lock().unwrap().is_empty(), "nothing was sent");
    }

    #[tokio::test]
    async fn a_refusal_names_the_status_and_never_the_answers_words() {
        let (server, _) = serving(
            vec![(403, "INVENTED-REFUSAL-BODY with a token")],
            Some("k"),
            true,
            true,
        );
        let mut host = host(server);
        let got = call(&mut host, "google-home_list_devices", json!({})).await;
        assert_eq!(got["isError"], true);
        let e = &got["structuredContent"]["error"];
        assert_eq!(
            (e["code"].as_str(), e["status"].as_u64()),
            (Some("http_status"), Some(403))
        );
        assert!(!got.to_string().contains("INVENTED-REFUSAL-BODY"), "{got}");
    }

    #[tokio::test]
    async fn an_answer_that_is_not_json_is_a_failure_that_quotes_nothing() {
        let (server, _) = serving(
            vec![(200, "<html>INVENTED-PAGE</html>")],
            Some("k"),
            true,
            true,
        );
        let mut host = host(server);
        let got = call(&mut host, "google-home_list_devices", json!({})).await;
        assert_eq!(got["isError"], true);
        assert!(!got.to_string().contains("INVENTED-PAGE"), "{got}");
    }

    #[tokio::test]
    async fn a_rate_limit_and_a_server_failure_say_when_to_try_again() {
        for (status, code) in [(429u16, "rate_limited"), (503, "http_status")] {
            let (server, _) = serving(vec![(status, "INVENTED-BODY")], Some("k"), true, true);
            let mut host = host(server);
            let got = call(&mut host, "google-home_list_devices", json!({})).await;
            let e = &got["structuredContent"]["error"];
            assert_eq!(e["code"], code, "{got}");
            assert_eq!(e["status"], status, "{got}");
            assert_eq!(e["retry_after_s"], 60, "{got}");
            assert!(!got.to_string().contains("INVENTED-BODY"), "{got}");
        }
        // A 404 has no wait to give.
        let (server, _) = serving(vec![(404, "x")], Some("k"), true, true);
        let mut host = host(server);
        let got = call(&mut host, "google-home_list_devices", json!({})).await;
        assert!(
            got["structuredContent"]["error"]["retry_after_s"].is_null(),
            "{got}"
        );
    }

    /// What turns the tools on: the host allowed, and the settings set or the host named.
    #[tokio::test]
    async fn a_wildcard_allow_alone_serves_nothing() {
        let served = |key: Option<&str>, allowed: bool, listed: bool| {
            let (server, _) = serving(vec![], key, allowed, listed);
            (server.tool_router.list_all().iter())
                .filter(|t| t.name.starts_with("google-home_"))
                .count()
        };
        // `*` or `*.google.com`: allowed, not named, no key: not served.
        assert_eq!(served(None, true, false), 0);
        // The same with the key set: the user has set the entry up.
        assert_eq!(served(Some("AIzaInventedKey"), true, false), 2);
        // The host named, with no key yet: served, and a call says where the key goes.
        assert_eq!(served(None, true, true), 2);
        // Not allowed at all: nothing, key or no key.
        assert_eq!(served(Some("AIzaInventedKey"), false, false), 0);
        // A blank key is none.
        assert_eq!(served(Some("  "), true, false), 0);
    }

    #[tokio::test]
    async fn a_config_that_cant_be_read_is_said_and_not_taken_for_a_missing_setting() {
        let (server, fake) = serving_with(vec![], || None, true, true);
        let mut host = host(server);
        let got = call(&mut host, "google-home_list_devices", json!({})).await;
        assert_eq!(got["isError"], true, "{got}");
        let e = &got["structuredContent"]["error"];
        let said = e["message"].as_str().unwrap();
        assert!(
            said.contains("could not read the config file config.jsonc"),
            "{got}"
        );
        assert!(!got.to_string().contains("is not set"), "{got}");
        assert!(
            e["user"].as_str().unwrap().contains("config.jsonc"),
            "{got}"
        );
        assert!(fake.seen.lock().unwrap().is_empty(), "nothing was sent");
    }

    /// A service that takes a while, and counts how many calls are in it at once.
    struct Slow {
        now: std::sync::atomic::AtomicUsize,
        most: std::sync::atomic::AtomicUsize,
    }

    impl Requests for Slow {
        fn send<'a>(
            &'a self,
            _: &'a Prepared,
        ) -> Pin<Box<dyn Future<Output = Result<Reply>> + Send + 'a>> {
            use std::sync::atomic::Ordering::SeqCst;
            Box::pin(async move {
                let n = self.now.fetch_add(1, SeqCst) + 1;
                self.most.fetch_max(n, SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                self.now.fetch_sub(1, SeqCst);
                Ok(Reply {
                    status: 200,
                    body: LIST.as_bytes().to_vec(),
                })
            })
        }
    }

    #[tokio::test]
    async fn no_more_than_four_calls_are_in_flight_at_once() {
        use std::sync::atomic::Ordering::SeqCst;
        let slow = Arc::new(Slow {
            now: Default::default(),
            most: Default::default(),
        });
        let api = Arc::new(Api::new(
            slow.clone(),
            "config.jsonc",
            || {
                Some(BTreeMap::from([(
                    "google-home".to_owned(),
                    BTreeMap::from([("key".to_owned(), "k".to_owned())]),
                )]))
            },
            |_| true,
            |_| true,
        ));
        let sites = crate::sites::Sites::built_in().unwrap();
        let site = sites.iter().find(|s| s.id == "google-home").unwrap();
        let call = Arc::new(Call {
            site: site.id.clone(),
            tool: site.tools["list_devices"].clone(),
            settings: site.settings.clone(),
            api,
        });
        let all: Vec<_> = (0..12)
            .map(|_| {
                let call = call.clone();
                tokio::spawn(async move { call.make(None).await })
            })
            .collect();
        for one in all {
            one.await
                .unwrap()
                .expect("every call is answered in its turn");
        }
        let most = slow.most.load(SeqCst);
        assert!((2..=CALLS_AT_ONCE).contains(&most), "{most} at once");
        assert_eq!(slow.now.load(SeqCst), 0);
    }
}
