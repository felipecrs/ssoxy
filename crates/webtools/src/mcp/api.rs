//! The API tools of the catalog's entries (ADR 0076) as MCP tools beside `search` and `fetch`,
//! named `<entry id>_<tool>`. Only an entry whose hosts the user allowed is served, so the list a
//! host reads stays as short as what the user opted into. Every call is one request made with the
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

/// What serving API tools needs of the process around it.
pub struct Api {
    requests: Arc<dyn Requests>,
    /// The config file, for the message that asks the user for a setting.
    config: String,
    /// The user's settings, `web.settings` of the config file, read at each call.
    settings: Arc<dyn Fn() -> BTreeMap<String, BTreeMap<String, String>> + Send + Sync>,
    /// Whether the user allowed a host (`allow` in the config file).
    allowed: Box<dyn Fn(&str) -> bool + Send + Sync>,
}

impl Api {
    pub fn new(
        requests: Arc<dyn Requests>,
        config: impl Into<String>,
        settings: impl Fn() -> BTreeMap<String, BTreeMap<String, String>> + Send + Sync + 'static,
        allowed: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        Api {
            requests,
            config: config.into(),
            settings: Arc::new(settings),
            allowed: Box::new(allowed),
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
        let all = (self.api.settings)();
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
        let reply = self.api.requests.send(req).await?;
        if reply.status >= 400 {
            let host = req.url.host_str().unwrap_or_default().to_owned();
            let f = Failure {
                status: Some(reply.status),
                ..Failure::new(
                    Code::HttpStatus,
                    format!("{host} answered {}", reply.status),
                )
                .host(host)
            };
            // What a refusal of the web app's own API usually means.
            return Err(match reply.status {
                400 | 401 | 403 => f.agent(
                    "The service refused the request: the user's sign-in may have lapsed, or a \
                     setting of this tool (the web app's API key) is wrong or has changed. Ask \
                     the user to open the service in their browser and check.",
                ),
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

impl<B: Acts + 'static> Server<B> {
    /// Serves the API tools of the entries in the catalog whose hosts the user allowed.
    pub fn with_api(mut self, api: Api) -> Self {
        let api = Arc::new(api);
        for site in self.web.sites().iter().filter(|s| !s.tools.is_empty()) {
            let hosts: Vec<String> = site.tools.values().filter_map(Recipe::host).collect();
            if let Some(blocked) = hosts.iter().find(|h| !(api.allowed)(h)) {
                // A built-in entry is there for everybody: only one the user added says it waits.
                if site.source.is_some() {
                    ssoxy_core::eprintln!(
                        "ssoxy web: the API tools of `{}` are not served until you allow \
                         `{blocked}`: `ssoxy allow add {blocked}`",
                        site.id
                    );
                }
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
        let key = key.map(str::to_owned);
        let api = Api::new(
            fake.clone(),
            "config.jsonc",
            move || match &key {
                Some(k) => BTreeMap::from([(
                    "google-home".to_owned(),
                    BTreeMap::from([("key".to_owned(), k.clone())]),
                )]),
                None => BTreeMap::new(),
            },
            move |_| allowed,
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
        let (server, _) = serving(vec![], None, false);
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
        let (server, _) = serving(vec![], None, true);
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
        let (server, fake) = serving(vec![(200, LIST)], Some("AIzaInventedKey"), true);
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
        let (server, fake) = serving(vec![(200, STATE)], Some("k"), true);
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
        let (server, fake) = serving(vec![], None, true);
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
        let (server, _) = serving(vec![(200, "<html>INVENTED-PAGE</html>")], Some("k"), true);
        let mut host = host(server);
        let got = call(&mut host, "google-home_list_devices", json!({})).await;
        assert_eq!(got["isError"], true);
        assert!(!got.to_string().contains("INVENTED-PAGE"), "{got}");
    }
}
