//! What the user is asked before an action changes anything, and the plan their answer binds to.
//!
//! The plan lives in this process, under a random id; only the id travels through the host (as
//! MCP 2026-07-28's `requestState`, which the client echoes back and ssoxy doesn't trust). An
//! answer counts for the plan it was asked about, once, within [`TTL`].
use crate::actions::list::Item;
use rmcp::model::{ConstTitle, TitledItems, TitledMultiSelectEnumSchema};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a question stays answerable.
pub const TTL: Duration = Duration::from_secs(600);

/// One action, with the agent's params, on some items, waiting for the user's yes.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The site's catalog id, `gog`, and its name as people know it, "GOG".
    pub site: String,
    pub name: String,
    /// The action's id in the catalog, and its title.
    pub action: String,
    pub title: String,
    pub effect: String,
    /// The agent's values, shown to the user as they are.
    pub params: BTreeMap<String, String>,
    pub items: Vec<Item>,
    /// The hosts it acts on: its origins'.
    pub hosts: Vec<String>,
    /// Whether it runs in the user's own browser; else in ssoxy's own profile.
    pub user_browser: bool,
    /// The file the user added the action from; none for a built-in one.
    pub source: Option<String>,
    /// The notes made while it was planned (reading the list), for the run's answer.
    pub warnings: Vec<String>,
}

/// Plans waiting for an answer.
#[derive(Default)]
pub struct Plans {
    open: Mutex<HashMap<String, (Plan, Instant)>>,
}

impl Plans {
    /// Keeps `plan` and returns the id its answer must carry.
    pub fn add(&self, plan: Plan) -> String {
        let mut raw = [0u8; 16];
        getrandom::fill(&mut raw).expect("the OS random source");
        let id: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let mut open = self.open.lock().expect("plans lock");
        open.retain(|_, (_, at)| at.elapsed() < TTL);
        open.insert(id.clone(), (plan, Instant::now()));
        id
    }

    /// Whether no plan waits for an answer: one past its time does not.
    pub fn is_empty(&self) -> bool {
        let mut open = self.open.lock().expect("plans lock");
        open.retain(|_, (_, at)| at.elapsed() < TTL);
        open.is_empty()
    }

    /// The plan `id` names, taken out: an answer counts once.
    pub fn take(&self, id: &str) -> Option<Plan> {
        let mut open = self.open.lock().expect("plans lock");
        open.remove(id)
            .filter(|(_, at)| at.elapsed() < TTL)
            .map(|(p, _)| p)
    }
}

/// The question, for the elicitation's `message` and the dialog's text. ssoxy's own lines come
/// first; what the catalog wrote follows.
pub fn message(plan: &Plan) -> String {
    let browser = match plan.user_browser {
        true => "your browser",
        false => "ssoxy's own browser profile",
    };
    let hosts = plan.hosts.join(", ");
    let mut m = format!("ssoxy will do this in {browser}, only on {hosts}.");
    match &plan.source {
        None => m.push_str(
            " It is built in to ssoxy. It stops and tells you if the site asks for a payment, a \
             sign-in, a captcha or anything only you should answer.",
        ),
        Some(source) => m.push_str(&format!(
            " This action isn't built in: you added it, from {source}. It can click any button \
             on {hosts}, including ones that pay with a saved card. It stops and tells you at a \
             sign-in, a captcha, or a payment it recognizes."
        )),
    }
    m.push_str(&format!(
        "\n\n{} ({})?\n\n{}",
        plan.title, plan.name, plan.effect
    ));
    if !plan.params.is_empty() {
        m.push_str("\n\nWith the values your agent gave:");
        // Quoted and escaped as JSON, so what the user reads is what is sent.
        for (k, v) in &plan.params {
            m.push_str(&format!("\n{k} = {}", Value::from(v.as_str())));
        }
    }
    let mut notes: Vec<&str> = plan
        .items
        .iter()
        .filter_map(|i| i.notes.as_deref())
        .collect();
    notes.dedup();
    for n in notes {
        m.push_str(&format!("\n\n{} says: \"{n}\"", plan.name));
    }
    // Then the items, as the site listed them: a host that can't draw the form's fields could
    // send its defaults, every item, unseen.
    m.push('\n');
    for item in &plan.items {
        m.push_str(&format!("\n• {}", shown(item)));
    }
    m
}

/// The form, with every item ticked, so the user can leave some out. With `multi` (a host on MCP
/// 2025-11-25 or later) and several items, one titled multi-select of them (SEP-1330); else one
/// checkbox per item. No links: the spec says a form SHOULD NOT hold URLs meant to be clicked.
pub fn form(plan: &Plan, multi: bool) -> Value {
    if multi && plan.items.len() > 1 {
        let options = (plan.items.iter().enumerate())
            .map(|(n, item)| ConstTitle::new(key(n), shown(item)))
            .collect();
        // At least one: leaving them all out is a decline, which the form offers too.
        let pick = TitledMultiSelectEnumSchema::new(TitledItems::new(options))
            .with_title("Items")
            .with_description("Untick any you want left out.")
            .with_min_items(1)
            .with_default((0..plan.items.len()).map(key).collect());
        return json!({ "type": "object", "properties": { ITEMS: pick } });
    }
    let mut props = Map::new();
    for (n, item) in plan.items.iter().enumerate() {
        let mut p = json!({ "type": "boolean", "title": item.title, "default": true });
        if let Some(until) = &item.until {
            p["description"] = json!(format!("Until {until}"));
        }
        props.insert(key(n), p);
    }
    json!({ "type": "object", "properties": props })
}

