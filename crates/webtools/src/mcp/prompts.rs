//! MCP prompts: ready-made requests the user picks in their host, as slash commands
//! (2025-11-25 and 2026-07-28, "Prompts"), and completions of their arguments from the loaded
//! catalog ("Completion"). docs/adr/0020-mcp-prompts.md says why these and not the other newer
//! MCP features.
use super::Server;
use crate::act::Acts;
use crate::failure::{Code, Failure};
use crate::sites::Kind;
use rmcp::ErrorData;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CompleteRequestParams, CompleteResult, CompletionInfo, GetPromptResult, PromptMessage, Role,
};
use rmcp::{prompt, prompt_router};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
pub struct CompareArgs {
    /// The product, as you would search for it in a store: "ssd nvme 1tb".
    pub product: String,
    /// Store ids, separated by commas. Leave it out for the default stores.
    pub stores: Option<String>,
}

#[prompt_router(vis = "pub(super)")]
impl<B: Acts + 'static> Server<B> {
    /// Find the cheapest offers for a product across stores, with each store's cashback.
    #[prompt(name = "compare_prices")]
    async fn compare_prices(
        &self,
        Parameters(a): Parameters<CompareArgs>,
    ) -> Result<GetPromptResult, ErrorData> {
        let sites = self.web.sites();
        let product = a.product.trim();
        if product.is_empty() {
            return Err(invalid("`product` is empty: name the product"));
        }
        let mut stores = Vec::new();
        for id in listed(a.stores.as_deref().unwrap_or_default()) {
            let site = (sites.get(Kind::Shop, id)).map_err(|e| invalid(&format!("{e:#}")))?;
            stores.push(site.id.clone());
        }
        let args = match stores.is_empty() {
            true => String::new(),
            false => format!(", `sources: {}`", serde_json::json!(stores)),
        };
        let text = format!(
            "Find the best offers for \"{product}\".\n\
             1. Call `search_products` with `query: {}`, `sort: \"price\"`, `detail: \
             \"full\"`{args}.\n\
             2. Leave out results that are another product (an accessory, another model or \
             size) and repeated listings.\n\
             3. Call `fetch` on the cheapest offer left at each store, to check it still \
             stands: leave out an offer whose page shows another product or no stock. A \
             results page can be out of date, so take the price its page shows, unless that \
             is the result's `card_price` (the card price; a product page may show only that): \
             then keep the result's `price`, which a buyer pays by PIX. Skip this for Google \
             Shopping offers: their link opens Google's own page, so keep their price.\n\
             4. Call `search_cashback` for the stores of the three cheapest offers left, with each \
             store's id as `store`, or, for an offer of a store that lists others' offers ({}), \
             its `seller`.\n\
             5. Answer with a table, cheapest first: store, product, price, shipping, seller, \
             cashback and link. Then say which stores or pages failed and why.",
            serde_json::json!(product),
            sites.reseller_ids(),
        );
        Ok(
            GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                .with_description(format!("Compare prices for {product}")),
        )
    }
}

impl<B: Acts + 'static> Server<B> {
    /// Suggestions for the argument `request` names, from the loaded catalog: store ids for
    /// `compare_prices`' `stores`. Nothing for anything else.
    pub(super) fn completions(&self, request: &CompleteRequestParams) -> CompleteResult {
        let arg = &request.argument;
        let values = match (request.r#ref.as_prompt_name(), arg.name.as_str()) {
            (Some("compare_prices"), "stores") => {
                let ids = self.web.sites().of(Kind::Shop).map(|s| s.id.as_str());
                more(&arg.value, ids)
            }
            _ => Vec::new(),
        };
        let total = values.len();
        let shown: Vec<String> = values
            .into_iter()
            .take(CompletionInfo::MAX_VALUES)
            .collect();
        let more = total > shown.len();
        let info = CompletionInfo::with_pagination(shown, Some(total as u32), more)
            .expect("at most MAX_VALUES");
        CompleteResult::new(info)
    }
}

/// A wrong argument, as the host shows it: `-32602` with `message`, and the [`Failure`] the
/// tools answer, under `error`, as its data.
fn invalid(message: &str) -> ErrorData {
    let failed = serde_json::json!({ "error": Failure::new(Code::InvalidInput, message) });
    ErrorData::invalid_params(message.to_owned(), Some(failed))
}

/// The ids in `value`, a list separated by commas.
fn listed(value: &str) -> impl Iterator<Item = &str> {
    value.split(',').map(str::trim).filter(|id| !id.is_empty())
}

