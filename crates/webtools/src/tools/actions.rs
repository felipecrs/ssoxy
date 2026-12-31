//! Actions (ADR 0019), shared by the MCP tools and the command line: what each site's actions
//! could be done to now, the plan the user confirms, and the confirmed run in a browser tab. The
//! recipes, guards, confirmation text and audit log are in [`crate::actions`]; this is where they
//! meet the site catalog and the browser.
use super::{Web, check_passed, lock, note, said};
use crate::act::Acts;
use crate::actions::confirm::{Plan, Plans};
use crate::actions::guard::{self, Halt, Snapshot};
use crate::actions::list::{self, Item, Listed};
use crate::actions::log::{Confirmed, Log};
use crate::actions::recipe::{Action, List};
use crate::actions::run::{Outcome, Tab};
use crate::actions::{Acted, CancellationToken, Job};
use crate::browser::{Gone, Load, Peek, Scope, Via};
use crate::failure::{Code, Failure, Reason};
use crate::page::Page;
use crate::sites::{Backend, Site};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use url::Url;

/// The hosts an action's pages keep to, with the user's session: its origins'.
fn scope(action: &Action) -> Scope {
    Scope::new(
        action
            .origins
            .iter()
            .filter_map(|o| o.host_str().map(str::to_owned)),
    )
}

impl<B: crate::browser::Browse> Web<B> {
    /// The origins of `action` whose pages may carry the user's session when nobody confirmed the
    /// read, as a list and a plan are: in the user's own browser all of them (the extension's
    /// permission for each site decides), in ssoxy's own the ones in `allow`, whatever the
    /// recipe's catalog entry claims (ADR 0040). The run the user confirmed is not a read of
    /// this kind: it names the sites to them first.
    fn unconfirmed_scope(&self, action: &Action) -> Scope {
        match self.browser.via() {
            Via::User => scope(action),
            Via::Own => {
                let session = lock(&self.session);
                Scope::new(
                    (action.origins.iter())
                        .filter_map(|o| o.host_str())
                        .filter(|h| session.allows(h))
                        .map(str::to_owned),
                )
            }
        }
    }
}

/// What one process keeps for actions: plans waiting for the user's answer, and the audit log.
pub struct Acting {
    pub plans: Plans,
    pub log: Log,
}

impl Acting {
    pub fn new(log: PathBuf) -> Acting {
        Acting {
            plans: Plans::default(),
            log: Log::new(log),
        }
    }
}

/// One action, and what it could be done to when its list was read.
#[derive(Serialize, schemars::JsonSchema)]
pub struct ActionView {
    /// The site's id, for `run_action`.
    pub site: String,
    /// The action's id, for `run_action`.
    pub action: String,
    pub title: String,
    /// What it changes on the user's account.
    pub effect: String,
    /// The values `run_action` takes in `params`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ParamView>,
    /// What it could be done to now. Absent until read: an action with no list runs once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<Item>>,
    /// Whether the page showed the user signed in, where it tells.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<bool>,
    /// Why the list couldn't be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct ParamView {
    pub title: String,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct Actions {
    pub actions: Vec<ActionView>,
    /// Something the agent should hear once, such as a fallback profile in use.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl Actions {
    /// An action whose list couldn't be read, such as for a sign-in the user has to make: the
    /// others' are still answers.
    pub fn partial(&self) -> bool {
        self.actions.iter().any(|a| a.error.is_some())
    }
}

/// What a confirmed run did.
#[derive(Serialize, schemars::JsonSchema)]
pub struct Ran {
    pub site: String,
    pub action: String,
    pub results: Vec<Acted>,
    /// Something the agent should hear once, such as a fallback profile in use.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl Ran {
    /// Whether an item needs the user.
    pub fn needs_user(&self) -> bool {
        self.results.iter().any(needs_user)
    }

    /// Whether no item it ran on was done: each failed, needs the user or is unknown. The CLI then exits
    /// nonzero and `run_action` flags its answer as an error, as `search_products` does when
    /// every store failed.
    pub fn failed(&self) -> bool {
        !self.results.is_empty()
            && !(self.results.iter()).any(|r| matches!(r.outcome, Outcome::Done { .. }))
    }

    /// The CLI's exit code: 1 when an item needs the user or none was done.
    pub fn exit_code(&self) -> u8 {
        u8::from(self.needs_user() || self.failed())
    }
}

impl<B: Acts> Web<B> {
    /// Every site's actions, or one site's, without loading anything.
    pub fn catalog(&self, site: Option<&str>) -> Result<Actions> {
        let sites: Vec<&Site> = match site {
            Some(id) => vec![self.action_site(id)?],
            None => self.sites.with_actions().collect(),
        };
        let actions = sites
            .into_iter()
            .flat_map(|s| s.actions.iter().map(move |(id, a)| view(s, id, a)))
            .collect();
        Ok(Actions {
            actions,
            warnings: Vec::new(),
        })
    }

    /// Reads what `site`'s actions (or only `action`) could be done to now, with `params`.
    pub async fn list_actions(
        &self,
        site: &str,
        action: Option<&str>,
        params: &BTreeMap<String, String>,
    ) -> Result<Actions> {
        self.in_call(self.list_in_call(site, action, params)).await
    }

    async fn list_in_call(
        &self,
        site: &str,
        action: Option<&str>,
        params: &BTreeMap<String, String>,
    ) -> Result<Actions> {
        let s = self.action_site(site)?;
        let mut actions = Vec::new();
        for (id, a) in &s.actions {
            if action.is_some_and(|want| want != id) {
                continue;
            }
            let mut v = view(s, id, a);
            if a.list.is_some() {
                match a.check_params(params) {
                    Err(e) => v.error = Some(Failure::new(Code::InvalidInput, format!("{e:#}"))),
                    Ok(()) => match self.items(s, a, params).await {
                        Ok(got) => {
                            v.items = Some(got.items);
                            v.signed_in = got.signed_in;
                        }
                        Err(e) => v.error = Some(Failure::of(&e)),
                    },
                }
            }
            actions.push(v);
        }
        if let Some(want) = action
            && actions.is_empty()
        {
            let no = format!("{} has no action `{want}`: use {}", s.name, action_ids(s));
            return Err(Failure::new(Code::InvalidInput, no).into());
        }
        Ok(Actions {
            actions,
            warnings: self.warnings(),
        })
    }

    /// What the user is asked to confirm: the action, the agent's values, the items in `ids`
    /// that are open now, read again (every open item when `ids` is empty), and the browser it
    /// will run in, connected now, so that nothing more is asked of the user after their yes.
    pub async fn plan_action(
        &self,
        site: &str,
        action: &str,
        params: &BTreeMap<String, String>,
        ids: &[String],
    ) -> Result<Plan> {
        self.in_call(self.plan_in_call(site, action, params, ids))
            .await
    }

    async fn plan_in_call(
        &self,
        site: &str,
        action: &str,
        params: &BTreeMap<String, String>,
        ids: &[String],
    ) -> Result<Plan> {
        let s = self.action_site(site)?;
        let Some(a) = s.actions.get(action) else {
            let no = format!("{} has no action `{action}`: use {}", s.name, action_ids(s));
            return Err(Failure::new(Code::InvalidInput, no).into());
        };
        a.check_params(params)
            .map_err(|e| Failure::new(Code::InvalidInput, format!("{e:#}")))?;
        // A click sends what the site's script says, which ssoxy can't hold to `limits`.
        let limited = (a.origins.iter())
            .filter_map(Url::host_str)
            .find(|host| self.limits.of_host(host).is_some());
        if let Some(host) = limited {
            let why = format!(
                "ssoxy's `limits` narrow {host}, and ssoxy runs no action on a narrowed host. \
                 Nothing was done."
            );
            return Err(Failure::new(Code::NotPermitted, why)
                .host(host)
                .agent("Tell the user (see `user`), and don't try another way.")
                .user(format!(
                    "`{action}` on {host} needs more than your `limits` allow: run it yourself, \
                     or remove the limit in ssoxy's config file"
                ))
                .into());
        }
        let items = match &a.list {
            None => vec![Item::once(a)],
            Some(_) => {
                let listed = self.items(s, a, params).await?.items;
                pick(listed, ids)?
            }
        };
        let via = self.ready_via(s).await?;
        if a.hands_off() && via != Via::User {
            let why = format!(
                "{}'s `{action}` hands you on to another site to carry on there, in a tab of your \
                 own browser, and ssoxy runs actions in its own browser, which has no window. \
                 Nothing was done.",
                s.name,
            );
            let f = Failure::new(Code::ExtensionRequired, why);
            return Err(self.loaded_failure(f).await.into());
        }
        Ok(Plan {
            site: s.id.clone(),
            name: s.name.clone(),
            action: action.to_owned(),
            title: a.title.clone(),
            effect: a.effect.clone(),
            params: params.clone(),
            items,
            hosts: a
                .origins
                .iter()
                .filter_map(|o| o.host_str().map(str::to_owned))
                .collect(),
            user_browser: via == Via::User,
            source: s.source.as_ref().map(|p| p.display().to_string()),
            // The call's own notes, which also go to whatever answer the run ends with, a
            // decline included.
            warnings: self.warnings(),
        })
    }

    /// Runs a plan the user confirmed, in a tab of the browser the plan names, until `stop`.
    /// When an item stops at a page the user can answer in their own browser (a captcha, a
    /// sign-in, a page the recipe hands to them), ssoxy waits there for them as for any page
    /// (see [`Web::wait_for_user`]), then runs that item and the rest once more. An item that
    /// has clicked waits only where the host can ask them.
    pub async fn act(
        &self,
        plan: &Plan,
        acting: &Acting,
        confirmed: Confirmed,
        host: Option<&str>,
        stop: &CancellationToken,
    ) -> Result<Ran> {
        self.in_call(self.act_in_call(plan, acting, confirmed, host, stop))
            .await
    }

