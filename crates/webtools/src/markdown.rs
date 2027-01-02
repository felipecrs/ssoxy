//! A rendered page as Markdown: its main content when it reads like an article, else the whole
//! page without navigation, scripts and form controls.
//!
//! Readability-style extraction alone loses listings, profiles and search results (many short,
//! link-heavy blocks), so its answer is kept only when the page reads like an article and the
//! extract holds a fair share of the page's text: the "gated" method of
//! <https://gist.github.com/sharmis-tp/d3eadf997be2d29f0d85f8f739c96109>, 86% content recall on
//! its 15-page set against 73% for dom_smoothie alone.
use dom_query::{Document, NodeId, NodeRef, Selection};
use htmd::element_handler::{Context, ContextKind, Element, HandlerResult, Handlers};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashSet};
use std::hash::{Hash, Hasher};
use url::Url;

/// What [`convert`] keeps.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Extract {
    /// The main content when the page reads like an article, else the whole page.
    #[default]
    Auto,
    /// The whole page, without navigation, scripts and form controls.
    Page,
}

pub struct Doc {
    pub title: String,
    pub markdown: String,
    /// The page's main landmark shows no text or named picture: still loading, or drawn only for
    /// a tab in front, so `markdown` may be only what surrounds it.
    pub hollow: bool,
}

/// Elements that never carry content for a reader, dropped before anything else. Hidden ones
/// too: a stale-session banner or a closed menu, which the reader never sees.
const NOISE: &str = "script, style, noscript, template, canvas, iframe, link, meta, video, audio, \
                     source, object, embed, [hidden], [style*='display:none'], \
                     [style*='display: none']";
/// Pictures, dropped once [`name_links`] has read what they say.
const PICTURES: &str = "img, picture, svg";
/// Page furniture, dropped from the whole-page fallback, with the page's own `header` and
/// `footer`. Of a form only its controls go: some pages are one form (ASP.NET).
const FURNITURE: &str = "nav, aside, input, select, textarea, datalist, button, dialog, \
                         [role=navigation], [role=banner], [role=contentinfo], [aria-hidden=true]";

/// The extract must hold this much of the cleaned page's text, and at least [`MIN_ARTICLE`]
/// characters, or the cleaned page is the answer.
const SHARE: f64 = 0.25;
const MIN_ARTICLE: usize = 500;
/// Readability passes a paragraph's score five elements up, so from a run of paragraphs this far
/// under its block none reaches what the blocks share. It can cut shallower ones too, but there
/// identical blocks are as likely a promo's. Looking twice as deep bounds the work.
const OUT_OF_REACH: usize = 4;
/// What is the article's text even in a `figure` with a picture, whose other words are its
/// credit and labels.
const PROSE: [&str; 6] = ["p", "ul", "ol", "blockquote", "table", "pre"];

/// `html` as Markdown, without what `drop`'s selectors match.
pub fn convert(html: &str, url: &Url, extract: Extract, drop: &[String]) -> Doc {
    convert_cleaned(html, url, extract, drop, &|_| None)
}

/// [`convert`], with each link rewritten by `clean`, which answers `None` to leave it as it is.
pub fn convert_cleaned(
    html: &str,
    url: &Url,
    extract: Extract,
    drop: &[String],
    clean: &dyn Fn(&Url) -> Option<String>,
) -> Doc {
    // As the browser that rendered it: a `noscript`'s text stays in it, to go with it.
    let doc = crate::page::scripted(html);
    // The document's own title comes first; SVG icons in the body carry `<title>`s of their own.
    let title = doc.select("title").first().text().trim().to_owned();
    // Where the page's relative links point, as a browser reads it.
    let base = (doc.select("base[href]").attr("href"))
        .and_then(|href| url.join(&href).ok())
        .filter(|base| !matches!(base.scheme(), "data" | "javascript"))
        .unwrap_or_else(|| url.clone());
    keep_scripts_notes(&doc);
    doc.select(NOISE).remove();
    for d in drop {
        if let Some(found) = doc.try_select(d) {
            found.remove();
        }
    }
    cap_depth(&doc);
    cap_columns(&doc);
    keep_table_cells(&doc);
    unhide_the_page(&doc);
    unhide_labelled_images(&doc);
    space_numbers(&doc);
    let hollow = hollow(&doc);
    lift_captions(&doc);
    absolutize(&doc, &base, clean);
    // Noted while the pictures are still there.
    let pictured = pictured(&doc);
    name_links(&doc);
    flatten_links(&doc);
    let article = (extract == Extract::Auto)
        .then(|| article(&doc, url))
        .flatten()
        .filter(|&(_, len)| len >= MIN_ARTICLE)
        // Read now, before the page's furniture goes.
        .map(|(html, len)| (alike_runs(&doc, &html, &pictured), html, len));
    doc.select(FURNITURE).remove();
    crate::page::remove_page_header_footer(&doc);
    let page_html = doc.select("body").html().to_string();
    let page_text_len = doc.select("body").text().trim().chars().count();
    let html = match article {
        Some((runs, html, len)) if len as f64 >= SHARE * page_text_len as f64 => {
            with_runs(html, runs, url)
        }
        _ => page_html,
    };
    Doc {
        title,
        markdown: to_markdown(&html),
        hollow,
    }
}

/// Pages set inline elements apart with CSS, which Markdown doesn't carry, so two numbers in
/// neighbouring elements, as a price and its discount, would read as one: they get a space.
/// Text split within one element stays whole, and so does code.
fn space_numbers(doc: &Document) {
    // What starts a line of its own, where no space is due.
    const LINES: &str = "address, article, aside, blockquote, body, caption, dd, details, \
                         dialog, div, dl, dt, figcaption, figure, footer, h1, h2, h3, h4, h5, h6, \
                         header, li, main, nav, ol, p, section, summary, table, td, th, tr, ul";
    let line = |n: &NodeRef| n.ancestors_it(None).find(|a| a.is(LINES)).map(|a| a.id);
    let parent = |n: &NodeRef| n.parent().map(|p| p.id);
    // The last text, when it ends in a digit.
    let mut digit: Option<NodeRef> = None;
    let texts: Vec<_> = (doc.root().descendants_it())
        .filter(|n| n.is_text())
        .collect();
    for n in texts {
        let text = n.text();
        if text.is_empty() {
            continue;
        }
        if text.starts_with(|c: char| c.is_ascii_digit())
            && digit.is_some_and(|d| parent(&d) != parent(&n) && line(&d) == line(&n))
            && !n.ancestors_it(None).any(|a| a.is("pre, code"))
        {
            n.insert_before(&doc.tree.new_text(" "));
        }
        digit = text.ends_with(|c: char| c.is_ascii_digit()).then_some(n);
    }
}