/// `value` with its last item completed to each of `ids` that starts with it, case aside,
/// leaving out those already listed before it. The items before it are rewritten as `ids` spell
/// them; when one isn't among `ids`, nothing: `prompts/get` would refuse every suggestion.
fn more<'a>(value: &str, ids: impl Iterator<Item = &'a str>) -> Vec<String> {
    let ids: Vec<&str> = ids.collect();
    let id = |item: &str| ids.iter().copied().find(|id| id.eq_ignore_ascii_case(item));
    let (head, last) = value.rsplit_once(',').unwrap_or(("", value));
    let last = last.trim().to_lowercase();
    let Some(before) = listed(head).map(id).collect::<Option<Vec<&str>>>() else {
        return Vec::new();
    };
    let head: String = before.iter().map(|id| format!("{id},")).collect();
    (ids.iter())
        .filter(|id| id.to_lowercase().starts_with(&last) && !before.contains(id))
        .map(|id| format!("{head}{id}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::{ArgumentInfo, Reference};

    fn server() -> Server<impl Acts> {
        Server::new(
            crate::tools::tests::web(Vec::new()),
            crate::tools::actions::Acting::new(
                std::env::temp_dir().join("ssoxy-unused-actions.jsonl"),
            ),
        )
    }

    fn complete(prompt: &str, name: &str, value: &str) -> Vec<String> {
        let request = CompleteRequestParams::new(
            Reference::for_prompt(prompt),
            ArgumentInfo::new(name, value),
        );
        server().completions(&request).completion.values
    }

    #[test]
    fn store_ids_complete_from_the_catalog() {
        let all = complete("compare_prices", "stores", "");
        let shops: Vec<String> = (server().web.sites().of(Kind::Shop))
            .map(|s| s.id.clone())
            .collect();
        assert!(all.contains(&"mercadolivre".to_owned()), "{all:?}");
        assert_eq!(all, shops);
        assert_eq!(complete("compare_prices", "stores", "Am"), ["amazon"]);
        // The last item of a list, without the ones already in it.
        let next = complete("compare_prices", "stores", "amazon, a");
        assert_eq!(next, ["amazon,aliexpress"]);
        // Every suggestion is one `prompts/get` takes: catalog ids, as the catalog spells them.
        let next = complete("compare_prices", "stores", "Amazon, a");
        assert_eq!(next, ["amazon,aliexpress"]);
        assert!(complete("compare_prices", "stores", "nope, a").is_empty());
        assert!(complete("compare_prices", "product", "s").is_empty());
        assert!(complete("other", "stores", "").is_empty());
    }

    #[tokio::test]
    async fn compare_prices_names_the_stores_and_the_calls() {
        let server = server();
        let args = |stores: Option<&str>| {
            Parameters(CompareArgs {
                product: " ssd nvme 1tb ".into(),
                stores: stores.map(Into::into),
            })
        };
        let got = server
            .compare_prices(args(Some("amazon, mercadolivre")))
            .await;
        let text = serde_json::to_string(&got.unwrap().messages).unwrap();
        assert!(text.contains(r#"query: \"ssd nvme 1tb\""#), "{text}");
        assert!(
            text.contains(r#"sources: [\"amazon\",\"mercadolivre\"]"#),
            "{text}"
        );
        assert!(text.contains("`search_cashback`"), "{text}");
        assert!(
            text.contains("Call `fetch` on the cheapest offer"),
            "{text}"
        );
        // A product page that shows only the card price doesn't undo the PIX price.
        assert!(
            text.contains("unless that is the result's `card_price`"),
            "{text}"
        );
        // The cashback of a store that lists others' offers is looked up by who sells.
        for reseller in ["`google_shopping`", "`pelando`", "`zoom`"] {
            assert!(text.contains(reseller), "{reseller}: {text}");
        }
        assert!(text.contains("), its `seller`"), "{text}");
        let all = server.compare_prices(args(None)).await.unwrap();
        assert!(!serde_json::to_string(&all).unwrap().contains("stores:"));
        let e = server.compare_prices(args(Some("nope"))).await.unwrap_err();
        assert!(e.message.contains("amazon"), "{e:?}");
        assert_eq!(e.data.unwrap()["error"]["code"], "invalid_input");
    }

    #[test]
    fn the_server_offers_its_prompts_and_completions() {
        use rmcp::ServerHandler;
        let server = server();
        let caps = server.get_info().capabilities;
        assert!(
            caps.prompts.is_some() && caps.completions.is_some(),
            "{caps:?}"
        );
        assert!(caps.tools.is_some());
        let prompts = Server::<crate::tools::tests::Fake>::prompt_router().list_all();
        let compare = prompts.iter().find(|p| p.name == "compare_prices").unwrap();
        let args = compare.arguments.as_deref().unwrap();
        let required: Vec<_> = args.iter().map(|a| (&*a.name, a.required)).collect();
        assert_eq!(
            required,
            [("product", Some(true)), ("stores", Some(false))],
            "{args:?}"
        );
    }
}