    async fn act_in_call(
        &self,
        plan: &Plan,
        acting: &Acting,
        confirmed: Confirmed,
        host: Option<&str>,
        stop: &CancellationToken,
    ) -> Result<Ran> {
        let s = self.action_site(&plan.site)?;
        let recipe = s
            .actions
            .get(&plan.action)
            .context("the action left the catalog")?;
        let via = match plan.user_browser {
            true => Via::User,
            false => Via::Own,
        };
        let job = Job {
            site: &s.id,
            name: &s.name,
            action: &plan.action,
            recipe,
            params: &plan.params,
            confirmed,
            host,
            built_in: s.source.is_none(),
        };
        let mut tab = match (self.browser)
            .tab(via, scope(recipe), recipe.challenge.clone())
            .await
        {
            Ok(tab) => tab,
            Err(e) => return Err(self.loaded_failure(Failure::of(&e)).await.into()),
        };
        let log = &acting.log;
        let mut results = crate::actions::act(&job, &plan.items, &mut tab, log, stop, None).await;
        // ssoxy's own browser has the user's session only where a page asked for it: at a
        // sign-in, copied from their browser for the action's origins, that item and the rest
        // run once more, as a page load does after a sign-in wall. An item that has clicked
        // doesn't run again by itself: the session is copied for the next call, which asks.
        if via == Via::Own
            && let Some(i) = results.iter().position(needs_user)
            && signed_out(&mut tab, recipe).await
            && self.seed_origins(recipe, true).await
            && results[i].clicked.is_none()
        {
            let before = Some(&results[i]);
            let rest =
                crate::actions::act(&job, &plan.items[i..], &mut tab, log, stop, before).await;
            results.splice(i.., rest);
        }
        let (mut leave, mut hold) = (false, None);
        if let Some(i) = results.iter().position(needs_user) {
            let clicked = results[i].clicked.is_some();
            match self.wait_in_tab(&mut tab, s, recipe, clicked, stop).await {
                Ok(held) => {
                    let again = &plan.items[i..];
                    let before = Some(&results[i]);
                    let rest = crate::actions::act(&job, again, &mut tab, log, stop, before).await;
                    // A check met going on reaches the user too, in the answer (ADR 0109).
                    if rest.iter().any(needs_user)
                        && let Some(host) = check_at(&mut tab, recipe).await
                    {
                        self.check_reached(&host);
                    }
                    results.splice(i.., rest);
                    hold = Some(held);
                }
                Err(Unanswered { why, left }) => {
                    leave = left;
                    if let Some(Outcome::NeedsUser { why: said, .. }) =
                        results.get_mut(i).map(|r| &mut r.outcome)
                    {
                        match why {
                            // The cap `run` keeps, on the two together. The latest word stays
                            // whole, as it can name where the tab went; the first gives way.
                            Some(why) => {
                                let why = guard::quote(&why, crate::actions::run::SAID);
                                let room = crate::actions::run::SAID - why.chars().count();
                                *said = match room {
                                    0..=2 => why,
                                    _ => format!("{} {why}", guard::quote(said, room - 1)),
                                };
                            }
                            None => ssoxy_core::notify::tell("needs you", said),
                        }
                    }
                }
            }
        }
        // A hand-off leaves the user in the tab it took them to, to finish there.
        let handed = !leave && results.iter().any(|r| r.handed);
        // The held tab is one of the run's own: which of them stay open is `close_tab`'s call.
        if let Some(held) = hold {
            self.browser.forget_hold(held);
        }
        match leave {
            true => drop(tab),
            false => self.browser.close_tab(tab, handed).await,
        }
        Ok(Ran {
            site: s.id.clone(),
            action: plan.action.clone(),
            results,
            warnings: [plan.warnings.clone(), self.warnings()].concat(),
        })
    }

    /// Waits in `tab` for the user to answer what stopped it, when it is theirs to answer there:
    /// a captcha, a sign-in or a page the recipe hands to them, in their own browser. The tab's
    /// hold, to release once the action is done with it, when the user answered and the tab is
    /// back on the action's sites with nothing in the way. `clicked`: the item it stopped has
    /// clicked, or may have.
    async fn wait_in_tab(
        &self,
        tab: &mut B::Tab,
        site: &Site,
        recipe: &Action,
        clicked: bool,
        stop: &CancellationToken,
    ) -> Result<u64, Unanswered> {
        // Off the action's origins, the guard stopped the tab before that page loaded: there is
        // nothing there for the user to answer, and nothing ssoxy reads.
        let at = tab.url().await.map_err(Unanswered::said)?;
        if !recipe.allows(&at) {
            return Err(Unanswered::untold());
        }
        let page = tab.read().await.map_err(Unanswered::said)?;
        let name = &site.name;
        let halt = guard::settled(recipe, &page);
        let check = halt == Some(Halt::Challenge);
        let what = match halt {
            Some(Halt::Challenge) => format!("{name} shows a captcha or bot check"),
            Some(Halt::SignIn) => format!("{name} wants you to sign in"),
            Some(Halt::Wall(why)) => format!("{name} needs you: {why}"),
            // Paying or a page off the action's origins: never waited for.
            _ => return Err(Unanswered::untold()),
        };
        let asks = super::ASK.try_with(|_| ()).is_ok();
        // No one to ask: the item stops, and the tab closes with the action.
        if !asks && !self.attended {
            return Err(Unanswered::untold());
        }
        let host = page.url.host_str().unwrap_or_default();
        // Once the item has clicked, only an answer in the host may rerun it: a page that cleared
        // by itself would click again with nobody asked (ADR 0109).
        if clicked && !asks {
            if check {
                self.check_reached(host);
            }
            return Err(Unanswered::untold());
        }
        let held = self
            .browser
            .hold(tab)
            .await
            .ok_or_else(Unanswered::untold)?;
        let waiting = format!("Waiting for the user: {what}");
        let wait = async {
            // As for a page: a bot check may pass by itself (a proof of work), and only one that
            // doesn't reaches the user (ADR 0109). Not once the item has clicked: going on by
            // itself could click again, so the user is asked at once.
            if check && !clicked {
                let deadline = tokio::time::Instant::now() + self.grace;
                match self.watch_tab(tab, held, recipe, deadline).await {
                    Err(why) if why == super::late() => {}
                    done => return done,
                }
            }
            if check {
                self.check_reached(host);
            }
            let deadline = tokio::time::Instant::now() + super::ANSWER_WITHIN;
            let watch = self.watch_tab(tab, held, recipe, deadline);
            let got = self
                .wait_for_user(held, &what, &waiting, deadline, watch)
                .await;
            if check && got.is_ok() {
                check_passed(host);
            }
            got
        };
        let waited = tokio::select! {
            w = wait => w,
            () = stop.cancelled() => Err(Some("The run was cancelled.".into())),
        };
        if let Err(why) = waited {
            self.browser.release(held);
            return Err(Unanswered { why, left: false });
        }
        // Go on only from where the action would: on its sites, with nothing in the way.
        // Anywhere else, the tab is the user's, as they left it, and isn't read.
        let lost = |e: anyhow::Error| Some(format!("ssoxy lost the tab: {e:#}"));
        let blocked = match tab.url().await {
            Ok(u) if !recipe.allows(&u) => Some(format!(
                "The tab moved to {}, so ssoxy left it to you and did nothing more.",
                guard::short(&u)
            )),
            Ok(_) => match tab.read().await {
                Ok(p) => guard::check(recipe, &p).map(|h| h.message(name, &p.url)),
                Err(e) => lost(e),
            },
            Err(e) => lost(e),
        };
        match blocked {
            None => Ok(held),
            Some(why) => {
                self.browser.unhold(held).await;
                Err(Unanswered {
                    why: Some(why),
                    left: true,
                })
            }
        }
    }

    /// Looks at the held tab, without reloading it, until nothing there needs the user any more
    /// or `deadline` passes: its address and the catalog's markers each time, and the whole page,
    /// as the action reads it, once the markers are clear or only a captcha's script set them off.
    /// Judged as webtools judges any wait (`Web::watch`), with the action's own read and guard in
    /// place of the catalog's: a captcha's script with no widget leaves it to the whole page,
    /// read again only once that look changes. A clear look is read every time: a sign-in the
    /// recipe's own mark shows may end with the look just as it was.
    async fn watch_tab(
        &self,
        tab: &mut B::Tab,
        held: u64,
        recipe: &Action,
        deadline: tokio::time::Instant,
    ) -> Result<(), Option<String>> {
        let still = |p: &Snapshot| {
            let halt = guard::settled(recipe, p);
            matches!(halt, Some(Halt::Challenge | Halt::SignIn | Halt::Wall(_)))
        };
        let mut read_for: Option<(String, String, String, String)> = None;
        while tokio::time::Instant::now() + super::POLL <= deadline {
            tokio::time::sleep(super::POLL).await;
            let peeked = self
                .browser
                .peek(held, Peek::Check(self.marks.clone()))
                .await;
            let look = match peeked {
                Err(e) if e.is::<Gone>() => {
                    return Err(Some("ssoxy lost the tab: the user closed it.".into()));
                }
                // A navigation in flight, as the user answers: look again.
                Err(_) => continue,
                Ok(look) => look,
            };
            let marked = self.marks.needs_user(&look);
            // A widget, a sign-in or a consent page, wherever the user's answer took them.
            if marked && !self.marks.by_captcha_html(&look) {
                continue;
            }
            // Off the action's sites: never read there. The user has the tab.
            if !recipe.allows(&look.url) {
                match marked {
                    true => continue,
                    false => return Ok(()),
                }
            }
            let key = (look.url.to_string(), look.title, look.html, look.state);
            // Only a captcha-marked look's key is kept: a clear one is read every time.
            if read_for.as_ref() == Some(&key) {
                continue;
            }
            // A read that fails, a navigation in flight, leaves the look to read again.
            if let Ok(p) = tab.read().await {
                if marked {
                    read_for = Some(key);
                }
                if !still(&p) {
                    return Ok(());
                }
            }
        }
        Err(super::late())
    }

    fn action_site(&self, id: &str) -> Result<&Site> {
        self.sites
            .with_actions()
            .find(|s| s.id == id)
            .ok_or_else(|| {
                let all: Vec<&str> = self.sites.with_actions().map(|s| s.id.as_str()).collect();
                let no = format!("no site with actions `{id}`: use {}", all.join(", "));
                Failure::new(Code::InvalidInput, no).into()
            })
    }

    /// The browser `site`'s actions run in, as its pages load: the config's, connected. A site
    /// that turns automated browsers away runs them only in the user's own browser.
    async fn ready_via(&self, site: &Site) -> Result<Via> {
        let via = self.browser.via();
        if via == Via::Own && site.browser == Backend::User {
            let f = Failure::new(
                Code::ExtensionRequired,
                format!(
                    "{} turns automated browsers away: ssoxy runs its actions only in your own \
                     browser, through the ssoxy extension, and its config has ssoxy's own \
                     browser load pages.",
                    site.name
                ),
            );
            return Err(self.loaded_failure(f).await.into());
        }
        if let Err(e) = self.browser.ready(via).await {
            let f = match via {
                Via::User => {
                    let why = self.browser.unreachable().await;
                    Failure::new(
                        Code::ExtensionNotConnected,
                        format!(
                            "ssoxy can't reach the user's browser to run {}'s actions.",
                            site.name
                        ),
                    )
                    .agent("Ask the user (see `user`), then call again.")
                    .user(format!(
                        "ssoxy can't reach your browser: {}",
                        why.unwrap_or_else(|| format!("{e:#}"))
                    ))
                }
                Via::Own => Failure::of(&e),
            };
            return Err(self.loaded_failure(f).await.into());
        }
        Ok(via)
    }

    /// Copies the user's session on `action`'s origins from their browser into ssoxy's own.
    /// Whether any came. Only the origins in `allow`, unless the user `confirmed` the run, whose
    /// plan lists the sites it acts on: a yes counts as allowing them for that run, as **Allow
    /// once** does for a page. A list or a plan reads before any yes, so it needs `allow`.
    async fn seed_origins(&self, action: &Action, confirmed: bool) -> bool {
        let mut seeded = false;
        for o in &action.origins {
            let host = o.host_str().unwrap_or_default();
            if !confirmed && !lock(&self.session).allows(host) {
                note(format!(
                    "ssoxy did not copy your session for {host}: it is not in `allow`. If you \
                     trust it, `{}` lets ssoxy's own browser use it.",
                    ssoxy_core::allow::add_command(host)
                ));
                continue;
            }
            match self.seed(o).await {
                Ok(copied) => seeded |= copied,
                // The source's words: the extension's name the click, or the parent domain to
                // allow in its popup. Their first line, which has no address's query.
                Err(e) => note(format!(
                    "ssoxy did not copy your session for {host}: {}",
                    said(&e)
                )),
            }
        }
        seeded
    }