/// The items the user kept ticked in an accepted form, of either kind. A missing box counts as
/// unticked, and so does a missing list.
pub fn chosen(plan: &Plan, content: &Value) -> Vec<Item> {
    let picked: Vec<&str> = (content.get(ITEMS).and_then(Value::as_array).into_iter())
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    plan.items
        .iter()
        .enumerate()
        .filter(|(n, _)| {
            picked.contains(&key(*n).as_str())
                || content.get(key(*n)).and_then(Value::as_bool) == Some(true)
        })
        .map(|(_, i)| i.clone())
        .collect()
}

/// The multi-select's key in the form.
const ITEMS: &str = "items";

/// The native dialog's heading and text, for hosts that can't show a form: all the items or none.
pub fn dialog(plan: &Plan) -> (String, String) {
    (
        format!("Let your agent act on {}?", plan.name),
        message(plan),
    )
}

/// An item as the user sees it: its title, and until when it's offered.
fn shown(item: &Item) -> String {
    match &item.until {
        Some(until) => format!("{} (until {until})", item.title),
        None => item.title.clone(),
    }
}

fn key(n: usize) -> String {
    format!("item_{n}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::list::OPEN;

    fn plan() -> Plan {
        let item = |id: &str, title: &str| Item {
            id: id.into(),
            title: title.into(),
            url: Some(format!("https://www.gog.com/en/game/{id}")),
            until: None,
            notes: Some("By clicking, you agree to marketing email.".into()),
            state: OPEN.into(),
            fields: Default::default(),
        };
        Plan {
            site: "gog".into(),
            name: "GOG".into(),
            action: "claim_free_games".into(),
            title: "Claim the free game on GOG".into(),
            effect: "Adds the game to your GOG library.".into(),
            params: BTreeMap::new(),
            items: vec![item("a", "Game A"), item("b", "Game B")],
            hosts: vec!["www.gog.com".into()],
            user_browser: true,
            source: None,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn an_answer_counts_once_and_only_for_its_plan() {
        let plans = Plans::default();
        assert!(plans.is_empty());
        let id = plans.add(plan());
        assert_eq!(id.len(), 32);
        // A plan waiting for its answer keeps a running server from being replaced (ADR 0084).
        assert!(!plans.is_empty());
        assert!(plans.take("not-the-id").is_none());
        assert!(plans.take(&id).is_some());
        assert!(plans.take(&id).is_none(), "a second answer must not count");
        assert!(plans.is_empty());
    }

    #[test]
    fn unticked_and_missing_boxes_leave_items_out() {
        let p = plan();
        let f = form(&p, false);
        assert_eq!(f["properties"]["item_1"]["title"], "Game B");
        assert_eq!(f["properties"]["item_0"]["default"], true);
        let kept = chosen(&p, &json!({ "item_0": false, "item_1": true }));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].title, "Game B");
        assert!(chosen(&p, &json!({})).is_empty());
        assert!(chosen(&p, &json!({ "item_0": "true" })).is_empty());
    }

    /// A 2025-11-25 host gets one multi-select, every item picked; the items left in the
    /// answer run. An answer naming nothing the form offered runs nothing.
    #[test]
    fn a_multi_select_picks_the_items_that_stay() {
        let mut p = plan();
        p.items[1].until = Some("2026-12-10".into());
        let f = form(&p, true);
        let pick = &f["properties"]["items"];
        assert_eq!(pick["type"], "array");
        assert_eq!(pick["default"], json!(["item_0", "item_1"]));
        assert_eq!(pick["minItems"], 1);
        assert_eq!(
            pick["items"]["anyOf"],
            json!([
                { "const": "item_0", "title": "Game A" },
                { "const": "item_1", "title": "Game B (until 2026-12-10)" },
            ])
        );
        // rmcp reads it as a titled multi-select, so it goes out as one.
        let schema: rmcp::model::ElicitationSchema = serde_json::from_value(f.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(schema).unwrap()["properties"],
            f["properties"]
        );
        let kept = chosen(&p, &json!({ "items": ["item_1"] }));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].title, "Game B");
        assert!(chosen(&p, &json!({ "items": [] })).is_empty());
        assert!(chosen(&p, &json!({ "items": ["Game A", 0] })).is_empty());
        // One item stays a checkbox.
        p.items.truncate(1);
        assert_eq!(form(&p, true)["properties"]["item_0"]["type"], "boolean");
    }

    #[test]
    fn the_question_quotes_the_sites_notes_once_and_every_param() {
        let mut p = plan();
        p.params.insert("store".into(), "magazine-luiza".into());
        p.params.insert("q".into(), "say \"hi\"".into());
        let m = message(&p);
        assert_eq!(m.matches("marketing email").count(), 1);
        assert!(m.contains("store = \"magazine-luiza\""));
        assert!(m.contains(r#"q = "say \"hi\"""#), "{m}");
        assert!(m.contains("in your browser, only on www.gog.com."), "{m}");
        assert!(
            m.starts_with("ssoxy will do this"),
            "ssoxy's lines come first: {m}"
        );
        assert!(!m.contains("isn't built in"));
        assert!(!m.contains("https://"), "no links in a form's message");
        p.source = Some(r"C:\Users\me\sites\gog.jsonc".into());
        let m = message(&p);
        assert!(
            m.contains(r"you added it, from C:\Users\me\sites\gog.jsonc"),
            "{m}"
        );
        assert!(m.contains("can click any button on www.gog.com, including ones that pay"));
        let (heading, _) = dialog(&p);
        assert_eq!(heading, "Let your agent act on GOG?");
    }
}