/// A component rendered by its server (a declarative shadow root) that draws nothing without
/// its scripts says so in a `noscript`: that line stays where the component is, as a reader
/// without scripts sees it, instead of an empty section.
fn keep_scripts_notes(doc: &Document) {
    for t in doc.select("template[shadowrootmode]").nodes() {
        let content =
            (t.element_ref().and_then(|e| e.template_contents)).and_then(|id| doc.tree.get(&id));
        let note = content.and_then(|c| {
            c.descendants_it()
                .filter(|n| n.has_name("noscript"))
                .map(|n| crate::dom::words(&n))
                // Parsed with scripting on, so markup in it is text: only a plain line is kept.
                .find(|s| s.to_lowercase().contains("javascript") && !s.contains('<'))
        });
        if let Some(note) = note {
            // The noscript's raw text, without a tag, is HTML text as it stands.
            Selection::from(*t).replace_with_html(format!("<p>{note}</p>"));
        }
    }
}

/// The deepest an element stays nested. htmd and readability walk the tree by recursion, and
/// about 1,150 levels overflow a 2 MiB thread's stack, which aborts the process. Real pages
/// stay under 100.
const MAX_DEPTH: usize = 256;

/// What is nested deeper than [`MAX_DEPTH`] becomes the plain text of its ancestor there.
fn cap_depth(doc: &Document) {
    let mut stack = vec![(doc.root(), 0)];
    while let Some((node, depth)) = stack.pop() {
        if depth < MAX_DEPTH {
            stack.extend(node.children_it(false).map(|c| (c, depth + 1)));
        } else if node.first_element_child().is_some() {
            node.set_text(crate::dom::words(&node));
        }
    }
}

/// A row's cells. A table also leaves a hidden `input` or an empty `form` in a row.
fn cells<'a>(row: &NodeRef<'a>) -> Vec<NodeRef<'a>> {
    let mut cells = row.element_children();
    cells.retain(|c| c.has_name("td") || c.has_name("th"));
    cells
}

/// The most cells a table row keeps. htmd writes every row with as many cells as the widest
/// one, so a row of thousands above thousands of rows is gigabytes.
const MAX_COLUMNS: usize = 100;

/// The text of the cells past [`MAX_COLUMNS`] joins the last one kept.
fn cap_columns(doc: &Document) {
    for row in doc.select("tr").nodes() {
        let cells = cells(row);
        if cells.len() > MAX_COLUMNS {
            let (last, rest) = (&cells[MAX_COLUMNS - 1], &cells[MAX_COLUMNS..]);
            let texts: Vec<String> = std::iter::once(last)
                .chain(rest)
                .map(|c| crate::dom::words(c))
                .collect();
            last.set_text(texts.join(" "));
            rest.iter().for_each(|c| c.remove_from_parent());
        }
    }
}

/// htmd writes a header row's `<th>` and any other row's `<td>`, and only the first row of a
/// `<thead>`: a row loses its name or shifts left. So the first row of a table with headers is
/// its one header row, and every cell after it is data.
// TODO: remove once https://github.com/letmutex/htmd/pull/183 and
// https://github.com/letmutex/htmd/pull/185 are released and htmd is upgraded.
fn keep_table_cells(doc: &Document) {
    for table in doc.select("table").nodes() {
        let parts = table.element_children();
        let rows: Vec<_> = parts
            .iter()
            .flat_map(|p| match p.has_name("tr") {
                true => vec![*p],
                false => p.element_children(),
            })
            .filter(|row| row.has_name("tr") && !cells(row).is_empty())
            .collect();
        let headed = parts.iter().any(|p| p.has_name("thead"))
            || (rows.iter()).any(|row| cells(row).iter().any(|c| c.has_name("th")));
        if !headed {
            continue;
        }
        for (i, row) in rows.iter().enumerate() {
            let kind = if i == 0 { "th" } else { "td" };
            cells(row).iter().for_each(|c| c.rename(kind));
        }
        for thead in parts.iter().filter(|p| p.has_name("thead")) {
            thead.rename("tbody");
        }
    }
}

/// Puts each caption above its table. htmd converts a table that has headers and no rows twice,
/// caption and all, so tables nested in captions took 2^depth and hung the call.
// TODO: remove once htmd converts a caption once and ssoxy uses that release:
// https://github.com/letmutex/htmd/issues/187
fn lift_captions(doc: &Document) {
    for caption in doc.select("table > caption").nodes() {
        if let Some(table) = caption.parent() {
            // It goes with a table that [`FURNITURE`] removes later, not above it.
            if table.is(FURNITURE) {
                caption.remove_from_parent();
                continue;
            }
            table.insert_before(caption);
            caption.rename("div");
            // Readability takes a captioned table for data, and must still.
            table.set_attr("summary", "");
        }
    }
}

/// An app's root is marked hidden while a modal is open, and it still is the page. A closed modal
/// is marked hidden too, so this holds only when no `main` or `h1` shows outside of them, and for
/// what holds most of the page's text.
fn unhide_the_page(doc: &Document) {
    const PAGE: &str = "main, [role=main], h1";
    const COVERS: &str = "[aria-hidden=true], dialog, [role=dialog], [role=alertdialog]";
    let shows = |n: &NodeRef| !n.is(COVERS) && !n.ancestors_it(None).any(|a| a.is(COVERS));
    if !doc.select(PAGE).nodes().iter().any(shows) {
        let size = |n: &NodeRef| crate::dom::words(n).len();
        let body: usize = doc.select("body").nodes().iter().map(size).sum();
        for n in doc
            .select(&format!("[aria-hidden=true]:has({PAGE})"))
            .nodes()
        {
            if 2 * size(n) > body {
                n.remove_attr("aria-hidden");
            }
        }
    }
}