    /// Reads an action's list: a page in the browser its actions run in, with the user's
    /// session on the action's own origins, which says when it needs the user as any page does.
    async fn items(
        &self,
        site: &Site,
        action: &Action,
        params: &BTreeMap<String, String>,
    ) -> Result<Listed> {
        let list = action.list.as_ref().context("this action has no list")?;
        let url = list::url(list, params)?;
        let List::Page(p) = list;
        let backend = site.browser;
        let load = Load {
            ready: p.ready.clone(),
            ..Load::default()
        };
        let read = |page: &Page| {
            let snap = Snapshot::new(page.url.clone(), page.html.clone());
            let got = list::from_page(action, p, &snap);
            // A page whose sign-in mark the recipe recognised is the site's own.
            let found = !got.items.is_empty() || got.signed_in.is_some();
            (got, Ok(found))
        };
        let own = Some(self.unconfirmed_scope(action));
        // A store's own sign-in page, off the action's origins (a store that sends
        // signed-out visitors to its www host's /login), as a run's guard judges it.
        let sign_in_page = |page: &Page| {
            let at = Snapshot::new(page.url.clone(), String::new());
            !action.allows(&page.url) && guard::check(action, &at) == Some(Halt::SignIn)
        };
        // Only a page on the action's origins lists its items, as only one there is acted
        // on: a redirect elsewhere (read without the session) lists nothing.
        let on_origins = |(got, page): (Listed, Page)| {
            if sign_in_page(&page) {
                let name = &site.name;
                let short = guard::short(&page.url);
                let what = format!("{name} sent the list page to a sign-in page ({short})");
                let user = format!("sign in to {name} in your browser");
                let host = page.url.host_str().unwrap_or_default();
                let f = Failure::needs_user(Reason::SignIn, what)
                    .host(host)
                    .agent("Ask the user (see `user`), then call `list_actions` again.")
                    .user(user);
                return Err(f.into());
            }
            ensure!(
                action.allows(&page.url),
                "the list page moved to {}, off this action's sites, so nothing was listed",
                guard::short(&page.url)
            );
            // Nothing there to list or wait for: Méliuz, for a store it doesn't know.
            ensure!(
                !matches!(page.status, 404 | 410),
                "{} has no page at {} (HTTP {}), so nothing was listed{}",
                site.name,
                guard::short(&page.url),
                page.status,
                match action.params.is_empty() {
                    true => "",
                    false => ": check the action's params",
                }
            );
            Ok(got)
        };
        let first = self
            .visit_on(&url, load.clone(), backend, &read, own.clone())
            .await?;
        // Signed out in ssoxy's own browser: copy the origins' session from the user's
        // browser, as a sign-in wall does for any page, and read once more.
        if self.browser.via() == Via::Own
            && (first.0.signed_in == Some(false) || sign_in_page(&first.1))
            && self.seed_origins(action, false).await
        {
            return on_origins(self.visit_on(&url, load, backend, &read, own).await?);
        }
        on_origins(first)
    }
}

/// Why a stopped item doesn't run again: what to tell the user (nothing when they weren't
/// asked), and whether the tab is theirs now, left open as it is.
struct Unanswered {
    why: Option<String>,
    left: bool,
}

impl Unanswered {
    fn untold() -> Unanswered {
        Unanswered {
            why: None,
            left: false,
        }
    }

    fn said(e: anyhow::Error) -> Unanswered {
        Unanswered {
            why: Some(format!("{e:#}")),
            left: false,
        }
    }
}

/// Whether `tab` stopped at a sign-in, as the action's guard judges it.
async fn signed_out<T: Tab>(tab: &mut T, recipe: &Action) -> bool {
    let page = tab.read().await;
    page.is_ok_and(|p| guard::check(recipe, &p) == Some(Halt::SignIn))
}

/// The host of the bot check `tab` stands at, on the action's sites.
async fn check_at<T: Tab>(tab: &mut T, recipe: &Action) -> Option<String> {
    let url = tab.url().await.ok()?;
    if !recipe.allows(&url) {
        return None;
    }
    let page = tab.read().await.ok()?;
    let check = guard::settled(recipe, &page) == Some(Halt::Challenge);
    check.then(|| page.url.host_str().unwrap_or_default().to_owned())
}

/// The ids once each, in their order: an agent that names one twice gets it run once.
fn unique(ids: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    ids.iter().filter(|id| seen.insert(*id)).cloned().collect()
}

fn needs_user(r: &Acted) -> bool {
    matches!(r.outcome, Outcome::NeedsUser { .. })
}

fn view(site: &Site, id: &str, a: &Action) -> ActionView {
    ActionView {
        site: site.id.clone(),
        action: id.to_owned(),
        title: a.title.clone(),
        effect: a.effect.clone(),
        params: a
            .params
            .iter()
            .map(|(k, p)| {
                let v = ParamView {
                    title: p.title.clone(),
                };
                (k.clone(), v)
            })
            .collect(),
        items: None,
        signed_in: None,
        error: None,
    }
}

fn action_ids(site: &Site) -> String {
    site.actions.keys().cloned().collect::<Vec<_>>().join(", ")
}

/// The items `ids` names, all open, or every open item when `ids` is empty.
fn pick(listed: Vec<Item>, ids: &[String]) -> Result<Vec<Item>> {
    if ids.is_empty() {
        let open: Vec<Item> = listed.iter().filter(|i| i.is_open()).cloned().collect();
        if open.is_empty() {
            let states: Vec<String> = listed
                .iter()
                .map(|i| format!("{} ({})", i.title, i.state))
                .collect();
            let why = format!(
                "nothing to do right now{}",
                match states.is_empty() {
                    true => ": the list is empty".to_owned(),
                    false => format!(": {}", states.join(", ")),
                }
            );
            return Err(Failure::new(Code::NotFound, why).into());
        }
        return Ok(open);
    }
    unique(ids)
        .iter()
        .map(|id| {
            let mut named = listed.iter().filter(|i| &i.id == id);
            match (named.next(), named.next()) {
                // Two ids cut alike: running either could be the wrong one.
                (Some(_), Some(_)) => Err(Failure::new(
                    Code::InvalidInput,
                    format!("`{id}` names more than one item in the list, so nothing was run"),
                )),
                (Some(i), None) if i.is_open() => Ok(i.clone()),
                (Some(i), None) => Err(Failure::new(
                    Code::InvalidInput,
                    format!("`{id}` ({}) is {}, not open", i.title, i.state),
                )),
                (None, _) => Err(Failure::new(
                    Code::NotFound,
                    format!("`{id}` is not in the list now"),
                )
                .agent("Call `list_actions` again.")),
            }
        })
        .collect::<Result<_, Failure>>()
        .map_err(Into::into)
}

/// Asks in ssoxy's own dialog (ADR 0011), for hosts and terminals that can't ask: all the items
/// or none, with "Not now" as the default. `None` when no dialog can show.
pub async fn ask_in_dialog(plan: &Plan) -> Option<bool> {
    let (heading, text) = crate::actions::confirm::dialog(plan);
    let asked = tokio::task::spawn_blocking(move || {
        ssoxy_core::ask::question(&ssoxy_core::ask::Question {
            heading: &heading,
            text: &text,
            yes: "Go ahead",
            no: "Not now",
            yes_by_default: false,
            warning: true,
            wait: std::time::Duration::from_secs(600),
            done: || false,
        })
    })
    .await
    .ok()??;
    Some(asked == ssoxy_core::ask::Answer::Yes)
}

#[cfg(test)]
pub(crate) mod tests {
    /// An item done among failed ones makes the run a success; failures alone, or an item the
    /// user has to finish, don't.
    #[test]
    fn exit_code_is_zero_once_an_item_is_done() {
        let acted = |outcome| Acted {
            id: "x".into(),
            title: "x".into(),
            url: None,
            outcome,
            handed: false,
            clicked: None,
        };
        let done = || {
            acted(Outcome::Done {
                detail: "done".into(),
            })
        };
        let failed = || acted(Outcome::Failed { why: "no".into() });
        let needs = || {
            acted(Outcome::NeedsUser {
                why: "sign in".into(),
                page: "x".into(),
                cause: None,
            })
        };
        let ran = |results| Ran {
            site: "s".into(),
            action: "a".into(),
            results,
            warnings: Vec::new(),
        };
        assert_eq!(ran(vec![done(), failed()]).exit_code(), 0);
        assert_eq!(ran(vec![failed(), failed()]).exit_code(), 1);
        assert_eq!(ran(vec![done(), needs()]).exit_code(), 1);
        assert_eq!(ran(vec![]).exit_code(), 0);
    }

    use super::*;
    use crate::actions::run::{Locate, Veto};
    use crate::browser::{Browse, Peek};
    use crate::sites::Sites;
    use anyhow::bail;
    use ssoxy_core::cookie::Cookie;
    use std::sync::Arc;
    use url::Url;

    /// Serves one saved page for every URL, in the browser it holds, reachable. Notes each host
    /// loaded in a private browser context.
    pub(crate) struct Fake(String, std::sync::Mutex<Vec<String>>, Via);

    impl Browse for Fake {
        fn via(&self) -> Via {
            self.2
        }
        async fn open(&self, url: &Url, load: Load) -> Result<Page> {
            if load.isolated {
                let host = url.host_str().unwrap_or_default().to_owned();
                self.1.lock().unwrap().push(host);
            }
            Ok(Page::from_html(url.as_str(), self.0.clone()))
        }
        async fn browser(&self) -> Option<String> {
            None
        }
        async fn unreachable(&self) -> Option<String> {
            None
        }
        async fn seed(&self, _: &str, _: Vec<Cookie>) -> Result<()> {
            Ok(())
        }
        async fn forget(&self, _: &str) -> Result<()> {
            Ok(())
        }
        async fn front(&self, _: u64) -> Result<()> {
            Ok(())
        }
        async fn peek(&self, _: u64, _: Peek) -> Result<Page> {
            bail!("no held tabs in tests")
        }
        fn release(&self, _: u64) {}
    }

    pub(crate) struct NoTab;

    impl crate::actions::run::Tab for NoTab {
        async fn pace(&mut self, _: &str, _: std::time::Duration) {}
        async fn goto(&mut self, _: &Url) -> Result<Snapshot> {
            bail!("no browser in tests")
        }
        async fn enter_frame(&mut self, _: &str) -> Result<()> {
            bail!("no browser in tests")
        }
        async fn read(&mut self) -> Result<Snapshot> {
            bail!("no browser in tests")
        }
        async fn url(&mut self) -> Result<Url> {
            bail!("no browser in tests")
        }
        async fn click(&mut self, _: &Locate<'_>, _: Veto<'_>, _: bool) -> Result<Option<Halt>> {
            bail!("no browser in tests")
        }
    }

    /// Neither test browser can act.
    macro_rules! no_tabs {
        ($fake:ty) => {
            impl Acts for $fake {
                type Tab = NoTab;
                async fn tab(&self, _: Via, _: Scope, _: Vec<String>) -> Result<NoTab> {
                    Ok(NoTab)
                }
                async fn close_tab(&self, _: NoTab, _: bool) {}
                async fn hold(&self, _: &NoTab) -> Option<u64> {
                    None
                }
                async fn unhold(&self, _: u64) {}
                fn forget_hold(&self, _: u64) {}
                async fn ready(&self, _: Via) -> Result<()> {
                    // As the user's browser reports its Allow dialog, to a host that asked.
                    let _ = crate::tools::PROGRESS.try_with(|p| p("Waiting for Allow"));
                    Ok(())
                }
            }
        };
    }
    no_tabs!(Fake);
    no_tabs!(crate::tools::tests::Fake);
    no_tabs!(Moves);

