// What the popup, the options page and the welcome page share: the sites the user allowed, the
// connection to ssoxy as a user reads it, and a small helper that builds elements.

// The allowed sites are the browser's optional host permissions. background.js also keeps them in
// storage.sync as `site:<origin pattern>`, one key per site, so changes made in two browsers merge
// and a key stays tiny (sync allows 8 KB an item, 512 items and 100 KB in all:
// https://developer.chrome.com/docs/extensions/reference/api/storage#property-sync). The
// browser's own sync does not carry host permissions: its extension record has the ID, version and
// enabled state only (components/sync/protocol/extension_specifics.proto in Chromium).
export const SITE = "site:";

// The names `ssoxy --browser` takes, as the user knows them.
const NAMES = { chrome: "Chrome", edge: "Edge", brave: "Brave", chromium: "Chromium" };

export const DOCS = "https://ssoxy.felipecrs.com";

/** `grafana.example.org` -> `*://grafana.example.org/*` */
export const pattern = (scope) => `*://${scope}/*`;
const scopeOf = (p) => p.replace(/^[^:]+:\/\//, "").replace(/\/\*$/, "");
/** `*://*.example.org/*` -> `*.example.org` */
export const label = (p) => (p === "<all_urls>" || scopeOf(p) === "*" ? "All sites" : scopeOf(p));

/** Whether the pattern `p` covers `host`. */
export function covers(p, host) {
  const scope = scopeOf(p);
  return (
    p === "<all_urls>" ||
    scope === "*" ||
    scope === host ||
    (scope.startsWith("*.") && (host === scope.slice(2) || host.endsWith(scope.slice(1))))
  );
}

// The host itself and each parent domain: a site may set its session cookie on a parent domain,
// and the browser only hands an extension the cookies of domains it may access.
export function scopes(host) {
  if (/^[\d.]+$/.test(host) || host.startsWith("[")) return [host];
  const labels = host.split(".");
  return [host, ...labels.slice(1, -1).map((_, i) => `*.${labels.slice(i + 1).join(".")}`)];
}

/**
 * The sites allowed in this browser (`granted`), those the sync storage remembers (`synced`), and
 * the remembered ones this browser doesn't allow yet (`missing`). Asked of `contains`, so a site
 * under a wider allowed domain isn't missing.
 */
export async function sites() {
  const [{ origins = [] }, saved] = await Promise.all([chrome.permissions.getAll(), chrome.storage.sync.get(null)]);
  const synced = Object.keys(saved)
    .filter((k) => k.startsWith(SITE))
    .map((k) => k.slice(SITE.length))
    .sort();
  const here = await Promise.all(synced.map((p) => chrome.permissions.contains({ origins: [p] })));
  return { granted: [...origins].sort(), synced, missing: synced.filter((_, i) => !here[i]) };
}

/** Asks the browser to allow the patterns. It needs the click that calls it: call it first in the handler. */
export const allow = (patterns) => chrome.permissions.request({ origins: patterns });

/**
 * Takes the patterns out of this browser and out of the list the user's other browsers share, the
 * only place that removes from the list. Resolves to whether the list took the change: sync can
 * refuse a write (quota), and the site is gone from this browser either way.
 */
export const forget = async (patterns) =>
  (
    await Promise.all([
      chrome.permissions.remove({ origins: patterns }).catch(() => {}),
      chrome.storage.sync.remove(patterns.map((p) => SITE + p)).then(() => true, () => false),
    ])
  )[1];

export const NOT_SYNCED = "Removed here, but the sync storage refused the change, so your other browsers still list it.";

/**
 * What background.js's answer to "status" means to the user: a dot color, a title, the reason with
 * what to do (`detail`, a command to run in `command`) and how the user sees the fix (`after`).
 */
export function connection({ status, code, host, protocol, needs, browser, name }, after) {
  if (status === "ready") {
    return {
      state: "ok",
      title: "Connected",
      detail: browser
        ? [`ssoxy serves this browser as ${NAMES[browser] ?? browser}. `, h("code", {}, `--browser ${browser}`), " picks it."]
        : ["ssoxy can use this browser."],
    };
  }
  if (status === "connecting") return { state: "wait", title: "Connecting…", detail: ["Waiting for ssoxy to answer."] };
  if (code === "protocol_mismatch") return mismatch(host, protocol, needs, after);
  // The browser says so when no host is registered for this extension.
  if (/not found|forbidden/i.test(status)) {
    return {
      state: "bad",
      title: "Not connected",
      detail: ["ssoxy isn't set up for this browser. Run this:"],
      command: `ssoxy install --browser ${name ?? "<browser>"}`,
      after,
    };
  }
  const why = String(status || "ssoxy didn't answer");
  return {
    state: "bad",
    title: "Not connected",
    detail: [`${why[0].toUpperCase()}${why.slice(1).replace(/\.?$/, ".")} This extension tries again every minute.`],
  };
}

// ssoxy and this extension speak different protocols (docs/adr/0036-extension-protocol-v2.md): the
// older one updates. A host that announced no protocol, or an older one, is ssoxy to update.
function mismatch(host, protocol, needs, after) {
  const version = host?.version ? ` ${host.version}` : "";
  if (Number.isInteger(host?.protocol) && host.protocol > protocol) {
    return {
      state: "bad",
      title: "Update the extension",
      detail: [`ssoxy${version} is newer than this extension supports. Update the extension on the browser's extensions page, or install the ssoxy that matches it.`],
      after,
    };
  }
  return {
    state: "bad",
    title: "Update ssoxy",
    detail: [`ssoxy${version || ", which is too old to say its version,"} is older than this extension supports. Update ssoxy to ${needs} or later: `, h("a", { href: `${DOCS}/getting-started/install/#update-or-remove`, target: "_blank", rel: "noopener" }, "how"), "."],
    after,
  };
}

/** The connection as a status line: a dot, a title and the reason with what to do. */
export const statusLine = (c) =>
  h(
    "div",
    { className: "status" },
    h("span", { className: `dot ${c.state}`, ariaHidden: "true" }),
    h(
      "div",
      {},
      h("strong", {}, c.title),
      h("p", { className: "muted" }, ...c.detail),
      c.command && h("p", {}, h("code", {}, c.command)),
      c.after && h("p", { className: "muted small" }, c.after),
    ),
  );

/** `h("a", {href}, "text", child)`: an element with these properties and children. */
export function h(tag, props = {}, ...kids) {
  const el = Object.assign(document.createElement(tag), props);
  el.append(...kids.flat().filter((k) => k != null && k !== false && k !== ""));
  return el;
}

/** "a, b and 2 more" */
export function some(names, max = 3) {
  const shown = names.slice(0, max).join(", ");
  return names.length > max ? `${shown} and ${names.length - max} more` : shown;
}