/// A `role=img` element names itself with `aria-label` and may hide all its parts from screen
/// readers, as a price written as a symbol and digits does: those parts are what a person sees, so
/// they stay. The label, an attribute, is no text. One that shows text of its own to a screen
/// reader keeps its hidden parts hidden, so the two are never both in the page.
fn unhide_labelled_images(doc: &Document) {
    for img in doc.select("[role=img][aria-label]").nodes() {
        let said = img.descendants_it().any(|n| {
            n.is_text()
                && !n.text().trim().is_empty()
                && !(n.ancestors_it(None).take_while(|a| a.id != img.id))
                    .any(|a| a.is("[aria-hidden=true]"))
        });
        if !said {
            Selection::from(*img)
                .select("[aria-hidden=true]")
                .remove_attr("aria-hidden");
        }
    }
}

/// [`Doc::hollow`], read while the pictures are still there.
fn hollow(doc: &Document) -> bool {
    let main = doc.select("main, [role=main]");
    main.exists()
        && (main.nodes().iter()).all(|n| crate::dom::words(n).is_empty())
        && !main.select("img[alt]:not([alt=''])").exists()
}

/// The article's runs of paragraphs as a page, and the longest paragraph of each.
type Runs = (String, Vec<String>);

/// The extract `html`, or what readability makes of `runs` alone when that holds all of it and
/// more. Read by itself, nothing around the runs can come with them.
fn with_runs(html: String, runs: Option<Runs>, url: &Url) -> String {
    let Some((runs, each)) = runs else {
        return html;
    };
    let had = texts(&html);
    (article(&Document::from(runs), url).map(|(all, _)| all))
        .filter(|all| {
            // Every run, too: one that readability drops would be left out unsaid.
            let kept = paragraphs(all);
            had.is_subset(&texts(all)) && each.iter().all(|p| kept.contains(p))
        })
        .unwrap_or(html)
}

/// A page of the article's runs of paragraphs, when readability would keep only some of them:
/// each is too far down wrappers of its own. They are those under sibling `div`s that lead down
/// to theirs through the very same elements, alike in name and attributes (a promo's or a
/// comment list's differ), where the extract `html` holds one of them.
fn alike_runs(doc: &Document, html: &str, pictured: &HashSet<NodeId>) -> Option<Runs> {
    let had = paragraphs(html);
    let holds = |(_, run): &(usize, NodeRef)| longest(run).is_some_and(|p| had.contains(&p));
    let found = doc.select("*").nodes().iter().find_map(|parent| {
        let mut blocks = parent.element_children();
        blocks.retain(|c| c.has_name("div"));
        if blocks.len() < 2 {
            return None;
        }
        // Each way's runs, in document order, with the block each is in.
        let mut alike: BTreeMap<u64, Vec<(usize, NodeRef)>> = BTreeMap::new();
        for (i, block) in blocks.into_iter().enumerate() {
            for (run, way) in runs(block) {
                alike.entry(way).or_default().push((i, run));
            }
        }
        // Of more than one block, one the extract holds and one it lacks: else there is
        // nothing to add. Of several such, the one with the most text, which holds the others.
        let found = (alike.into_values())
            .filter(|a| a[0].0 != a[a.len() - 1].0 && a.iter().any(holds) && !a.iter().all(holds))
            .max_by_key(|a| a.iter().map(|(_, run)| run.text().len()).sum::<usize>())?;
        let found: Vec<NodeRef> = found.into_iter().map(|(_, run)| run).collect();
        // The first parent with such runs decides: a part of them would be no whole article.
        Some(reads_on(parent, &found, pictured).then(|| {
            let page: String = found.iter().map(|run| run.html().to_string()).collect();
            let each = found.iter().filter_map(longest).collect();
            (format!("<article>{page}</article>"), each)
        }))
    });
    found.flatten()
}

/// Each element [`OUT_OF_REACH`] or more levels under `block` with paragraphs of its own, and
/// the way down to it: a hash of the name and attributes of each element from `block` to it.
/// Bare `div`s tell nothing apart, so a way with no class or `data-` attribute is none.
fn runs(block: NodeRef<'_>) -> Vec<(NodeRef<'_>, u64)> {
    let mut found = Vec::new();
    let mut level = vec![(block, DefaultHasher::new(), false)];
    for depth in 0..=2 * OUT_OF_REACH {
        let mut below = Vec::new();
        for (n, mut way, mut named) in level {
            if let Some(e) = n.element_ref() {
                e.name.local.hash(&mut way);
                for a in &e.attrs {
                    named |= a.name.local.starts_with("data-")
                        || (&*a.name.local == "class" && !a.value.trim().is_empty());
                    a.name.local.hash(&mut way);
                    a.value.hash(&mut way);
                }
            }
            if depth >= OUT_OF_REACH && named && longest(&n).is_some() {
                found.push((n, way.finish()));
            }
            if depth < 2 * OUT_OF_REACH {
                let children = n.element_children().into_iter();
                below.extend(children.map(|c| (c, way.clone(), named)));
            }
        }
        level = below;
    }
    found
}

/// The `figure`s that hold a picture.
fn pictured(doc: &Document) -> HashSet<NodeId> {
    let (mut seen, mut figures) = (HashSet::new(), HashSet::new());
    for img in doc.select("img").nodes() {
        // Up to its figure, or to where another picture's way up has been.
        let up = img.ancestors_it(None).take_while(|a| seen.insert(a.id));
        figures.extend(up.filter(|a| a.has_name("figure")).take(1).map(|a| a.id));
    }
    figures
}