    /// Every page it opens ends up at the URL it holds, as after a redirect, with that status.
    pub(crate) struct Moves(&'static str, u16, Via);

    impl Browse for Moves {
        fn via(&self) -> Via {
            self.2
        }
        async fn open(&self, _: &Url, _: Load) -> Result<Page> {
            let mut page =
                Page::from_html(self.0, "<li><a href='/g/1'>Game from elsewhere</a></li>");
            page.status = self.1;
            Ok(page)
        }
        async fn browser(&self) -> Option<String> {
            None
        }
        async fn unreachable(&self) -> Option<String> {
            None
        }
        async fn seed(&self, _: &str, _: Vec<Cookie>) -> Result<()> {
            Ok(())
        }
        async fn forget(&self, _: &str) -> Result<()> {
            Ok(())
        }
        async fn front(&self, _: u64) -> Result<()> {
            Ok(())
        }
        async fn peek(&self, _: u64, _: Peek) -> Result<Page> {
            bail!("no held tabs in tests")
        }
        fn release(&self, _: u64) {}
    }

    /// A list page that ends up off the action's origins lists nothing, so neither the agent
    /// nor the user's confirmation sees another site's titles.
    #[tokio::test]
    async fn a_list_page_off_the_origins_lists_nothing() {
        let sites = || {
            Sites::parse(
                r##"{"entries": [{"id": "shop", "name": "Shop", "actions": {"claim": {
                "title": "Claim", "effect": "Claims.", "origins": ["https://shop.test"],
                "list": {"page": {"url": "https://shop.test/", "each": "li",
                    "fields": {"id": {"css": "a", "attr": "href"}, "title": "a"}}},
                "steps": [{"goto": "https://shop.test/{id}"}, {"expect": {"shown": "p"}}]}}}]}"##,
            )
            .unwrap()
        };
        let none = BTreeMap::new();
        let w = |to| Web::new(Arc::new(Moves(to, 200, Via::User)), sites(), &[]);
        let away = w("https://elsewhere.test/promo");
        let got = away.list_actions("shop", None, &none).await.unwrap();
        let a = &got.actions[0];
        assert!(a.items.is_none(), "{:?}", a.items);
        let error = a.error.as_ref().map_or("", |f| f.message.as_str());
        assert!(
            error.contains("moved to https://elsewhere.test/promo"),
            "{error}"
        );
        let e = away
            .plan_action("shop", "claim", &none, &[])
            .await
            .unwrap_err();
        assert!(
            format!("{e:#}").contains("off this action's sites"),
            "{e:#}"
        );
        // On its own origin, the same page lists.
        let home = w("https://shop.test/");
        let got = home.list_actions("shop", None, &none).await.unwrap();
        assert_eq!(got.actions[0].items.as_ref().map(Vec::len), Some(1));
    }

    /// One site, Shop, whose `claim` lists the rows of `html`: a link, its title and notes. A
    /// row with an `em` is done.
    pub(crate) fn claims(html: String) -> Web<Fake> {
        let sites = Sites::parse(
            r##"{"entries": [{"id": "shop", "name": "Shop", "actions": {"claim": {
            "title": "Claim", "effect": "Claims.", "origins": ["https://shop.test"],
            "list": {"page": {"url": "https://shop.test/", "each": "li",
                "fields": {"id": {"css": "a", "attr": "href"}, "title": "a", "notes": "span"},
                "states": {"done": "em"}}},
            "steps": [{"goto": "https://shop.test/{id}"}, {"expect": {"shown": "p"}}]}}}]}"##,
        )
        .unwrap();
        let fake = Fake(html, Default::default(), Via::User);
        Web::new(Arc::new(fake), sites, &[])
    }

    /// Signed out, a store's page sends you to its www host's /login, off the
    /// action's origins: the list and the run say to sign in, as a run's guard would, never that
    /// the page moved. In ssoxy's own profile they name the command that signs in there.
    #[tokio::test]
    async fn a_list_page_that_sends_you_to_sign_in_says_so() {
        let none = BTreeMap::new();
        let sites = || {
            Sites::parse(
                r##"{"entries": [{"id": "shop", "name": "Shop", "actions": {"claim": {
                "title": "Claim", "effect": "Claims.", "origins": ["https://free.shop.test"],
                "list": {"page": {"url": "https://free.shop.test/", "each": "li",
                    "fields": {"id": {"css": "a", "attr": "href"}, "title": "a"}}},
                "steps": [{"goto": "https://free.shop.test/{id}"}, {"expect": {"shown": "p"}}]}}}]}"##,
            )
            .unwrap()
        };
        for via in [Via::User, Via::Own] {
            let how = "sign in to Shop in your browser";
            let w = Web::new(
                Arc::new(Moves("https://www.shop.test/login", 200, via)),
                sites(),
                &[],
            );
            let got = w.list_actions("shop", None, &none).await.unwrap();
            let error = got.actions[0].error.as_ref().unwrap();
            assert_eq!(error.code, Code::NeedsUser);
            assert_eq!(error.host.as_deref(), Some("www.shop.test"));
            assert_eq!(
                error.message,
                "Shop sent the list page to a sign-in page (https://www.shop.test/login)"
            );
            // The person's part is in `user`, and the agent is told to ask them.
            assert!(
                error.user.as_deref().unwrap().contains(how),
                "{via:?}: {error:?}"
            );
            assert!(
                error
                    .agent
                    .as_deref()
                    .unwrap()
                    .starts_with("Ask the user (see `user`)")
            );
            let e = w
                .plan_action("shop", "claim", &none, &[])
                .await
                .unwrap_err();
            assert!(format!("{e:#}").contains(how), "{e:#}");
        }
    }

    /// A list page the site answers with 404 (Méliuz, for a store it doesn't know) lists
    /// nothing and says so, pointing at the params, instead of waiting for a page that won't come.
    #[tokio::test]
    async fn a_list_page_that_isnt_there_says_so() {
        let w = Web::new(
            Arc::new(Moves(
                "https://www.meliuz.com.br/desconto/cupom-x",
                404,
                Via::User,
            )),
            Sites::built_in().unwrap(),
            &[],
        );
        let got = w.list_actions("meliuz", None, &store("cupom-x")).await;
        let error = got.unwrap().actions[0].error.clone().unwrap().message;
        assert_eq!(
            error,
            "Méliuz has no page at https://www.meliuz.com.br/desconto/cupom-x (HTTP 404), so \
             nothing was listed: check the action's params"
        );
    }

    pub(crate) fn web(fixture: &str, via: Via) -> Web<Fake> {
        let path = format!(
            "{}/tests/fixtures/actions/{fixture}",
            env!("CARGO_MANIFEST_DIR")
        );
        let html = std::fs::read_to_string(path).unwrap();
        Web::new(
            Arc::new(Fake(html, Default::default(), via)),
            Sites::built_in().unwrap(),
            &[],
        )
    }

    /// The code an agent branches on for `e`.
    fn code(e: &anyhow::Error) -> Code {
        Failure::of(e).code
    }

    pub(crate) fn store(s: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("store".to_owned(), s.to_owned())])
    }

    #[test]
    fn the_catalog_lists_every_action_without_loading_a_page() {
        let got = web("meliuz-amazon.html", Via::User).catalog(None).unwrap();
        let ids: Vec<String> = got
            .actions
            .iter()
            .map(|a| format!("{}/{}", a.site, a.action))
            .collect();
        assert_eq!(
            ids,
            ["mercadolivre/activate_coupons", "meliuz/activate_cashback"]
        );
        let meliuz = got.actions.last().unwrap();
        assert!(meliuz.params.contains_key("store"));
        assert!(meliuz.items.is_none());
    }

    #[tokio::test]
    async fn a_limited_host_takes_its_paths_and_no_action() {
        let mut config = ssoxy_core::settings::Config::default();
        let paths = vec!["/cupom/*".to_owned()];
        let limit = ssoxy_core::limits::Limit {
            paths,
            ..Default::default()
        };
        config.limits.insert("www.meliuz.com.br".into(), limit);
        let w = web("meliuz-amazon.html", Via::User)
            .with_limits(ssoxy_core::limits::Limits::of(&config));
        let fetch = |url| w.fetch(url, Default::default(), 0, 100);

        assert!(fetch("https://www.meliuz.com.br/cupom/x").await.is_ok());
        let outside = fetch("https://www.meliuz.com.br/conta").await;
        assert_eq!(code(&outside.map(drop).unwrap_err()), Code::NotPermitted);
        let plan = w
            .plan_action("meliuz", "activate_cashback", &store("x"), &[])
            .await;
        assert_eq!(code(&plan.map(drop).unwrap_err()), Code::NotPermitted);
    }

    /// A hostile list page: 60 rows, each with a 10,000-character link, title and note padded
    /// with blank-drawing characters. What `list_actions` and `run_action` answer stays small:
    /// 50 items, each field cut where it is read, under the net every tool's answer goes through.
    #[tokio::test]
    async fn a_hostile_list_keeps_the_answers_small() {
        let long = "\u{2800}x".repeat(5_000);
        let html: String = (0..60)
            .map(|n| format!("<li><a href='/g/{n}{long}'>{n}{long}</a><span>{long}</span></li>"))
            .collect();
        let w = claims(html);
        let none = BTreeMap::new();
        let listed = crate::tools::netted(&w.list_actions("shop", None, &none).await.unwrap());
        let listed = listed.unwrap().to_string();
        let plan = w.plan_action("shop", "claim", &none, &[]).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let acting = Acting::new(dir.path().join("actions.jsonl"));
        let stop = CancellationToken::new();
        let ran = w.act(&plan, &acting, Confirmed::Form, None, &stop).await;
        let ran = crate::tools::netted(&ran.unwrap()).unwrap().to_string();
        // 50 items of at most a 500-character id, a 120-character title and 400 of notes.
        for answer in [listed, ran] {
            let n = answer.chars().count();
            eprintln!("{n} characters");
            assert!(n < 60_000, "{n}: {:.300}", answer);
            assert!(!answer.contains('\u{2800}'), "{:.300}", answer);
        }
    }

    #[tokio::test]
    async fn lists_and_plans_from_the_saved_pages() {
        let amazon = web("meliuz-amazon.html", Via::User);
        let got = amazon
            .list_actions("meliuz", None, &store("cupom-desconto-amazon"))
            .await
            .unwrap();
        crate::tools::tests::golden("web_actions_list", true, &got, &[]);
        let a = &got.actions[0];
        assert_eq!(a.signed_in, Some(false));
        assert_eq!(a.items.as_ref().unwrap()[0].state, "no_cashback");
        // Nothing there is open, so there is nothing to confirm.
        let e = amazon
            .plan_action(
                "meliuz",
                "activate_cashback",
                &store("cupom-desconto-amazon"),
                &[],
            )
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("no_cashback"), "{e:#}");
        assert_eq!(code(&e), Code::NotFound);

        let magalu = web("meliuz-magazine-luiza.html", Via::User);
        let plan = magalu
            .plan_action(
                "meliuz",
                "activate_cashback",
                &store("cupom-magazine-luiza"),
                &[],
            )
            .await
            .unwrap();
        assert_eq!(plan.name, "Méliuz");
        // What `actions notify` and `actions run` print.
        let open = (magalu.list_actions("meliuz", None, &store("cupom-magazine-luiza"))).await;
        crate::tools::tests::golden("web_actions_notify", true, &open.unwrap(), &[]);
        let acted = |outcome| Acted {
            id: "0".into(),
            title: "Magazine Luiza".into(),
            url: Some("https://www.meliuz.com.br/desconto/magazine-luiza".into()),
            outcome,
            handed: false,
            clicked: None,
        };
        let ran = Ran {
            site: "meliuz".into(),
            action: "activate_cashback".into(),
            results: vec![
                acted(Outcome::Done {
                    detail: "Cashback on.".into(),
                }),
                acted(Outcome::NeedsUser {
                    why: "The page shows a captcha.".into(),
                    page: "https://www.meliuz.com.br/captcha".into(),
                    cause: None,
                }),
                acted(Outcome::Unknown {
                    why: "a click may have taken effect, so read the page before trying it \
                          again: at the click: the browser extension did not answer in time"
                        .into(),
                    page: "https://www.meliuz.com.br/desconto/magazine-luiza".into(),
                }),
            ],
            warnings: Vec::new(),
        };
        crate::tools::tests::golden("web_actions_run", ran.exit_code() == 0, &ran, &[]);
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.params["store"], "cupom-magazine-luiza");
        let e = magalu
            .plan_action("meliuz", "activate_cashback", &store("x"), &["nope".into()])
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("not in the list"), "{e:#}");
        assert_eq!(code(&e), Code::NotFound);

        // Without its param, the list isn't read and the agent is told what's missing.
        let got = magalu
            .list_actions("meliuz", None, &BTreeMap::new())
            .await
            .unwrap();
        let error = got.actions[0].error.as_ref().unwrap();
        assert!(error.message.contains("store"));
        assert_eq!(error.code, Code::InvalidInput);
        // An action whose list couldn't be read is a partial answer: the command exits 1.
        assert!(got.partial());
        let none = BTreeMap::new();
        let e = magalu
            .list_actions("nowhere", None, &none)
            .await
            .err()
            .unwrap();
        assert_eq!(code(&e), Code::InvalidInput, "{e:#}");
        let e = magalu
            .list_actions("meliuz", Some("nope"), &none)
            .await
            .err()
            .unwrap();
        assert_eq!(code(&e), Code::InvalidInput, "{e:#}");
        let e = magalu
            .plan_action("meliuz", "nope", &none, &[])
            .await
            .unwrap_err();
        assert_eq!(code(&e), Code::InvalidInput, "{e:#}");
        let e = magalu
            .plan_action("meliuz", "activate_cashback", &none, &[])
            .await
            .unwrap_err();
        assert_eq!(code(&e), Code::InvalidInput, "{e:#}");
    }

    /// In ssoxy's own browser, a site that turns automated browsers away runs no actions; the
    /// others do.
    #[tokio::test]
    async fn actions_run_where_the_sites_pages_load() {
        let w = web("meliuz-amazon.html", Via::User);
        let meliuz = w.action_site("meliuz").unwrap();
        assert_eq!(w.ready_via(meliuz).await.unwrap(), Via::User);
        let w = web("meliuz-amazon.html", Via::Own);
        let (ml, meliuz) = (
            w.action_site("mercadolivre").unwrap(),
            w.action_site("meliuz").unwrap(),
        );
        assert_eq!(w.ready_via(ml).await.unwrap(), Via::Own);
        let e = w.ready_via(meliuz).await.unwrap_err();
        assert_eq!(code(&e), Code::ExtensionRequired);
        assert!(
            format!("{e:#}").contains("turns automated browsers away"),
            "{e:#}"
        );
    }

    /// A user's browser the extension can't reach; each `ready` noted.
    #[derive(Default)]
    struct Unready {
        asked: std::sync::Mutex<Vec<Via>>,
    }

    impl Browse for Unready {
        fn via(&self) -> Via {
            Via::User
        }
        async fn open(&self, _: &Url, _: Load) -> Result<Page> {
            unreachable!()
        }
        async fn browser(&self) -> Option<String> {
            None
        }
        async fn unreachable(&self) -> Option<String> {
            None
        }
        async fn seed(&self, _: &str, _: Vec<Cookie>) -> Result<()> {
            Ok(())
        }
        async fn forget(&self, _: &str) -> Result<()> {
            Ok(())
        }
        async fn front(&self, _: u64) -> Result<()> {
            Ok(())
        }
        async fn peek(&self, _: u64, _: Peek) -> Result<Page> {
            unreachable!()
        }
        fn release(&self, _: u64) {}
    }

    impl Acts for Unready {
        type Tab = NoTab;
        async fn tab(&self, _: Via, _: Scope, _: Vec<String>) -> Result<NoTab> {
            Ok(NoTab)
        }
        async fn close_tab(&self, _: NoTab, _: bool) {}
        async fn hold(&self, _: &NoTab) -> Option<u64> {
            None
        }
        async fn unhold(&self, _: u64) {}
        fn forget_hold(&self, _: u64) {}
        async fn ready(&self, via: Via) -> Result<()> {
            self.asked.lock().unwrap().push(via);
            bail!("the ssoxy native messaging host is not installed")
        }
    }

    #[tokio::test]
    async fn through_the_extension_an_unreachable_browser_fails_the_action() {
        let sites = Sites::built_in().unwrap();
        let w = Web::new(Arc::new(Unready::default()), sites, &[]);
        let e = w.ready_via(w.action_site("mercadolivre").unwrap()).await;
        let f = Failure::of(&e.unwrap_err());
        assert_eq!(f.code, Code::ExtensionNotConnected, "{f}");
        let user = f.user.as_deref().unwrap_or_default();
        assert!(
            user.contains("native messaging host is not installed"),
            "{user}"
        );
        assert!(
            f.via.is_some_and(|v| v.method == "extension"),
            "the failure says it was the user's browser"
        );
        assert_eq!(*w.browser.asked.lock().unwrap(), [Via::User]);
    }

    /// The user's browser, where the user signs in once ssoxy asks; its tab's page shows a
    /// button until clicked, then what the click did.
    #[derive(Default)]
    struct SignsIn {
        signed_in: Arc<std::sync::atomic::AtomicBool>,
        held: std::sync::Mutex<Vec<String>>,
        /// Where the user leaves the tab once signed in, when not on the shop.
        wanders: Option<&'static str>,
        /// The user closes the tab instead of signing in.
        closes: bool,
        /// Where a click takes the tab: a hand-off to another site.
        hands_to: Option<&'static str>,
        /// Where the tab stops while the user is signed out, when not on the shop: a sign-in
        /// page on another site, which the guard stopped.
        stops_at: Option<&'static str>,
        /// Whole-page reads, apart from looks at the tab's address.
        reads: Arc<std::sync::atomic::AtomicUsize>,
        /// The page holds a captcha's script, with no widget.
        captcha_script: bool,
        /// The user never signs in.
        stays_out: bool,
        /// The whole-page read that fails, counting from 1: a navigation in flight.
        fail_read: Option<usize>,
        /// The whole-page read right after which the user signs in, counting from 1.
        signs_in_after: Option<usize>,
        /// Where the tab's look is, when not on the shop.
        looks_at: Option<&'static str>,
        /// The site's own captcha selectors the action's tab was opened with.
        challenge: std::sync::Mutex<Option<Vec<String>>>,
        /// It is ssoxy's own browser: the user's session comes in through `seed`.
        own: bool,
        /// The tab's first click lands where it stops signed out.
        stops_on_click: bool,
    }

    /// Signed in, clicked, where the user leaves the tab once signed in, where a click hands
    /// the tab to, where it stops signed out, its reads, the read that fails and the read
    /// after which the user signs in.
    struct SignInTab(
        Arc<std::sync::atomic::AtomicBool>,
        bool,
        Option<&'static str>,
        Option<&'static str>,
        Option<&'static str>,
        Arc<std::sync::atomic::AtomicUsize>,
        Option<usize>,
        Option<usize>,
        bool,
    );

    impl SignInTab {
        fn page(&self) -> Snapshot {
            let signed_in = self.0.load(std::sync::atomic::Ordering::SeqCst);
            if let Some(store) = self.3.filter(|_| self.1) {
                return Snapshot::new(Url::parse(store).unwrap(), "<p>Store</p>");
            }
            if let Some(stop) = self.4.filter(|_| !signed_in) {
                return Snapshot::new(Url::parse(stop).unwrap(), "");
            }
            let at = self.2.filter(|_| signed_in).unwrap_or("https://shop.test/");
            Snapshot::new(Url::parse(at).unwrap(), shop_page(signed_in, self.1))
        }
    }

    fn shop_page(signed_in: bool, clicked: bool) -> &'static str {
        match (signed_in, clicked) {
            (false, _) => "<a id=login>Sign in</a>",
            (true, false) => "<button id=go>Go</button>",
            (true, true) => "<p id=ok>Saved</p>",
        }
    }

    impl crate::actions::run::Tab for SignInTab {
        async fn pace(&mut self, _: &str, _: std::time::Duration) {}
        async fn goto(&mut self, _: &Url) -> Result<Snapshot> {
            self.read().await
        }
        async fn enter_frame(&mut self, _: &str) -> Result<()> {
            bail!("no frames here")
        }
        async fn read(&mut self) -> Result<Snapshot> {
            let n = self.5.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if self.6 == Some(n) {
                bail!("Execution context was destroyed");
            }
            let page = self.page();
            if self.7 == Some(n) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(page)
        }
        async fn url(&mut self) -> Result<Url> {
            Ok(self.page().url)
        }
        async fn click(&mut self, _: &Locate<'_>, _: Veto<'_>, _: bool) -> Result<Option<Halt>> {
            if self.8 && !self.1 {
                self.0.store(false, std::sync::atomic::Ordering::SeqCst);
            }
            self.1 = true;
            Ok(None)
        }
    }

    impl Browse for SignsIn {
        fn via(&self) -> Via {
            match self.own {
                true => Via::Own,
                false => Via::User,
            }
        }
        async fn open(&self, _: &Url, _: Load) -> Result<Page> {
            bail!("not used")
        }
        async fn browser(&self) -> Option<String> {
            None
        }
        async fn unreachable(&self) -> Option<String> {
            None
        }
        async fn seed(&self, _: &str, _: Vec<Cookie>) -> Result<()> {
            // The session the user has in their own browser.
            self.signed_in
                .store(true, std::sync::atomic::Ordering::SeqCst);
            self.held.lock().unwrap().push("seed".into());
            Ok(())
        }
        async fn forget(&self, _: &str) -> Result<()> {
            Ok(())
        }
        async fn front(&self, id: u64) -> Result<()> {
            self.held.lock().unwrap().push(format!("front {id}"));
            // The user signs in once the tab is in front of them.
            self.signed_in.store(
                !self.closes && !self.stays_out,
                std::sync::atomic::Ordering::SeqCst,
            );
            Ok(())
        }
        async fn peek(&self, _: u64, _: Peek) -> Result<Page> {
            if self.closes {
                return Err(crate::browser::Gone.into());
            }
            // The catalog's markers, at most a captcha's script, never match the shop: the
            // action's own read decides.
            let html = match self.captcha_script {
                true => {
                    r#"<script src="https://challenges.cloudflare.com/turnstile/v0/api.js"></script>"#
                }
                false => "",
            };
            let at = self.looks_at.unwrap_or("https://shop.test/");
            Ok(Page::from_html(at, html))
        }
        fn release(&self, id: u64) {
            self.held.lock().unwrap().push(format!("release {id}"));
        }
    }

    impl Acts for SignsIn {
        type Tab = SignInTab;
        async fn tab(&self, _: Via, _: Scope, challenge: Vec<String>) -> Result<SignInTab> {
            *self.challenge.lock().unwrap() = Some(challenge);
            Ok(SignInTab(
                self.signed_in.clone(),
                false,
                self.wanders,
                self.hands_to,
                self.stops_at,
                self.reads.clone(),
                self.fail_read,
                self.signs_in_after,
                self.stops_on_click,
            ))
        }
        async fn close_tab(&self, _: SignInTab, hand_over: bool) {
            let what = match hand_over {
                true => "close all but the page",
                false => "close",
            };
            self.held.lock().unwrap().push(what.into());
        }
        async fn hold(&self, _: &SignInTab) -> Option<u64> {
            Some(7)
        }
        async fn unhold(&self, id: u64) {
            self.held.lock().unwrap().push(format!("unhold {id}"));
        }
        fn forget_hold(&self, id: u64) {
            self.held.lock().unwrap().push(format!("forget {id}"));
        }
        async fn ready(&self, _: Via) -> Result<()> {
            Ok(())
        }
    }

    /// A sign-in that shows only after the click copies the session there for the next call, and
    /// the item doesn't run again by itself.
    #[tokio::test(start_paused = true)]
    async fn in_ssoxys_own_browser_a_clicked_item_does_not_run_again() {
        let b = SignsIn {
            own: true,
            stops_on_click: true,
            signed_in: Arc::new(true.into()),
            ..SignsIn::default()
        };
        let w = Web::new(Arc::new(b), shop(false), &[])
            .with_cookies(Arc::new(crate::tools::tests::Session));
        let plan = w
            .plan_action("shop", "save", &BTreeMap::new(), &[])
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let acting = Acting::new(dir.path().join("actions.jsonl"));
        let stop = CancellationToken::new();
        let ran = w
            .act(&plan, &acting, Confirmed::Form, None, &stop)
            .await
            .unwrap();
        let outcome = &ran.results[0].outcome;
        assert!(matches!(outcome, Outcome::NeedsUser { .. }), "{outcome:?}");
        let held = w.browser.held.lock().unwrap().clone();
        assert!(held.contains(&"seed".to_owned()), "{held:?}");
    }

    /// In ssoxy's own browser, a sign-in copies the user's session on the action's origins from
    /// their browser, and the item runs once more, without waiting for the user. The user's yes to
    /// the plan, which names the sites, is what lets it: the host is not in `allow`, and isn't
    /// afterwards either.
    #[tokio::test(start_paused = true)]
    async fn in_ssoxys_own_browser_a_sign_in_copies_the_session_and_runs_again() {
        let sites = Sites::parse(
            r##"{"entries": [{"id": "shop", "name": "Shop", "actions": {"save": {
            "title": "Save", "effect": "Saves.", "origins": ["https://shop.test"],
            "signed_out": "#login",
            "steps": [{"goto": "https://shop.test/"}, {"click": "#go"}, {"expect": {"shown": "#ok"}}]
            }}}]}"##,
        )
        .unwrap();
        let browser = SignsIn {
            own: true,
            ..SignsIn::default()
        };
        let w = Web::new(Arc::new(browser), sites, &[])
            .with_cookies(Arc::new(crate::tools::tests::Session));
        let plan = w
            .plan_action("shop", "save", &BTreeMap::new(), &[])
            .await
            .unwrap();
        assert!(!plan.user_browser);
        let dir = tempfile::tempdir().unwrap();
        let acting = Acting::new(dir.path().join("actions.jsonl"));
        let ran = w
            .act(
                &plan,
                &acting,
                Confirmed::Form,
                None,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            matches!(ran.results[0].outcome, Outcome::Done { .. }),
            "{:?}",
            ran.results
        );
        assert_eq!(*w.browser.held.lock().unwrap(), ["seed", "close"]);
        assert!(!w.session.lock().unwrap().allows("shop.test"));
    }

    /// The origins' session that can't be copied says why, in a note of the answer: the
    /// extension's words name the click or the parent domain to allow.
    #[tokio::test]
    async fn a_session_that_could_not_be_copied_for_an_origin_says_why() {
        struct Fails(&'static str, bool);
        impl ssoxy_core::cookie::CookieSource for Fails {
            fn load(&self, _: &url::Url) -> Result<ssoxy_core::cookie::Found> {
                match self.1 {
                    true => Err(ssoxy_core::cookie::NoCookies(self.0.into()).into()),
                    false => anyhow::bail!("{}", self.0),
                }
            }
        }
        let sites = || {
            Sites::parse(
                r##"{"entries": [{"id": "shop", "name": "Shop", "actions": {"save": {
                "title": "Save", "effect": "Saves.", "origins": ["https://shop.test"],
                "steps": [{"goto": "https://shop.test/"}, {"expect": {"shown": "#ok"}}]
                }}}]}"##,
            )
            .unwrap()
        };
        let action = sites().iter().next().unwrap().actions["save"].clone();
        for (source, said) in [
            (
                Fails(
                    "the browser has no cookies for shop.test. Allow `*.test`.\nChecked: x",
                    true,
                ),
                "the browser has no cookies for shop.test. Allow `*.test`.",
            ),
            // Any other failure too: its first line, with no address's query, not the lines below.
            (
                Fails(
                    "the keyring of https://shop.test/a?q=secret is locked\nChecked: C:\\Users\\x",
                    false,
                ),
                "the keyring of https://shop.test/a?… is locked",
            ),
        ] {
            let w =
                Web::new(Arc::new(SignsIn::default()), sites(), &[]).with_cookies(Arc::new(source));
            let notices = crate::tools::NOTICES
                .scope(Default::default(), async {
                    assert!(!w.seed_origins(&action, true).await);
                    crate::tools::NOTICES.with(|n| n.borrow().clone())
                })
                .await;
            assert_eq!(
                notices,
                [format!(
                    "ssoxy did not copy your session for shop.test: {said}"
                )]
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_sign_in_page_waits_for_the_user_in_the_tab_then_the_item_runs() {
        let sites = Sites::parse(
            r##"{"entries": [{"id": "shop", "name": "Shop", "actions": {"save": {
            "title": "Save", "effect": "Saves.", "origins": ["https://shop.test"],
            "signed_out": "#login", "challenge": ["#shop-check"],
            "steps": [{"goto": "https://shop.test/"}, {"click": "#go"}, {"expect": {"shown": "#ok"}}]
            }}}]}"##,
        )
        .unwrap();
        let w = Web::new(Arc::new(SignsIn::default()), sites, &[]).attended(true);
        let plan = w
            .plan_action("shop", "save", &BTreeMap::new(), &[])
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let acting = Acting::new(dir.path().join("actions.jsonl"));
        let ran = w
            .act(
                &plan,
                &acting,
                Confirmed::Form,
                None,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            matches!(ran.results[0].outcome, Outcome::Done { .. }),
            "{:?}",
            ran.results
        );
        // The tab judges the recipe's own captcha as rendered or not, from its first page on.
        assert_eq!(
            *w.browser.challenge.lock().unwrap(),
            Some(vec!["#shop-check".to_owned()])
        );
        assert_eq!(
            *w.browser.held.lock().unwrap(),
            ["front 7", "forget 7", "close"]
        );
        // The page load, the stop, then the run after it (page load, click, outcome) are all in
        // the log.
        let log = std::fs::read_to_string(dir.path().join("actions.jsonl")).unwrap();
        assert_eq!(log.lines().count(), 5, "{log}");

        // Without a way to ask the user, it stops and says so, as before.
        let mut w = Web::new(Arc::new(SignsIn::default()), w.sites, &[]);
        let ran = w
            .act(
                &plan,
                &acting,
                Confirmed::Form,
                None,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(matches!(ran.results[0].outcome, Outcome::NeedsUser { .. }));
        assert_eq!(*w.browser.held.lock().unwrap(), ["close"]);

        // Signed in, the user went on to another page: ssoxy leaves the tab to them.
        let wanders = SignsIn {
            wanders: Some("https://elsewhere.test/"),
            ..SignsIn::default()
        };
        let sites = std::mem::take(&mut w.sites);
        let w = Web::new(Arc::new(wanders), sites, &[]).attended(true);
        let ran = w
            .act(
                &plan,
                &acting,
                Confirmed::Form,
                None,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        match &ran.results[0].outcome {
            Outcome::NeedsUser { why, .. } => assert!(why.contains("left it to you"), "{why}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(*w.browser.held.lock().unwrap(), ["front 7", "unhold 7"]);

        // The user closes the tab instead: the wait ends at the next look, not at its timeout.
        let closes = SignsIn {
            closes: true,
            ..SignsIn::default()
        };
        let w = Web::new(Arc::new(closes), w.sites, &[]).attended(true);
        let started = tokio::time::Instant::now();
        let ran = w
            .act(
                &plan,
                &acting,
                Confirmed::Form,
                None,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        match &ran.results[0].outcome {
            Outcome::NeedsUser { why, .. } => assert!(why.contains("closed it"), "{why}"),
            other => panic!("{other:?}"),
        }
        assert!(
            started.elapsed() <= super::super::POLL * 2,
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            *w.browser.held.lock().unwrap(),
            ["front 7", "release 7", "close"]
        );
    }

    /// A hand-off recipe done by its `stop_if` (already done) never left the shop: its tab
    /// closes, as any run's does.
    #[tokio::test]
    async fn a_hand_off_done_on_the_shop_closes_its_tab() {
        let sites = Sites::parse(
            r##"{"entries": [{"id": "shop", "name": "Shop", "actions": {"go": {
            "title": "Go", "effect": "Goes.", "origins": ["https://shop.test"],
            "signed_out": "#login",
            "steps": [{"goto": "https://shop.test/"},
                {"stop_if": {"css": "#go", "outcome": "done", "why": "Already there."}},
                {"click": "#go"}, {"expect": "away"}]
            }}}]}"##,
        )
        .unwrap();
        let b = SignsIn {
            hands_to: Some("https://store.test/"),
            ..SignsIn::default()
        };
        b.signed_in.store(true, std::sync::atomic::Ordering::SeqCst);
        let w = Web::new(Arc::new(b), sites, &[]).attended(true);
        let plan = w
            .plan_action("shop", "go", &BTreeMap::new(), &[])
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let acting = Acting::new(dir.path().join("actions.jsonl"));
        let stop = CancellationToken::new();
        let ran = w
            .act(&plan, &acting, Confirmed::Form, None, &stop)
            .await
            .unwrap();
        match &ran.results[0].outcome {
            Outcome::Done { detail } => assert_eq!(detail, "Already there."),
            other => panic!("{other:?}"),
        }
        assert_eq!(*w.browser.held.lock().unwrap(), ["close"]);
    }

    /// The page the user signs in on keeps a captcha's script with no widget, as a site with
    /// Turnstile on its pages does: the action's own read judges it, and the item runs.
    #[tokio::test(start_paused = true)]
    async fn a_captchas_script_alone_doesnt_keep_the_wait() {
        let sites = Sites::parse(
            r##"{"challenges": {"captcha": {"html": ["challenges.cloudflare.com"]}},
            "entries": [{"id": "shop", "name": "Shop", "actions": {"save": {
            "title": "Save", "effect": "Saves.", "origins": ["https://shop.test"],
            "signed_out": "#login",
            "steps": [{"goto": "https://shop.test/"}, {"click": "#go"}, {"expect": {"shown": "#ok"}}]
            }}}]}"##,
        )
        .unwrap();
        let b = SignsIn {
            captcha_script: true,
            ..SignsIn::default()
        };
        let reads = b.reads.clone();
        let w = Web::new(Arc::new(b), sites, &[]).attended(true);
        let look = w.browser.peek(7, Peek::Snapshot).await.unwrap();
        assert!(w.marks.needs_user(&look) && w.marks.by_captcha_html(&look));
        let plan = w
            .plan_action("shop", "save", &BTreeMap::new(), &[])
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let acting = Acting::new(dir.path().join("actions.jsonl"));
        let started = tokio::time::Instant::now();
        let stop = CancellationToken::new();
        let ran = w
            .act(&plan, &acting, Confirmed::Form, None, &stop)
            .await
            .unwrap();
        assert!(
            matches!(ran.results[0].outcome, Outcome::Done { .. }),
            "{:?}",
            ran.results
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
        // The stop's load, one read in the wait, then the run again: goto, the click's read, the
        // expect.
        let n = reads.load(std::sync::atomic::Ordering::SeqCst);
        assert!(n <= 7, "{n}");

        // Never signed in, the look never changes: one read for it, not one every look.
        let b = SignsIn {
            captcha_script: true,
            stays_out: true,
            ..SignsIn::default()
        };
        let reads = b.reads.clone();
        let w = Web::new(Arc::new(b), w.sites, &[]).attended(true);
        let ran = w
            .act(&plan, &acting, Confirmed::Form, None, &stop)
            .await
            .unwrap();
        match &ran.results[0].outcome {
            Outcome::NeedsUser { why, .. } => assert!(why.contains("minutes"), "{why}"),
            other => panic!("{other:?}"),
        }
        let n = reads.load(std::sync::atomic::Ordering::SeqCst);
        assert!(n <= 3, "{n}");
    }

    /// The shop's `save` action, which the user signs in for, and with `captcha` the marker of
    /// Turnstile's script.
    fn shop(captcha: bool) -> Sites {
        let challenges = match captcha {
            true => r#""challenges": {"captcha": {"html": ["challenges.cloudflare.com"]}},"#,
            false => "",
        };
        Sites::parse(&format!(
            r##"{{{challenges} "entries": [{{"id": "shop", "name": "Shop", "actions": {{"save": {{
            "title": "Save", "effect": "Saves.", "origins": ["https://shop.test"],
            "signed_out": "#login",
            "steps": [{{"goto": "https://shop.test/"}}, {{"click": "#go"}},
                {{"expect": {{"shown": "#ok"}}}}]
            }}}}}}]}}"##
        ))
        .unwrap()
    }

    /// Runs the shop's `save` in `b`: its outcome and the whole-page reads.
    async fn save(b: SignsIn, sites: Sites) -> (Outcome, usize) {
        let reads = b.reads.clone();
        let w = Web::new(Arc::new(b), sites, &[]).attended(true);
        let plan = w
            .plan_action("shop", "save", &BTreeMap::new(), &[])
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let acting = Acting::new(dir.path().join("actions.jsonl"));
        let stop = CancellationToken::new();
        let ran = w
            .act(&plan, &acting, Confirmed::Form, None, &stop)
            .await
            .unwrap();
        let outcome = ran.results.into_iter().next().unwrap().outcome;
        (outcome, reads.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// ADR 0109: a bot check the user passes in an action's tab is logged, rests its host and is
    /// said in the answer, as one a read meets. One that passes by itself is none of those, and
    /// the user isn't asked.
    #[tokio::test(start_paused = true)]
    async fn a_bot_check_in_an_action_is_logged_when_it_reaches_the_user() {
        for passes_by_itself in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join(ssoxy_core::log::FILE);
            ssoxy_core::log::record_waits_to(log.clone(), "mcp");
            let pace = dir.path().join("pace");
            let b = SignsIn {
                stops_at: Some("https://shop.test/captcha"),
                // The third read is the first of the wait: the check passes right after it.
                signs_in_after: passes_by_itself.then_some(3),
                ..SignsIn::default()
            };
            let w = Web::new(Arc::new(b), shop(false), &[])
                .attended(true)
                .paced_in(pace.clone());
            let plan = w
                .plan_action("shop", "save", &BTreeMap::new(), &[])
                .await
                .unwrap();
            let acting = Acting::new(dir.path().join("actions.jsonl"));
            let stop = CancellationToken::new();
            let ran = w
                .act(&plan, &acting, Confirmed::Form, None, &stop)
                .await
                .unwrap();
            assert!(
                matches!(ran.results[0].outcome, Outcome::Done { .. }),
                "{:?}",
                ran.results
            );
            let asked = !passes_by_itself;
            let fronted = (w.browser.held.lock().unwrap()).contains(&"front 7".to_owned());
            assert_eq!(fronted, asked);
            let logged = std::fs::read_to_string(&log).unwrap_or_default();
            let line = r#"{"event":"check","at":"#;
            assert_eq!(logged.contains(line), asked, "{logged}");
            assert_eq!(crate::pace::resting(&pace, "shop.test").is_some(), asked);
            let said = ran.warnings.join(" ");
            assert_eq!(
                said.contains("asked to pass a bot check on shop.test"),
                asked,
                "{said}"
            );
        }
    }

    /// Once the item has clicked, only an answer in the host reruns it: without one, a bot check
    /// or a sign-in that could clear by itself leaves the item needing the user. A check is logged
    /// either way, and so is one met on the run that follows a wait.
    #[tokio::test(start_paused = true)]
    async fn a_clicked_item_reruns_only_on_an_answer() {
        const CHECK: Option<&str> = Some("https://shop.test/captcha");
        // Where the tab stops, whether it did before the click too, whether the host asks, then
        // whether the item ends done, and the `check` lines.
        for (stops_at, at_first, asks, done, checks) in [
            (CHECK, false, false, false, 1),
            (None, false, false, false, 0),
            (CHECK, false, true, true, 1),
            (CHECK, true, false, false, 2),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join(ssoxy_core::log::FILE);
            ssoxy_core::log::record_waits_to(log.clone(), "mcp");
            let b = SignsIn {
                stops_at,
                stops_on_click: true,
                signed_in: Arc::new((!at_first).into()),
                ..SignsIn::default()
            };
            let w = Web::new(Arc::new(b), shop(false), &[])
                .attended(true)
                .paced_in(dir.path().join("pace"));
            let plan = w
                .plan_action("shop", "save", &BTreeMap::new(), &[])
                .await
                .unwrap();
            let acting = Acting::new(dir.path().join("actions.jsonl"));
            let stop = CancellationToken::new();
            let run = w.act(&plan, &acting, Confirmed::Form, None, &stop);
            let ran = match asks {
                true => {
                    let user = Arc::new(crate::tools::tests::User {
                        yes: true,
                        asked: Default::default(),
                    });
                    crate::tools::ASK.scope(user, run).await
                }
                false => run.await,
            }
            .unwrap();
            let case = format!("{stops_at:?} {at_first} {asks}");
            let outcome = &ran.results[0].outcome;
            assert_eq!(
                matches!(outcome, Outcome::Done { .. }),
                done,
                "{case}: {outcome:?}"
            );
            // A tab is waited in only where an answer may rerun the item, or nothing was clicked.
            let held = w.browser.held.lock().unwrap().clone();
            let fronted = held.contains(&"front 7".to_owned());
            assert_eq!(fronted, asks || at_first, "{case}: {held:?}");
            let logged = std::fs::read_to_string(&log).unwrap_or_default();
            let lines = logged.matches(r#"{"event":"check","at":"#).count();
            assert_eq!(lines, checks, "{case}: {logged}");
        }
    }

    /// The wait's first read fails, a navigation in flight, and the look stays the same: the
    /// page is read again, and the item runs.
    #[tokio::test(start_paused = true)]
    async fn a_read_that_fails_is_tried_again() {
        for captcha in [false, true] {
            let b = SignsIn {
                fail_read: Some(3),
                captcha_script: captcha,
                ..SignsIn::default()
            };
            let (outcome, _) = save(b, shop(captcha)).await;
            assert!(
                matches!(outcome, Outcome::Done { .. }),
                "{captcha}: {outcome:?}"
            );
        }
    }

    /// The user signs in after the wait's first read, and the look (address, title, markers,
    /// ready state, text length) doesn't change: the recipe's own mark tells, read again.
    #[tokio::test(start_paused = true)]
    async fn a_sign_in_that_leaves_the_look_alone_still_ends_the_wait() {
        let b = SignsIn {
            stays_out: true,
            signs_in_after: Some(3),
            ..SignsIn::default()
        };
        let (outcome, _) = save(b, shop(false)).await;
        assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
    }

    /// The user signs in, then the page moves off the origins to a long host that starts like a
    /// store's, with a 100,000-character path: the item's answer stays within an outcome's cap,
    /// with ssoxy's words and the real domain in it whole.
    #[tokio::test(start_paused = true)]
    async fn a_long_address_after_a_wait_stays_short() {
        let label = "a".repeat(60);
        let host = format!("www.magazineluiza.com.br.{label}.{label}.{label}.evil.example");
        let far: &'static str =
            Box::leak(format!("https://{host}/{}", "a".repeat(100_000)).into_boxed_str());
        let moved = format!("The tab moved to https://{host}/…, so ssoxy left it to you");
        let b = SignsIn {
            wanders: Some(far),
            ..SignsIn::default()
        };
        let (outcome, _) = save(b, shop(false)).await;
        match outcome {
            Outcome::NeedsUser { why, page, .. } => {
                assert!(
                    why.chars().count() <= crate::actions::run::SAID,
                    "{}",
                    why.len()
                );
                assert!(why.contains(&moved), "{why}");
                assert!(why.ends_with("did nothing more."), "{why}");
                assert!(page.chars().count() <= 200, "{}", page.len());
            }
            other => panic!("{other:?}"),
        }

        // A recipe's `needs_user` at its longest, and the same wander: together they pass the
        // cap, and the first gives way, so where the tab went shows whole.
        let why = format!("{}.", "W".repeat(299));
        let sites = Sites::parse(&format!(
            r##"{{"entries": [{{"id": "shop", "name": "Shop", "actions": {{"save": {{
            "title": "Save", "effect": "Saves.", "origins": ["https://shop.test"],
            "needs_user": [{{"css": "#login", "why": "{why}"}}],
            "steps": [{{"goto": "https://shop.test/"}}, {{"click": "#go"}},
                {{"expect": {{"shown": "#ok"}}}}]
            }}}}}}]}}"##
        ))
        .unwrap();
        let b = SignsIn {
            wanders: Some(far),
            ..SignsIn::default()
        };
        match save(b, sites).await.0 {
            Outcome::NeedsUser { why: said, .. } => {
                assert!(said.starts_with(&why[..200]), "{said}");
                assert!(said.contains(&moved), "{said}");
                assert!(said.ends_with("did nothing more."), "{said}");
                let n = said.chars().count();
                assert!(n <= crate::actions::run::SAID, "{n}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// Two items whose ids show alike: picking by that id runs neither.
    #[test]
    fn an_id_two_items_share_runs_nothing() {
        let item = |n: &str| Item {
            id: "https://shop.test/g…".into(),
            title: n.into(),
            url: None,
            until: None,
            notes: None,
            state: crate::actions::list::OPEN.into(),
            fields: BTreeMap::from([("id".into(), format!("https://shop.test/g{n}"))]),
        };
        let listed = vec![item("1"), item("2")];
        let err = pick(listed.clone(), &["https://shop.test/g…".into()]).unwrap_err();
        assert!(err.to_string().contains("more than one item"), "{err}");
        assert_eq!(code(&err), Code::InvalidInput);
        assert_eq!(pick(listed, &[]).unwrap().len(), 2);
    }

    /// A look that only a captcha's script marks, off the action's origins: never read there.
    #[tokio::test(start_paused = true)]
    async fn a_captchas_look_off_the_origins_is_never_read() {
        let b = SignsIn {
            captcha_script: true,
            stays_out: true,
            looks_at: Some("https://challenges.example/"),
            ..SignsIn::default()
        };
        let (outcome, reads) = save(b, shop(true)).await;
        match outcome {
            Outcome::NeedsUser { why, .. } => assert!(why.contains("minutes"), "{why}"),
            other => panic!("{other:?}"),
        }
        // The reads up to the stop, and none in the wait.
        assert_eq!(reads, 2);
    }

    /// A run the guard stopped on a sign-in page off the action's origins: nothing there is the
    /// user's to answer, so ssoxy neither waits nor reads that page.
    #[tokio::test(start_paused = true)]
    async fn a_stop_off_the_origins_is_never_waited_for() {
        let sites = Sites::parse(
            r##"{"entries": [{"id": "shop", "name": "Shop", "actions": {"save": {
            "title": "Save", "effect": "Saves.", "origins": ["https://shop.test"],
            "steps": [{"goto": "https://shop.test/"}, {"click": "#go"}, {"expect": {"shown": "#ok"}}]
            }}}]}"##,
        )
        .unwrap();
        let b = SignsIn {
            stops_at: Some("https://accounts.test/login"),
            ..SignsIn::default()
        };
        let reads = b.reads.clone();
        let w = Web::new(Arc::new(b), sites, &[]).attended(true);
        let plan = w
            .plan_action("shop", "save", &BTreeMap::new(), &[])
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let acting = Acting::new(dir.path().join("actions.jsonl"));
        let stop = CancellationToken::new();
        let ran = w
            .act(&plan, &acting, Confirmed::Form, None, &stop)
            .await
            .unwrap();
        match &ran.results[0].outcome {
            Outcome::NeedsUser { page, .. } => assert!(page.contains("accounts.test"), "{page}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            *w.browser.held.lock().unwrap(),
            ["close"],
            "not fronted or held"
        );
        let reads = reads.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(reads, 1, "the step's own load, then nothing");
    }

    /// A recipe's `payment` stops the item at once: never fronted, held or waited for, even in
    /// the user's browser, where the user could pay meanwhile and the item would then pass.
    #[tokio::test(start_paused = true)]
    async fn a_payment_stop_is_never_waited_for() {
        // Signed out, the shop shows `#login`, both a sign-in, which is waited for, and a
        // payment form; fronted, the user "signs in" and it goes.
        let sites = Sites::parse(
            r##"{"entries": [{"id": "shop", "name": "Shop", "actions": {"save": {
            "title": "Save", "effect": "Saves.", "origins": ["https://shop.test"],
            "signed_out": "#login", "payment": ["#login"],
            "steps": [{"goto": "https://shop.test/"}, {"click": "#go"}, {"expect": {"shown": "#ok"}}]
            }}}]}"##,
        )
        .unwrap();
        let w = Web::new(Arc::new(SignsIn::default()), sites, &[]).attended(true);
        let plan = w
            .plan_action("shop", "save", &BTreeMap::new(), &[])
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let acting = Acting::new(dir.path().join("actions.jsonl"));
        let ran = w
            .act(
                &plan,
                &acting,
                Confirmed::Form,
                None,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        match &ran.results[0].outcome {
            Outcome::NeedsUser { why, .. } => assert!(why.contains("before paying"), "{why}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            *w.browser.held.lock().unwrap(),
            ["close"],
            "not fronted or held"
        );
    }

    /// A hand-off to the store, with the user signed in already or after a wait: the store's
    /// tab stays open for the user both ways. Outside their browser, it isn't offered at all.
    #[tokio::test(start_paused = true)]
    async fn a_hand_off_leaves_the_store_tab_open() {
        let file = r##"{"entries": [{"id": "shop", "name": "Shop", "actions": {"go": {
            "title": "Go", "effect": "Goes.", "origins": ["https://shop.test"],
            "signed_out": "#login",
            "steps": [{"goto": "https://shop.test/"}, {"click": "#go"}, {"expect": "away"}]
            }}}]}"##;
        let web = |b: SignsIn, own| {
            Web::new(
                Arc::new(SignsIn { own, ..b }),
                Sites::parse(file).unwrap(),
                &[],
            )
            .attended(true)
        };
        let store = || SignsIn {
            hands_to: Some("https://store.test/"),
            ..SignsIn::default()
        };
        let none = BTreeMap::new();
        let e = web(store(), true)
            .plan_action("shop", "go", &none, &[])
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("Nothing was done"), "{e:#}");
        assert_eq!(code(&e), Code::ExtensionRequired);

        let dir = tempfile::tempdir().unwrap();
        let acting = Acting::new(dir.path().join("actions.jsonl"));
        let signed_in = store();
        signed_in
            .signed_in
            .store(true, std::sync::atomic::Ordering::SeqCst);
        for (b, held) in [
            (signed_in, &["close all but the page"][..]),
            (store(), &["front 7", "forget 7", "close all but the page"]),
        ] {
            let w = web(b, false);
            let plan = w.plan_action("shop", "go", &none, &[]).await.unwrap();
            let stop = CancellationToken::new();
            let ran = w
                .act(&plan, &acting, Confirmed::Form, None, &stop)
                .await
                .unwrap();
            match &ran.results[0].outcome {
                Outcome::Done { detail } => assert!(detail.contains("store.test"), "{detail}"),
                other => panic!("{other:?}"),
            }
            assert_eq!(*w.browser.held.lock().unwrap(), held);
        }
    }

    #[tokio::test]
    async fn under_the_extension_an_actions_origins_load_in_the_users_browser() {
        // An action's list loads in the user's browser, which holds their session, behind the
        // extension's permission for the site (ADR 0040, "Accepted"). In ssoxy's own browser the
        // list needs `allow` first: `an_actions_list_and_plan_copy_the_session_only_for_a_host_in_allow`.
        let mut w = web("meliuz-magazine-luiza.html", Via::User);
        let got = w
            .list_actions("meliuz", None, &store("cupom-magazine-luiza"))
            .await
            .unwrap();
        assert_eq!(got.actions[0].items.as_ref().unwrap()[0].state, "open");
        assert!(w.browser.1.lock().unwrap().is_empty());
        // The same origins anywhere else, as `fetch` loads them, get a private context: an
        // action's origins aren't the catalog's search hosts.
        let only = r#"{"entries": [{"id": "shop", "name": "Shop", "actions": {"save": {
            "title": "Save", "effect": "Saves.",
            "origins": ["https://a.shop.test", "https://b.shop.test"],
            "steps": [{"goto": "https://a.shop.test/"}, {"expect": {"shown": "p"}}]}}}]}"#;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("shop.jsonc"), only).unwrap();
        w.sites = Sites::load(dir.path()).unwrap();
        for o in ["https://a.shop.test/", "https://b.shop.test/"] {
            let u = Url::parse(o).unwrap();
            assert!(
                !w.session.lock().unwrap().allows(u.host_str().unwrap()),
                "{o}"
            );
            let _ = w
                .visit(&u, Load::default(), Backend::Auto, |_| ((), Ok(true)))
                .await;
        }
        assert_eq!(*w.browser.1.lock().unwrap(), ["a.shop.test", "b.shop.test"]);
    }

    #[tokio::test]
    async fn session_paths_of_a_search_dont_reach_an_action() {
        // The user's search on Méliuz's host gives the session only to its results pages.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("meliuz-search.jsonc"),
            r#"{"entries": [{"id": "meliuz_search", "name": "Méliuz search", "kind": "site",
                "url": "https://www.meliuz.com.br/busca?q={query}", "each": "a",
                "session_paths": ["/busca"]}]}"#,
        )
        .unwrap();
        let mut w = web("meliuz-magazine-luiza.html", Via::User);
        w.sites = Sites::load(dir.path()).unwrap();
        // The action's list, on another path of that host, still loads with the session.
        let got = w
            .list_actions("meliuz", None, &store("cupom-magazine-luiza"))
            .await
            .unwrap();
        assert_eq!(got.actions[0].items.as_ref().unwrap()[0].state, "open");
        assert!(w.browser.1.lock().unwrap().is_empty());
        // The same page through `fetch` does not.
        let u = Url::parse("https://www.meliuz.com.br/desconto/cupom-magazine-luiza").unwrap();
        let _ = w
            .visit(&u, Load::default(), Backend::Auto, |_| ((), Ok(true)))
            .await;
        assert_eq!(*w.browser.1.lock().unwrap(), ["www.meliuz.com.br"]);
    }

    #[tokio::test]
    async fn a_plan_says_where_it_acts_and_names_each_item_once() {
        let w = web("meliuz-magazine-luiza.html", Via::User);
        let p = store("cupom-magazine-luiza");
        let id = w.list_actions("meliuz", None, &p).await.unwrap().actions[0]
            .items
            .as_ref()
            .unwrap()[0]
            .id
            .clone();
        let plan = w
            .plan_action("meliuz", "activate_cashback", &p, &[id.clone(), id])
            .await
            .unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.hosts, ["www.meliuz.com.br"]);
        assert!(plan.user_browser);
        assert!(plan.source.is_none(), "built in");
    }

    #[test]
    fn a_site_can_have_only_actions() {
        let only = r#"{"entries": [{"id": "shop", "name": "Shop", "actions": {"save": {
            "title": "Save", "effect": "Saves.", "origins": ["https://shop.test"],
            "steps": [{"goto": "https://shop.test/"}, {"expect": {"shown": "p"}}]}}}]}"#;
        assert!(Sites::parse(only).is_ok());
        let half = r#"{"entries": [{"id": "x", "name": "X", "kind": "shop", "each": "li"}]}"#;
        assert!(format!("{:#}", Sites::parse(half).unwrap_err()).contains("go together"));
        let bad = only.replace("https://shop.test/\"}", "https://evil.test/\"}");
        assert!(Sites::parse(&bad).is_err(), "a goto off the origins");
    }
}
