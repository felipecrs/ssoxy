// A stand-in for the chrome.* APIs the extension's pages use, so popup.html, options.html and
// welcome.html run in a plain browser tab (popup.rs). `window.__stub` says what the browser
// would answer: {status, tab, granted, synced, version}, and optionally `diag` (what the worker
// decided about the popup, [{text, n, agoMin}]) and `requested` (what ssoxy
// asked for: [{host, allow, count, agoMin}], in storage.session as background.js keeps it), `fastClock` (Date.now jumps
// a minute per call) and `syncFails` (storage.sync.remove rejects, as over the quota).
// permissions.request grants at once and writes the site list the way background.js does on
// onAdded, since no worker runs here.
(() => {
  const S = window.__stub;
  const event = () => {
    const fns = [];
    return { addListener: (f) => fns.push(f), fire: (...a) => fns.forEach((f) => f(...a)) };
  };
  const [added, removed, changed] = [event(), event(), event()];
  const scopeOf = (p) => p.replace(/^[^:]+:\/\//, "").replace(/\/\*$/, "");
  // Whether grant `g` covers pattern `o`: the same, or a wildcard domain above it.
  const covers = (g, o) => {
    const [a, b] = [scopeOf(g), scopeOf(o)];
    return a === "*" || a === b || (a.startsWith("*.") && (b === a.slice(2) || b.endsWith(a.slice(1))));
  };
  if (S.fastClock) {
    let now = Date.now();
    Date.now = () => (now += 60000);
  }
  window.__asked = 0;
  const granted = [...S.granted];
  const sync = Object.fromEntries(S.synced.map((p) => ["site:" + p, 1]));
  // storage.session: the sites ssoxy asked for (`want:<host>`).
  const session = {};
  for (const r of S.requested ?? []) {
    const at = Date.now() - r.agoMin * 60000;
    session["want:" + r.host] = { host: r.host, allow: r.allow, first: at, last: at, count: r.count };
  }
  // storage.session: what the worker decided about the popup (`diag:`), as [{text, n, agoMin}].
  if (S.diag) session["diag:"] = S.diag.map((d) => ({ text: d.text, n: d.n, at: Date.now() - d.agoMin * 60000 }));
  // storage.session: when the worker opened the popup by itself (`popup:`), ms ago.
  if (S.popupAgoMs !== undefined) session["popup:"] = Date.now() - S.popupAgoMs;
  window.__session = session;
  window.__granted = granted;
  window.__sync = sync;
  window.chrome = {
    runtime: {
      sendMessage: async () => (window.__asked++, S.status),
      getManifest: () => ({ version: S.version }),
      openOptionsPage: () => (window.__opened = "options"),
    },
    tabs: { query: async () => [{ url: S.tab }] },
    permissions: {
      getAll: async () => ({ origins: [...granted] }),
      contains: async ({ origins }) => origins.every((o) => granted.some((g) => covers(g, o))),
      request: async ({ origins }) => {
        for (const o of origins) if (!granted.includes(o)) granted.push(o);
        for (const o of origins) sync["site:" + o] = 1;
        added.fire({ origins });
        return true;
      },
      remove: async ({ origins }) => {
        // Only this browser's permissions: nothing writes the sync list on removal but forget().
        for (const o of origins) if (granted.includes(o)) granted.splice(granted.indexOf(o), 1);
        removed.fire({ origins });
        return true;
      },
      onAdded: added,
      onRemoved: removed,
    },
    storage: {
      sync: {
        get: async () => ({ ...sync }),
        remove: async (keys) => {
          if (S.syncFails) throw new Error("QUOTA_BYTES_PER_ITEM quota exceeded");
          for (const k of keys) delete sync[k];
          changed.fire({}, "sync");
        },
      },
      session: {
        get: async () => ({ ...session }),
        set: async (o) => Object.assign(session, structuredClone(o)),
        remove: async (keys) => [].concat(keys).forEach((k) => delete session[k]),
      },
      onChanged: changed,
    },
  };
})();
