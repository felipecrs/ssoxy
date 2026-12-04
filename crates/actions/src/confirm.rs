//! What the user is asked before an action changes anything, and the plan their answer binds to.
//!
//! The plan lives in this process, under a random id; only the id travels through the host (as
//! MCP 2026-07-28's `requestState`, which the client echoes back and ssoxy doesn't trust). An
//! answer counts for the plan it was asked about, once, within [`TTL`].
use crate::list::Item;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a question stays answerable.
pub const TTL: Duration = Duration::from_secs(600);

/// One action on some items, waiting for the user's yes.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The site's name as people know it: "GOG".
    pub site: String,
    /// The action's id in the catalog, and its title.
    pub action: String,
    pub title: String,
    pub effect: String,
    pub items: Vec<Item>,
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

    /// The plan `id` names, taken out: an answer counts once.
    pub fn take(&self, id: &str) -> Option<Plan> {
        let mut open = self.open.lock().expect("plans lock");
        open.remove(id)
            .filter(|(_, at)| at.elapsed() < TTL)
            .map(|(p, _)| p)
    }
}

/// The question, for the elicitation's `message` and the dialog's text.
pub fn message(plan: &Plan) -> String {
    let mut m = format!("{}?\n\n{}", plan.title, plan.effect);
    let mut terms: Vec<&str> = plan
        .items
        .iter()
        .filter_map(|i| i.terms.as_deref())
        .collect();
    terms.dedup();
    for t in terms {
        m.push_str(&format!("\n\n{} says: \"{t}\"", plan.site));
    }
    m.push_str(&format!(
        "\n\nssoxy will click for you in your browser, only on {}. It stops and tells you if {} \
         asks for a payment, a sign-in or a captcha.",
        plan.site, plan.site
    ));
    m
}

/// The form: one checkbox per item, all ticked, so the user can leave some out. No links: the
/// spec says a form SHOULD NOT hold URLs meant to be clicked.
pub fn form(plan: &Plan) -> Value {
    let mut props = Map::new();
    for (n, item) in plan.items.iter().enumerate() {
        let mut p = json!({ "type": "boolean", "title": item.title, "default": true });
        if let Some(until) = &item.until {
            p["description"] = json!(format!("Free until {until}"));
        }
        props.insert(key(n), p);
    }
    json!({ "type": "object", "properties": props })
}

/// The items the user kept ticked in an accepted form. A missing box counts as unticked.
pub fn chosen(plan: &Plan, content: &Value) -> Vec<Item> {
    plan.items
        .iter()
        .enumerate()
        .filter(|(n, _)| content.get(key(*n)).and_then(Value::as_bool) == Some(true))
        .map(|(_, i)| i.clone())
        .collect()
}

/// The native dialog's heading and text, for hosts that can't show a form: all the items or none.
pub fn dialog(plan: &Plan) -> (String, String) {
    let list: Vec<String> = plan
        .items
        .iter()
        .map(|i| match &i.until {
            Some(u) => format!("• {} (free until {u})", i.title),
            None => format!("• {}", i.title),
        })
        .collect();
    let text = format!("{}\n\n{}", list.join("\n"), message(plan));
    (
        format!("Let your agent {}?", lower_first(&plan.title)),
        text,
    )
}

fn key(n: usize) -> String {
    format!("item_{n}")
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_lowercase().chain(c).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::list::State;

    fn plan() -> Plan {
        let item = |id: &str, title: &str| Item {
            id: id.into(),
            title: title.into(),
            url: format!("https://www.gog.com/en/game/{id}"),
            until: None,
            terms: Some("By clicking, you agree to marketing email.".into()),
            state: State::Open,
            fields: Default::default(),
        };
        Plan {
            site: "GOG".into(),
            action: "claim_free_games".into(),
            title: "Claim the free games on GOG".into(),
            effect: "Adds each game to your GOG library.".into(),
            items: vec![item("a", "Game A"), item("b", "Game B")],
        }
    }

    #[test]
    fn an_answer_counts_once_and_only_for_its_plan() {
        let plans = Plans::default();
        let id = plans.add(plan());
        assert_eq!(id.len(), 32);
        assert!(plans.take("not-the-id").is_none());
        assert!(plans.take(&id).is_some());
        assert!(plans.take(&id).is_none(), "a second answer must not count");
    }

    #[test]
    fn unticked_and_missing_boxes_leave_items_out() {
        let p = plan();
        let f = form(&p);
        assert_eq!(f["properties"]["item_1"]["title"], "Game B");
        assert_eq!(f["properties"]["item_0"]["default"], true);
        let kept = chosen(&p, &json!({ "item_0": false, "item_1": true }));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].title, "Game B");
        assert!(chosen(&p, &json!({})).is_empty());
        assert!(chosen(&p, &json!({ "item_0": "true" })).is_empty());
    }

    #[test]
    fn the_question_quotes_the_sites_terms_once() {
        let m = message(&plan());
        assert_eq!(m.matches("marketing email").count(), 1);
        assert!(!m.contains("https://"), "no links in a form's message");
        let (heading, _) = dialog(&plan());
        assert_eq!(heading, "Let your agent claim the free games on GOG?");
    }
}