/// Whether `runs` read on from one another: in document order, no text lies between the first
/// and the last outside them, but [`FURNITURE`]'s, a caption's, and in a `pictured` figure
/// what is no [`PROSE`].
fn reads_on(parent: &NodeRef, runs: &[NodeRef], pictured: &HashSet<NodeId>) -> bool {
    let furniture = Selection::from(*parent).select(FURNITURE);
    let furniture: HashSet<_> = furniture.nodes().iter().map(|n| n.id).collect();
    let ids: HashSet<_> = runs.iter().map(|run| run.id).collect();
    let mut left = ids.len();
    // Each node, and whether its text is a picture's credit or label.
    let mut stack = vec![(*parent, false)];
    while let Some((n, credit)) = stack.pop() {
        if ids.contains(&n.id) {
            left -= 1;
            if left == 0 {
                break;
            }
        } else if n.is_text() {
            if left < ids.len() && !credit && !n.text().trim().is_empty() {
                break;
            }
        } else if !furniture.contains(&n.id) && !n.has_name("figcaption") {
            let credit = pictured.contains(&n.id) || credit && !PROSE.iter().any(|p| n.has_name(p));
            stack.extend(n.children_it(true).map(|c| (c, credit)));
        }
    }
    left == 0
}

/// The text of the longest of `n`'s own paragraphs, which tells whether an extract holds it.
fn longest(n: &NodeRef) -> Option<String> {
    (n.element_children().into_iter())
        .filter(|c| c.has_name("p"))
        .map(|p| p.text().trim().to_owned())
        .filter(|text| !text.is_empty())
        .max_by_key(String::len)
}

/// The text of each paragraph in `html`.
fn paragraphs(html: &str) -> HashSet<String> {
    (Document::fragment(html).select("p").nodes().iter())
        .map(|p| p.text().trim().to_owned())
        .collect()
}

/// What an extract says, one entry a text node.
fn texts(html: &str) -> HashSet<String> {
    (Document::fragment(html).root().descendants_it())
        .filter(|n| n.is_text())
        .map(|n| n.text().trim().to_owned())
        .filter(|text| !text.is_empty())
        .collect()
}

/// The readability extract's HTML and text length, when the page reads like an article.
fn article(doc: &Document, url: &Url) -> Option<(String, usize)> {
    let r = dom_smoothie::Readability::with_document(doc.clone(), Some(url.as_str()), None).ok()?;
    if !r.is_probably_readable() {
        return None;
    }
    let mut r = r;
    let a = r.parse().ok()?;
    Some((a.content.to_string(), a.text_content.trim().chars().count()))
}

/// Links in the Markdown must work out of context, so each `href` becomes absolute; links that
/// only run script go, and so do links within the page (skip links, footnote marks), whose URL
/// would cost more than their text.
fn absolutize(doc: &Document, base: &Url, clean: &dyn Fn(&Url) -> Option<String>) {
    for a in doc.select("a[href]").nodes() {
        let href = a.attr("href").unwrap_or_default();
        if href.starts_with('#') {
            a.remove_attr("href");
            continue;
        }
        match base.join(&href) {
            Ok(u) if matches!(u.scheme(), "http" | "https" | "mailto" | "tel") => {
                a.set_attr("href", clean(&u).as_deref().unwrap_or(u.as_str()))
            }
            _ => a.remove_attr("href"),
        }
    }
}

/// A link with no text that stays is named by its `aria-label`, its picture's `alt`, its
/// `title` or the text that would go (`aria-hidden`, a button). One with none of these says
/// nothing to a reader, and stops being a link. Pictures go.
fn name_links(doc: &Document) {
    for a in doc.select("a[href]").nodes() {
        let link = Selection::from(*a);
        let named: Vec<_> = std::iter::once(*a)
            .chain(
                (link.select("[aria-label], [alt], [title]").nodes())
                    .iter()
                    .copied(),
            )
            .collect();
        let name = ["aria-label", "alt", "title"]
            .iter()
            .flat_map(|key| named.iter().filter_map(|n| n.attr(key)))
            .map(|name| crate::dom::squash(&name))
            .find(|name| !name.is_empty());
        link.select(PICTURES).remove();
        let text = crate::dom::words(a);
        // What [`FURNITURE`] takes later would leave `[](url)`.
        link.select(FURNITURE).remove();
        if !crate::dom::words(a).is_empty() {
            continue;
        }
        match name.or_else(|| Some(text).filter(|text| !text.is_empty())) {
            Some(name) => a.set_text(name),
            None => a.remove_attr("href"),
        }
    }
    doc.select(PICTURES).remove();
}

/// A link around blocks (a news card: kicker, headline, summary) becomes a link around its text:
/// Markdown has no block links, and converters write the line breaks as `&#10;`.
fn flatten_links(doc: &Document) {
    for a in doc.select("a").nodes() {
        if Selection::from(*a).select(BLOCKS).exists() {
            a.set_text(crate::dom::words(a));
        }
    }
}

const BLOCKS: &str =
    "div, p, ul, ol, li, h1, h2, h3, h4, h5, h6, section, article, figure, table, br";

fn to_markdown(html: &str) -> String {
    let md = htmd::HtmlToMarkdown::builder()
        // Padding cells to line up columns lets one wide cell pad every row.
        .options(htmd::options::Options {
            pad_table_cells: false,
            ..Default::default()
        })
        .add_handler(vec!["a"], link)
        .scripting_enabled(true)
        .build()
        .convert(html)
        .unwrap_or_default();
    tidy(&md)
}

/// A link as `[text](url "title")`, with the URL as written. htmd's own writes `\&` and `\(`,
/// valid CommonMark that an agent copies as it reads it. What CommonMark or a table would read
/// otherwise is percent-encoded, which is the same URL to a server.
fn link(handlers: &dyn Handlers, element: &Element) -> Option<HandlerResult> {
    let Some(href) = element.node.attr("href") else {
        return Some(handlers.walk_children(element.node, element.context));
    };
    let inline = Context {
        kind: ContextKind::Inline,
        ..element.context
    };
    let mut text = handlers.walk_children_content(element.node, inline);
    if !element.context.literal {
        text = text.replace(['\r', '\n'], " ");
    }
    let mut url = String::with_capacity(href.len());
    for c in href.chars() {
        match c {
            ' ' | '(' | ')' | '<' | '>' | '\\' | '|' => url += &format!("%{:02X}", u32::from(c)),
            _ => url.push(c),
        }
    }
    let title = element.node.attr("title").map_or_else(String::new, |t| {
        let t = crate::dom::squash(&t)
            .replace('\\', r"\\")
            .replace('"', "\\\"");
        format!(" \"{t}\"")
    });
    Some(format!("[{text}]({url}{title})").into())
}

