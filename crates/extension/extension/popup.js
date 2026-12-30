// The popup: whether ssoxy is connected, the current tab's site (allow or remove it), and the
// sites allowed so far. Everything is local: the popup makes no network request.
import { NOT_SYNCED, allow, connection, covers, forget, h, label, pattern, requested, scopes, sites, some, statusLine, tooWide, wide } from "./sites.js";

const $ = (id) => document.getElementById(id);

chrome.runtime.sendMessage({ type: "status" }).then((reply) => $("status").replaceChildren(statusLine(connection(reply, "Then click the ssoxy icon again."))));

$("options").onclick = (e) => {
  e.preventDefault();
  chrome.runtime.openOptionsPage();
};
const { version } = chrome.runtime.getManifest();
$("version").append(
  "Extension ",
  version === "0.0.1" ? `v${version}` : h("a", { href: `https://github.com/felipecrs/ssoxy/releases/tag/v${version}`, target: "_blank", rel: "noopener" }, `v${version}`),
);

let host = null;
chrome.tabs.query({ active: true, currentWindow: true }).then(([tab]) => {
  try {
    const url = new URL(tab?.url);
    // A trailing dot (`example.com.`) is the same host, and the browser grants the pattern without it.
    if (url.protocol === "https:" || url.protocol === "http:") host = url.hostname.replace(/\.$/, "");
  } catch {}
  render();
});

// ssoxy may have opened this popup by itself (background.js), perhaps as the user types: nothing in
// it takes a click or a key for a moment then, so a key pressed as the popup appears can't click an
// Allow. The browser still asks once more before it allows anything. The page starts `inert` (see
// popup.html), so nothing depends on how soon this is known; a popup the user opened is let go at once.
const HOLD_MS = 700;
const ALL_MAX = 5;
globalThis.ssoxyWanted
  .opened(chrome.storage.session, 3000)
  .catch(() => false)
  .then((by) => new Promise((done) => setTimeout(done, by ? HOLD_MS : 0)))
  .then(() => (document.body.inert = false));

// What the worker decided about the badge and the popup, for a report when the popup doesn't open
// by itself: no site names, only why and what the browser said.
globalThis.ssoxyWanted
  .diagnostics(chrome.storage.session)
  .then((notes) => {
    $("diag").classList.toggle("hidden", !notes.length);
    $("diag-text").textContent = notes
      .map((d) => `${new Date(d.at).toTimeString().slice(0, 8)} ${d.text}${d.n > 1 ? ` (x${d.n})` : ""}`)
      .join("\n");
  })
  .catch(() => {});

// Asks for `patterns` first thing, as the browser wants the click itself, then draws again. The
// popup may close for the browser's prompt: background.js records the new sites either way.
const asking = (patterns) => () => allow(patterns).then(() => render(), () => render());
// A removal the sync list refused is said once, under the connection.
const dropping = (patterns) => async () => render(!(await forget(patterns)));

// "3 min ago", "just now": when ssoxy last asked.
const ago = (at) => {
  const min = Math.floor((Date.now() - at) / 60000);
  return min < 1 ? "just now" : min < 60 ? `${min} min ago` : `${Math.floor(min / 60)} h ago`;
};

// The sites ssoxy asked for and the extension refused, newest first: one click allows each, with
// the click's own gesture, which the browser wants. The list is shown only when it has something.
function wantedBy(list) {
  const everything = [...new Set(list.map((e) => pattern(e.allow)))];
  $("requested").classList.toggle("hidden", !list.length);
  $("requested").replaceChildren(
    ...(list.length
      ? [
          h("h2", {}, "Requested by ssoxy"),
          h("p", { className: "muted small" }, "Allow only the sites you expect ssoxy to read with your session."),
          h(
            "ul",
            { className: "sites" },
            list.map((e) =>
              h(
                "li",
                {},
                h(
                  "span",
                  { className: "name" },
                  e.host,
                  h("br"),
                  h("span", { className: "muted small" }, `${e.count === 1 ? "asked once" : `asked ${e.count} times`}, ${ago(e.last)}`),
                  // The button allows the parent domain, which the name alone doesn't say.
                  e.allow !== e.host && [h("br"), h("span", { className: "muted small" }, `Allows ${e.allow}`)],
                ),
                h("button", { className: "small primary", ariaLabel: `Allow ${e.allow}`, onclick: asking([pattern(e.allow)]) }, "Allow"),
              ),
            ),
          ),
          // A few sites, one click and one prompt of the browser: the patterns the rows show, never a
          // wider one. Not the primary button, and not for more than ALL_MAX: any process that runs ssoxy
          // can add rows, and a flood of them is not to be swept in with one click (docs/adr/0061).
          ...(everything.length > 1 && everything.length <= ALL_MAX
            ? [h("button", { className: "wide", onclick: asking(everything) }, `Allow all ${everything.length} sites`)]
            : []),
        ]
      : []),
  );
}

// The patterns the last draw listed, so that a redraw fades in only what is new since.
let drawn;

async function render(notSynced = false) {
  const [st, list] = await Promise.all([sites(), requested().catch(() => [])]);
  const before = drawn;
  drawn = st.granted;
  wantedBy(list);
  $("note").textContent = notSynced ? NOT_SYNCED : "";
  $("note").classList.toggle("hidden", !notSynced);
  const missing = st.missing;
  $("restore").classList.toggle("hidden", !missing.length);
  $("restore").replaceChildren(
    ...(missing.length
      ? [
          h("strong", {}, `${missing.length} ${missing.length === 1 ? "site" : "sites"} you allowed aren't allowed in this browser`),
          h("p", { className: "muted small" }, some(missing.map(label))),
          h("button", { className: "primary wide", onclick: asking(missing) }, `Allow ${missing.length === 1 ? "this site" : `these ${missing.length} sites`} again`),
        ]
      : []),
  );
  $("site").replaceChildren(...(host ? thisSite(st, before) : [h("p", { className: "muted" }, "Open the site you want ssoxy to use, then click the ssoxy icon again.")]));
  $("sites").replaceChildren(
    st.granted.length
      ? h(
          "ul",
          { className: "sites" },
          st.granted.map((p) =>
            h("li", { className: before && !before.includes(p) ? "new" : "" }, h("span", { className: "name" }, label(p), " ", tooWide(p)), h("button", { className: "small", ariaLabel: `Remove ${label(p)}`, onclick: dropping([p]) }, "Remove")),
          ),
        )
      : h("p", { className: "muted" }, "None yet."),
  );
}

// The current site: one clear button to allow it, the parent domains as other choices.
function thisSite({ granted }, before) {
  const lets = (p) => covers(p, host) && !wide(p);
  const through = granted.filter(lets);
  const parents = scopes(host).slice(1);
  const changed = before && before.some(lets) !== through.length > 0;
  const state = h("span", { className: changed ? "muted new" : "muted" }, through.length ? "✓ Allowed" : "Not allowed");
  const body = through.length
    ? [
        ...through.map((p) => h("button", { className: "wide", onclick: dropping([p]) }, `Remove ${label(p)}`)),
        // A session cookie on the parent domain needs the parent allowed too.
        ...(through.some((p) => label(p).startsWith("*.") || label(p) === "All sites")
          ? []
          : parents.map((s) => h("button", { className: "wide", onclick: asking([pattern(s)]) }, `Also allow ${s}`))),
      ]
    : [
        h("button", { className: "primary wide", onclick: asking([pattern(host)]) }, `Allow ${host}`),
        ...parents.map((s) => h("button", { className: "wide", onclick: asking([pattern(s)]) }, `Allow ${s} instead`)),
        parents.length > 0 && h("p", { className: "muted small" }, "Pick the parent domain if the site keeps its session cookie there."),
      ];
  return [
    h("h2", {}, "This site"),
    h("div", { className: "card" }, h("div", { className: "row" }, h("strong", {}, host), state), ...body),
  ];
}