/// At most one blank line in a row, and no trailing spaces.
fn tidy(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut blank = 0;
    for line in md.lines().map(str::trim_end) {
        blank = if line.is_empty() { blank + 1 } else { 0 };
        if blank >= 2 {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_owned()
}

/// The part of `text` from character `start`, at most `max` characters long, cut at a line end
/// when one is near, and where the next part starts.
pub fn window(text: &str, start: usize, max: usize) -> (&str, Option<usize>) {
    let begin = byte_at(text, start);
    let rest = &text[begin..];
    let end = byte_at(rest, max);
    if end == rest.len() {
        return (rest, None);
    }
    // Back up to a line end in the last fifth, so a part rarely stops mid-sentence.
    let cut = rest[..end]
        .rfind('\n')
        .filter(|&i| i > end - end / 5)
        .map_or(end, |i| i + 1);
    let part = &rest[..cut];
    (part, Some(start + part.chars().count()))
}

fn byte_at(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map_or(s.len(), |(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url() -> Url {
        Url::parse("https://blog.test/posts/a").unwrap()
    }

    #[test]
    fn numbers_in_neighbouring_elements_stay_apart() {
        let html = "<p><span>R$3.499,99</span><span>9% OFF</span> <span>5.0</span><b>3 reviews</b> \
                    <span>12,</span><sup>50</sup> 1<!-- -->0 <code><span>4</span><span>2</span></code></p>\
                    <div>7</div><div><span>8</span></div>";
        let md = convert(html, &url(), Extract::Page, &[]).markdown;
        assert_eq!(
            md,
            "R\\$3.499,99 9% OFF 5.0 **3 reviews** 12,50 10 `42`\n\n7\n\n8"
        );
    }

    #[test]
    fn keeps_an_article_and_drops_the_furniture() {
        let para = "Rust is a language that empowers everyone to build reliable and efficient \
                    software, with memory safety and no garbage collector. ";
        let html = format!(
            "<html><head><title>A post</title><script>var x=1</script></head><body>\
             <nav><a href='/'>Home</a> <a href='/about'>About</a></nav>\
             <article><h1>A post</h1><p>{}</p><p>{}</p><p>See <a href='../b'>the next post</a>.<a href='#fn1'>[1]</a></p></article>\
             <svg><title>Facebook icon</title></svg><div hidden>Stale session</div>\
             <p><a href='#top'>Back to top</a></p><footer>Copyright</footer></body></html>",
            para.repeat(4),
            para.repeat(4)
        );
        let doc = convert(&html, &url(), Extract::Auto, &[]);
        assert_eq!(doc.title, "A post");
        assert!(doc.markdown.contains("Rust is a language"));
        assert!(
            doc.markdown
                .contains("[the next post](https://blog.test/b)")
        );
        assert!(!doc.markdown.contains("var x"));
        assert!(!doc.markdown.contains("Copyright"));
        assert!(!doc.markdown.contains("About"));
        assert!(!doc.markdown.contains("Stale session"));
        assert!(doc.markdown.contains(r"\[1\]"), "{}", doc.markdown);
        assert!(!doc.markdown.contains("#fn1"), "{}", doc.markdown);
    }

    const WRAPPERS: [&str; 4] = ["layout", "grid", "item", "text"];

    /// A run of `n` paragraphs under `div`s with these classes, in a block of its own, as a
    /// client-rendered news page draws each part of its article.
    fn run_block(name: &str, n: usize, classes: &[&str]) -> String {
        let mut html: String = (1..=n)
            .map(|i| {
                format!(
                    "<p>{name} {i}: the ministry said on Monday that the firm, its two directors \
                     and a supplier had been charged, and would appear in court.</p>"
                )
            })
            .collect();
        for class in classes.iter().rev() {
            html = format!("<div class='{class}'>{html}</div>");
        }
        format!("<div>{html}</div>")
    }

    fn article_of(blocks: &str) -> String {
        let html = format!(
            "<html><head><title>Charges</title></head><body><main><article>\
             <div><h1>Charges</h1></div>{blocks}</article></main></body></html>"
        );
        convert(&html, &url(), Extract::Auto, &[]).markdown
    }

    #[test]
    fn an_article_in_separate_chains_of_wrappers_is_kept_whole() {
        // Further apart than readability's scores reach: it would keep one run alone.
        let blocks = ["First", "Second", "Third"].map(|name| run_block(name, 6, &WRAPPERS));
        let md = article_of(&blocks.concat());
        for part in ["First 1:", "Second 6:", "Third 6:"] {
            assert!(md.contains(part), "{part} is missing: {md}");
        }
    }

    #[test]
    fn only_blocks_like_the_articles_own_are_gathered() {
        let article = run_block("First", 6, &WRAPPERS) + &run_block("Second", 6, &WRAPPERS);
        // One class apart.
        let promo = run_block("Promo", 6, &["layout", "grid", "item", "newsletter"]);
        let md = article_of(&(article + &promo));
        assert!(md.contains("Second 6:") && !md.contains("Promo"), "{md}");
        // Nothing tells bare `div`s apart, and shallower blocks are left to readability.
        for classes in [["", "", "", ""].as_slice(), &["layout", "grid", "text"]] {
            let blocks = run_block("First", 9, classes) + &run_block("Promo", 3, classes);
            let md = article_of(&blocks);
            assert!(md.contains("First 9:") && !md.contains("Promo"), "{md}");
        }
        // Nor two chains within one block: what is gathered is under sibling blocks.
        let chain = &["grid", "item", "text"];
        let chains = run_block("First", 8, chain) + &run_block("Promo", 2, chain);
        let md = article_of(&format!("<div><div class='layout'>{chains}</div></div>"));
        assert!(md.contains("First 8:") && !md.contains("Promo"), "{md}");
    }

    #[test]
    fn an_extract_that_holds_more_than_its_run_is_kept() {
        let first = run_block("First", 6, &WRAPPERS).replacen(
            "<div class='grid'>",
            "<p>Lede: only the first block has this line, and it sits beside its run.</p>\
             <div class='grid'>",
            1,
        );
        let md = article_of(&(first + &run_block("Second", 6, &WRAPPERS)));
        assert!(md.contains("Lede:") && md.contains("First 6:"), "{md}");
    }

    #[test]
    fn an_article_in_sections_of_runs_keeps_every_run() {
        // One run clearly the largest in each section.
        let section = |s: &str| {
            let runs = run_block(&format!("{s}a"), 8, &WRAPPERS)
                + &run_block(&format!("{s}b"), 2, &WRAPPERS)
                + &run_block(&format!("{s}c"), 2, &WRAPPERS);
            format!("<div class='section'>{runs}</div>")
        };
        let md = article_of(&(section("S1") + &section("S2")));
        let at = ["S1a 8:", "S1b 2:", "S1c 2:", "S2a 8:", "S2b 2:", "S2c 2:"].map(|p| md.find(p));
        assert!(at.iter().all(Option::is_some) && at.is_sorted(), "{md}");
    }

    #[test]
    fn runs_with_text_between_them_are_left_as_readability_reads_them() {
        let around = |between: String| {
            let first = run_block("First", 6, &WRAPPERS);
            article_of(&(first + &between + &run_block("Third", 6, &WRAPPERS)))
        };
        let linked = "<p><a href='/more'>Read more about the charges, the firm and its \
                      directors in our other coverage.</a></p>";
        // Other wrappers, a shallow paragraph, a list, a headline, and a paragraph in the very
        // same wrappers that readability takes for links: gathering would skip each unsaid.
        for between in [
            run_block("Second", 6, &["layout", "grid", "item", "quote"]),
            "<div><p>Second: a short turn.</p></div>".into(),
            "<div><ul><li>Second: a listed point.</li></ul></div>".into(),
            "<div><h2>Second: what happened next</h2></div>".into(),
            "<div><figure><p>Second: a line set in a figure.</p></figure></div>".into(),
            "<div><figure><div>Second: a line loose in a figure.</div></figure></div>".into(),
            "<div><figure><img src='a.png'><p>Second: under a picture.</p></figure></div>".into(),
            run_block("Second", 0, &WRAPPERS).replacen(
                "<div class='text'>",
                &format!("<div class='text'>{linked}"),
                1,
            ),
        ] {
            let md = around(between);
            assert!(
                !(md.contains("First 1:") && md.contains("Third 1:")),
                "{md}"
            );
        }
        // A picture, its credit and caption, and furniture are not the article's text.
        for between in [
            "<div><figure><img src='a.png' alt='Office'><span>Reuters</span>\
             <figcaption><p>The firm's office.</p></figcaption></figure></div>",
            "<div><aside><p>Sign up for our newsletter.</p></aside></div>",
        ] {
            let md = around(between.into());
            assert!(md.contains("First 1:") && md.contains("Third 1:"), "{md}");
        }
    }

    #[test]
    fn of_runs_inside_runs_the_outer_ones_are_gathered() {
        // The quotes are runs of their own, with the runs' text between them.
        let quoting = |name: &str| {
            let quote = format!("<blockquote><p>{name}: we will answer it all.</p></blockquote>");
            let text = "<div class='text'>";
            run_block(name, 6, &WRAPPERS).replacen(text, &format!("{text}{quote}"), 1)
        };
        let md = article_of(&(quoting("First") + &quoting("Third")));
        assert!(md.contains("First 6:") && md.contains("Third 6:"), "{md}");
    }

    #[test]
    fn what_readability_drops_inside_a_run_does_not_stop_the_gathering() {
        let boxed = run_block("Third", 6, &WRAPPERS).replacen(
            "<div class='text'>",
            "<div class='text'><aside><p>Sign up for our newsletter.</p></aside>",
            1,
        );
        let md = article_of(&(run_block("First", 6, &WRAPPERS) + &boxed));
        assert!(md.contains("First 6:") && md.contains("Third 6:"), "{md}");
    }

    #[test]
    fn a_listing_keeps_every_item() {
        let items: String = (1..=30)
            .map(|i| format!("<li><a href='/item/{i}'>Item {i}</a> R$ {i},90</li>"))
            .collect();
        let html = format!("<html><body><nav>Menu</nav><ul>{items}</ul></body></html>");
        let doc = convert(&html, &url(), Extract::Auto, &[]);
        for i in [1, 15, 30] {
            assert!(
                doc.markdown
                    .contains(&format!("[Item {i}](https://blog.test/item/{i})")),
                "{}",
                doc.markdown
            );
        }
        assert!(!doc.markdown.contains("Menu"));
    }

    #[test]
    fn drops_what_shows_only_without_scripts() {
        let doc = convert(
            "<html><head><noscript>Ative o JavaScript</noscript></head><body><p>Texto</p></body>",
            &url(),
            Extract::Page,
            &[],
        );
        assert!(!doc.markdown.contains("JavaScript"), "{}", doc.markdown);
        assert!(doc.markdown.contains("Texto"), "{}", doc.markdown);
    }

    #[test]
    fn drops_script_links() {
        let doc = convert(
            "<body><a href='javascript:void(0)'>Click</a> text</body>",
            &url(),
            Extract::Page,
            &[],
        );
        assert_eq!(doc.markdown, "Click text");
    }

    #[test]
    fn link_urls_keep_their_query() {
        let html = r#"<p>See <a href="/s?q=dom+query&amp;ref=x_y#top">the *search*</a> and
            <a href="/wiki/Rust_(language)?a=1&amp;b=2" title="Rust">Rust</a>.</p>"#;
        let md = convert(html, &url(), Extract::Page, &[]).markdown;
        assert_eq!(
            md,
            "See [the \\*search\\*](https://blog.test/s?q=dom+query&ref=x_y#top) and \
             [Rust](https://blog.test/wiki/Rust_%28language%29?a=1&b=2 \"Rust\")."
        );
    }

    #[test]
    fn a_link_around_blocks_is_one_line() {
        let html = r#"<body><a href="/n/1"><div><ul><li>Kicker</li></ul><h2>Headline</h2>
            <p>Summary</p></div></a><table><tr><th>Name</th><th>Value</th></tr>
            <tr><td>Rust</td><td>a language with a very long description</td></tr></table></body>"#;
        let md = convert(html, &url(), Extract::Page, &[]).markdown;
        assert!(
            md.starts_with("[Kicker Headline Summary](https://blog.test/n/1)"),
            "{md}"
        );
        assert!(!md.contains("&#10;"), "{md}");
        assert!(md.contains("| Name | Value |\n| - | - |\n| Rust |"), "{md}");
    }

    /// On 2 MiB, a tokio worker's stack, as a tool call runs on: htmd and readability recurse,
    /// and an overflow aborts the process.
    #[test]
    fn deep_nesting_keeps_its_text() {
        let nestings = [
            ("<div>", "</div>"),
            ("<span><em>", "</em></span>"),
            ("<blockquote>", "</blockquote>"),
            ("<ul><li>", "</li></ul>"),
            ("<table><tr><th>h</th></tr><tr><td>", "</td></tr></table>"),
        ];
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                for (open, close) in nestings {
                    let html = format!(
                        "<body>{}deep <b>text</b>{}</body>",
                        open.repeat(2000),
                        close.repeat(2000)
                    );
                    for extract in [Extract::Auto, Extract::Page] {
                        let md = convert(&html, &url(), extract, &[]).markdown;
                        assert!(md.contains("deep"), "{open}: {md}");
                        assert!(md.contains("text"), "{open}: {md}");
                    }
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// What a reader sees as content, inside what is usually furniture.
    #[test]
    fn keeps_content_that_looks_like_furniture() {
        // A listing whose titles are each article's `header`.
        let md = convert(
            "<body><header>Blog name</header><article><header><h2><a href='/p/1'>First</a></h2>\
             </header><p>Short.</p><footer>Filed in Rust</footer></article>\
             <footer>Copyright</footer></body>",
            &url(),
            Extract::Auto,
            &[],
        )
        .markdown;
        assert_eq!(
            md,
            "## [First](https://blog.test/p/1)\n\nShort.\n\nFiled in Rust"
        );
        // ASP.NET: the whole page is one form.
        let md = convert(
            "<body><form><h1>Prices</h1><p>Shoe: 90</p><select><option>Brazil</option></select>\
             <textarea>draft</textarea><button>Buy</button></form></body>",
            &url(),
            Extract::Auto,
            &[],
        )
        .markdown;
        assert_eq!(md, "# Prices\n\nShoe: 90");
        // The app's root is marked hidden while a modal is open.
        let md = convert(
            "<body><div aria-hidden='true'><main><h1>Orders</h1><p>Order 7 shipped</p></main></div>\
             <div>Subscribe?</div><span aria-hidden='true'>icon</span></body>",
            &url(),
            Extract::Auto,
            &[],
        )
        .markdown;
        assert_eq!(md, "# Orders\n\nOrder 7 shipped\n\nSubscribe?");
    }

    #[test]
    fn a_table_keeps_its_cells() {
        let md = convert(
            "<body><table><tr><th>Type</th><th>Default</th></tr>\
             <tr><td>string | null</td><td><a href='/a|b'>x</a></td></tr></table>\
             <pre><code>|  a  |</code></pre></body>",
            &url(),
            Extract::Page,
            &[],
        )
        .markdown;
        assert_eq!(
            md,
            "| Type | Default |\n| - | - |\n| string \\| null | [x](https://blog.test/a%7Cb) |\
             \n\n```\n|  a  |\n```"
        );
        // Every row is written with as many cells as the widest one.
        let html = format!(
            "<table><tr>{}</tr>{}</table>",
            "<th>h</th>".repeat(3000),
            "<tr><td>c</td></tr>".repeat(1000)
        );
        let md = convert(&html, &url(), Extract::Page, &[]).markdown;
        assert!(md.len() < 500_000, "{}", md.len());
        assert_eq!(md.matches('h').count(), 3000);
    }

    #[test]
    fn a_table_keeps_row_headers_and_header_rows() {
        let html = "<table><thead><tr><td></td><th colspan=2>Change</th></tr>\
            <tr><th>Memory</th><th>Week</th><th>Month</th></tr></thead>\
            <tbody><tr><th scope=row>8 GB</th><td>+16%</td><td>+30%</td></tr></tbody></table>\
            <table><caption>People</caption><tr></tr><tr><th>Name</th><td>Ada</td></tr><tr><th>Born</th><td>1815</td></tr></table>";
        let md = convert(html, &url(), Extract::Page, &[]).markdown;
        assert_eq!(
            md,
            "|   | Change |   |\n| - | - | - |\n| Memory | Week | Month |\n| 8 GB | +16% | +30% |\n\n\
             People\n\n| Name | Ada |\n| - | - |\n| Born | 1815 |"
        );
    }

    #[test]
    fn a_hidden_input_or_form_in_a_row_is_not_a_cell() {
        let html = format!(
            "<table><tr><th>A</th><th>B</th></tr><tr><input type=hidden><form></form>{}\
             <td>1</td><td>2</td></tr></table>",
            "<input type=hidden>".repeat(100)
        );
        let md = convert(&html, &url(), Extract::Page, &[]).markdown;
        assert_eq!(md, "| A | B |\n| - | - |\n| 1 | 2 |");
    }

    #[test]
    fn captions_nested_in_captions_do_not_hang() {
        // htmd converted each level twice, so 40 levels took 2^40 conversions.
        let html = "<table><caption><math><th></th></math>".repeat(40) + "Prices";
        let (sent, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || sent.send(convert(&html, &url(), Extract::Page, &[]).markdown));
        let md = got.recv_timeout(std::time::Duration::from_secs(20));
        assert!(md.expect("the conversion hangs").contains("Prices"));
    }

    /// A store's price: the symbol and the digits hidden from screen readers, their label said
    /// in an attribute.
    #[test]
    fn a_labelled_image_shows_what_it_hides_from_screen_readers() {
        let md = convert(
            "<body><p><s role=img aria-label='Antes: 3299 reais'><span aria-hidden=true>R$</span>\
             <span aria-hidden=true>3.299</span></s></p>\
             <p><span role=img aria-label='2745 reais'><meta itemprop=price content=2745>\
             <span aria-hidden=true>R$</span><span aria-hidden=true>2.745</span></span></p>\
             <p><span role=img aria-label='10 reais'><span>10 reais</span>\
             <span aria-hidden=true>R$10</span></span></p>\
             <p><span role=group aria-label='Slides'><span aria-hidden=true>copy</span></span></p></body>",
            &url(),
            Extract::Page,
            &[],
        )
        .markdown;
        assert_eq!(md, "R\\$3.299\n\nR\\$2.745\n\n10 reais");
    }

    #[test]
    fn a_component_that_needs_scripts_says_so_where_it_is() {
        let doc = convert(
            "<body><main><h2>Compatibility</h2><compat-table><template shadowrootmode=open>\
             <style>p{}</style><p><noscript>Enable JavaScript to view this table.</noscript></p>\
             </template></compat-table><noscript>Ative o JavaScript</noscript></main></body>",
            &url(),
            Extract::Page,
            &[],
        );
        assert_eq!(
            doc.markdown,
            "## Compatibility\n\nEnable JavaScript to view this table."
        );
    }

    #[test]
    fn a_main_with_only_a_spinner_is_hollow() {
        let hollow = |body: &str| convert(body, &url(), Extract::Auto, &[]).hollow;
        assert!(hollow(
            "<main><div role=progressbar><svg></svg></div></main><div>Contact us</div>"
        ));
        assert!(!hollow("<main><p>No results for kettle.</p></main>"));
        assert!(!hollow(
            "<main><img src=m.png alt='Map of the store'></main>"
        ));
        assert!(!hollow("<body><p>A page with no landmarks.</p></body>"));
    }

    #[test]
    fn a_closed_modal_stays_hidden() {
        let page = |body: &str| convert(body, &url(), Extract::Page, &[]).markdown;
        assert_eq!(
            page(
                "<body><h1>Shop</h1><div role=dialog aria-hidden=true>\
                 <h1 class=modal-title>Subscribe</h1></div></body>"
            ),
            "# Shop"
        );
        // An open modal with a title of its own does not stand for the page behind it.
        assert_eq!(
            page(
                "<body><div aria-hidden=true><h1>Orders</h1><p>Order 7 has shipped.</p></div>\
                 <div role=dialog><h1>Subscribe</h1></div></body>"
            ),
            "# Orders\n\nOrder 7 has shipped.\n\n# Subscribe"
        );
        // A page with no `h1` of its own.
        assert_eq!(
            page(
                "<body><p>Shoes, socks and hats for all.</p>\
                 <div aria-hidden=true><h1>Subscribe</h1></div></body>"
            ),
            "Shoes, socks and hats for all."
        );
    }

    #[test]
    fn a_removed_table_takes_its_caption() {
        let md = convert(
            "<body><p>Shop</p><table role=navigation><caption>Menu</caption><tr><th>a</th></tr>\
             </table><table aria-hidden=true><caption>Ghost</caption></table></body>",
            &url(),
            Extract::Page,
            &[],
        )
        .markdown;
        assert_eq!(md, "Shop");
    }

    #[test]
    fn a_link_is_not_left_without_text() {
        let md = convert(
            "<body><p><a href='/a'><span aria-hidden=true>Read more</span></a></p>\
             <p><a href='/b'><button>Buy</button></a></p>\
             <p><a href='/c' aria-label='Close'><span aria-hidden=true>x</span></a></p>\
             <p><a href='/gh' title='GitHub'><i class='icon'></i></a></p></body>",
            &url(),
            Extract::Page,
            &[],
        )
        .markdown;
        assert_eq!(
            md,
            "[Read more](https://blog.test/a)\n\n[Buy](https://blog.test/b)\n\n\
             [Close](https://blog.test/c)\n\n[GitHub](https://blog.test/gh \"GitHub\")"
        );
    }

    #[test]
    fn links_resolve_against_the_base_element() {
        let md = convert(
            "<head><base href='/docs/'></head><body><a href='b'>B</a></body>",
            &url(),
            Extract::Page,
            &[],
        )
        .markdown;
        assert_eq!(md, "[B](https://blog.test/docs/b)");
    }

    #[test]
    fn a_picture_link_is_named_by_its_alt_or_label() {
        let md = convert(
            "<body><p><a href='/p/1'><img alt='Red shoe' src='s.png'></a></p>\
             <p><a href='/gh' aria-label='GitHub'><svg><title>Logo</title></svg></a></p>\
             <p><a href='/cart'><img alt='icon'>Cart</a></p>\
             <p><a href='/x'><img src='y.png'></a></p><img alt='Banner'></body>",
            &url(),
            Extract::Page,
            &[],
        )
        .markdown;
        assert_eq!(
            md,
            "[Red shoe](https://blog.test/p/1)\n\n[GitHub](https://blog.test/gh)\n\n\
             [Cart](https://blog.test/cart)"
        );
    }

    #[test]
    fn keeps_mail_and_phone_links() {
        let md = convert(
            "<body><a href='mailto:ana@blog.test'>Write</a> <a href='tel:+551140000000'>Call</a></body>",
            &url(),
            Extract::Page,
            &[],
        )
        .markdown;
        assert_eq!(
            md,
            "[Write](mailto:ana@blog.test) [Call](tel:+551140000000)"
        );
    }

    #[test]
    fn code_keeps_its_backslashes() {
        let md = convert(
            r"<body><pre><code>re = '[a](\d+\.)'</code></pre>
              <p>Or <code>x[0](\n)</code>, or <a href='tel:+55 11'>call</a>.</p></body>",
            &url(),
            Extract::Page,
            &[],
        )
        .markdown;
        assert_eq!(
            md,
            "```\nre = '[a](\\d+\\.)'\n```\n\nOr `x[0](\\n)`, or [call](tel:+55%2011)."
        );
    }

    #[test]
    fn windows_cover_the_text_once() {
        let text = "ab\ncd\néf\ngh\n".repeat(50);
        let (mut start, mut joined) = (0, String::new());
        loop {
            let (part, next) = window(&text, start, 37);
            assert!(part.chars().count() <= 37);
            joined.push_str(part);
            match next {
                Some(n) => start = n,
                None => break,
            }
        }
        assert_eq!(joined, text);
        assert_eq!(window(&text, 10_000, 5), ("", None));
    }
}
