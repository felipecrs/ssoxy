// The DevTools relay of "ssoxy actions": the ssoxy extension with the `debugger` permission
// (docs/adr/0020-extension-debugger.md). ssoxy-webtools opens a connection through the native
// host and speaks the DevTools protocol over it, as it would to the browser itself, and the
// extension answers with chrome.debugger. chrome.debugger reaches every site and every cookie, so
// the bounds are kept here, whatever the other end sends:
// - Only the tabs this extension opened for that connection, and the tabs those open.
// - A command runs only while the page it runs in is on a site the user allowed in the popup. A
//   tab's top-level navigation to any other site is stopped before it goes out, until
//   ssoxy-webtools lets the tab go (`Fetch.disable`: an action's hand-off, or a tab held for the
//   user); after that only its address can be read.
// - Only the methods actions use. Network.* and Storage.*, which read and write any site's
//   cookies, are among those refused.
// Host to extension: {cdp, open}, {cdp, msg} (a command), {cdp, close}. Extension to host:
// {cdp, opened}, {cdp, msg} (a reply or an event), {cdp, closed} (why the extension ended it).

// The tab-level methods ssoxy-webtools may send. Fetch.* is answered here (see `fetch`).
const IN_TAB = new Set([
  "Page.navigate",
  "Page.createIsolatedWorld",
  "Runtime.evaluate",
  "DOM.describeNode",
  "Input.dispatchMouseEvent",
  "Emulation.setFocusEmulationEnabled",
  "Fetch.enable",
  "Fetch.disable",
  "Fetch.continueRequest",
  "Fetch.failRequest",
]);
const CANCELED =
  'the browser\'s "started debugging this browser" bar was cancelled, so the ssoxy extension ' +
  "stopped driving the browser. Run it again to go on.";

// Open connections by id: {id, post, discover, opened: Map(targetId -> tabId)}.
const conns = new Map();
// The tabs being driven, by tab id: {conn, targetId, guarded, free, children: Map(targetId ->
// sessionId)}. `guarded`: ssoxy-webtools decides where the page may go; `free`: it let the tab go.
const driven = new Map();
// Child sessions (cross-site frames) by session id: their tab's id.
const children = new Map();
const root = (tabId) => `tab-${tabId}`;

// Handles one message from the host. `post` sends one back.
function relay(m, post) {
  const c = m.cdp;
  if (m.open) {
    if (!chrome.debugger) {
      post({ cdp: c, closed: "this ssoxy extension can't drive the browser: install ssoxy actions" });
      return;
    }
    const send = (msg) => post({ cdp: c, msg });
    conns.set(c, { id: c, post: send, end: (why) => post({ cdp: c, closed: why }), discover: false, opened: new Map() });
    post({ cdp: c, opened: true });
  } else if (m.close) {
    end(c);
  } else if (m.msg && conns.has(c)) {
    const conn = conns.get(c);
    command(conn, m.msg).then((reply) => conns.has(c) && conn.post(reply));
  }
}

// Lets go of connection `c`'s tabs, leaving them open: ssoxy-webtools closes those it wants
// closed, and the others are the user's.
function end(c) {
  conns.delete(c);
  for (const [tabId, t] of driven) {
    if (t.conn !== c) continue;
    forget(tabId);
    chrome.debugger.detach({ tabId }).catch(() => {});
  }
}

function forget(tabId) {
  driven.delete(tabId);
  for (const [s, id] of children) if (id === tabId) children.delete(s);
}

async function command(conn, { id, method, params = {}, sessionId }) {
  try {
    const result = sessionId ? await inTab(conn, sessionId, method, params) : await browser(conn, method, params);
    return { id, result: result ?? {} };
  } catch (e) {
    // chrome.debugger's errors are the protocol's own, as JSON.
    let error = { code: e.code ?? -32000, message: e.message };
    try {
      const j = JSON.parse(e.message);
      if (j.message) error = { code: j.code ?? -32000, message: j.message };
    } catch {}
    return { id, error };
  }
}

const refused = (what) => new Error(`${what} is not available through the ssoxy extension`);

async function browser(conn, method, params) {
  switch (method) {
    case "Target.setDiscoverTargets":
      conn.discover = !!params.discover;
      return {};
    case "Target.createTarget":
      return { targetId: await open(conn, params) };
    case "Target.attachToTarget":
      return { sessionId: await attachTo(conn, params.targetId) };
    case "Target.getTargetInfo":
      return { targetInfo: await info(conn, params.targetId) };
    case "Target.activateTarget": {
      const tab = await chrome.tabs.update(mine(conn, params.targetId), { active: true });
      await chrome.windows.update(tab.windowId, { focused: true });
      return {};
    }
    case "Target.closeTarget": {
      const tabId = mine(conn, params.targetId);
      forget(tabId);
      await chrome.tabs.remove(tabId);
      return { success: true };
    }
    default:
      throw refused(method);
  }
}

// A new tab for `conn`, driven from the start.
async function open(conn, { url = "about:blank", background = true, newWindow = false, browserContextId }) {
  // A private context (Target.createBrowserContext) is refused, so there is none to open in.
  if (browserContextId) throw refused("A tab in a private context");
  if (!(await allowedUrl(url))) throw notAllowed(url);
  // A background tab is hidden: it draws no frames, and a click there never lands in a browser
  // with windows. A window of its own is drawn (measured, docs/adr/0020-extension-debugger.md).
  const tab = newWindow
    ? (await chrome.windows.create({ url: "about:blank", focused: !background })).tabs[0]
    : await chrome.tabs.create({ url: "about:blank", active: !background });
  try {
    const targetId = await drive(conn, tab.id);
    if (url !== "about:blank") await chrome.debugger.sendCommand({ tabId: tab.id }, "Page.navigate", { url });
    return targetId;
  } catch (e) {
    chrome.tabs.remove(tab.id).catch(() => {});
    throw e;
  }
}

// Attaches to tab `tabId` for `conn`: its top-level requests are held to the allowed sites, and
// its cross-site frames get child sessions.
async function drive(conn, tabId) {
  await chrome.debugger.attach({ tabId }, "1.3");
  const targetId = (await chrome.debugger.getTargets()).find((t) => t.tabId === tabId)?.id;
  driven.set(tabId, { conn: conn.id, targetId, guarded: false, free: false, children: new Map() });
  const t = { tabId };
  await chrome.debugger.sendCommand(t, "Fetch.enable", {
    patterns: [{ resourceType: "Document", requestStage: "Request" }],
  });
  await chrome.debugger.sendCommand(t, "Target.setAutoAttach", {
    autoAttach: true,
    waitForDebuggerOnStart: false,
    flatten: true,
  });
  // A background tab is hidden, and a browser with windows doesn't deliver clicks there. Focus
  // emulation makes it visible to the page while the user's tab stays in front, as Playwright
  // does (measured in docs/adr/0020-extension-debugger.md).
  await chrome.debugger.sendCommand(t, "Emulation.setFocusEmulationEnabled", { enabled: true });
  return targetId;
}

// The tab of `conn` whose target is `targetId`.
function mine(conn, targetId) {
  for (const [tabId, t] of driven) if (t.conn === conn.id && t.targetId === targetId) return tabId;
  throw new Error("Not allowed");
}

async function attachTo(conn, targetId) {
  for (const [tabId, t] of driven) {
    if (t.conn !== conn.id) continue;
    if (t.targetId === targetId) return root(tabId);
    const child = t.children.get(targetId);
    if (child) return child;
  }
  // A tab one of conn's tabs opened, as a click does.
  const tabId = conn.opened.get(targetId);
  if (tabId == null) throw new Error("Not allowed");
  conn.opened.delete(targetId);
  await drive(conn, tabId);
  return root(tabId);
}

// The address and title of one of conn's tabs, or one they opened, wherever it is.
async function info(conn, targetId) {
  const known = conn.opened.has(targetId) || [...driven.values()].some((t) => t.conn === conn.id && t.targetId === targetId);
  if (!known) throw new Error("Not allowed");
  const t = (await chrome.debugger.getTargets()).find((x) => x.id === targetId);
  if (!t) throw new Error(`No target with given id found`);
  return { targetId, type: "page", url: t.url, title: t.title, attached: t.attached };
}

async function inTab(conn, sessionId, method, params) {
  const tabId = sessionId.startsWith("tab-") ? Number(sessionId.slice(4)) : children.get(sessionId);
  const t = driven.get(tabId);
  if (!t || t.conn !== conn.id) throw Object.assign(new Error("No session with given id"), { code: -32001 });
  if (!IN_TAB.has(method)) throw refused(method);
  const target = sessionId.startsWith("tab-") ? { tabId } : { tabId, sessionId };
  if (method.startsWith("Fetch.")) {
    if (target.sessionId) throw refused(`${method} in a frame`);
    return fetch_(t, tabId, method, params);
  }
  if (method === "Page.navigate") {
    // Wherever the tab is now (an error page after a blocked request, too), it may go to a site
    // the user allowed.
    if (target.sessionId || !(await allowedUrl(params.url))) throw notAllowed(params.url);
    return chrome.debugger.sendCommand(target, method, { url: params.url });
  }
  // The page the command runs in, as the browser has it: a page can't pretend to be elsewhere.
  const { frame } = (await chrome.debugger.sendCommand(target, "Page.getFrameTree")).frameTree;
  if (frame.unreachableUrl) throw new Error(`${frame.unreachableUrl} didn't load`);
  if (!(await allowedUrl(frame.url))) throw notAllowed(frame.url);
  return chrome.debugger.sendCommand(target, method, params);
}

// ssoxy-webtools' own guard (browser.rs `Tab::guard`) on top of the extension's: with
// Fetch.enable it sees each top-level request and decides; with Fetch.disable it lets the tab go.
// It can stop a request the extension would let through, never the reverse, until it lets go.
async function fetch_(t, tabId, method, params) {
  const target = { tabId };
  switch (method) {
    case "Fetch.enable":
      t.guarded = true;
      t.free = false;
      return {};
    case "Fetch.disable":
      t.guarded = false;
      t.free = true;
      return {};
    case "Fetch.continueRequest": {
      const url = t.paused?.get(params.requestId);
      t.paused?.delete(params.requestId);
      if (url && !t.free && !(await allowedUrl(url))) {
        return chrome.debugger.sendCommand(target, "Fetch.failRequest", {
          requestId: params.requestId,
          errorReason: "BlockedByClient",
        });
      }
      return chrome.debugger.sendCommand(target, method, { requestId: params.requestId });
    }
    case "Fetch.failRequest":
      t.paused?.delete(params.requestId);
      return chrome.debugger.sendCommand(target, method, params);
  }
}

// A top-level request of a driven tab, paused before it goes out.
async function paused(t, tabId, p, conn) {
  const target = { tabId };
  const go = () => chrome.debugger.sendCommand(target, "Fetch.continueRequest", { requestId: p.requestId });
  // A frame's page loads where the page sends it; its session is checked command by command.
  if (p.frameId !== t.targetId) return go().catch(() => {});
  if (t.guarded) {
    (t.paused ??= new Map()).set(p.requestId, p.request.url);
    conn.post({ method: "Fetch.requestPaused", params: p, sessionId: root(tabId) });
    return;
  }
  const ok = t.free || (await allowedUrl(p.request.url));
  const done = ok
    ? go()
    : chrome.debugger.sendCommand(target, "Fetch.failRequest", { requestId: p.requestId, errorReason: "BlockedByClient" });
  done.catch(() => {});
}

const notAllowed = (url) =>
  new Error(
    `the ssoxy extension may not drive ${hostOf(url)}: open it in the browser, click the ssoxy ` +
      "extension icon and allow the site",
  );
const hostOf = (url) => {
  try {
    return new URL(url).hostname || url;
  } catch {
    return url;
  }
};

// Whether `url` is a page of a site the user allowed, or the empty page a tab starts on.
async function allowedUrl(url) {
  if (url === "about:blank") return true;
  let u;
  try {
    u = new URL(url);
  } catch {
    return false;
  }
  if (u.protocol !== "https:" && u.protocol !== "http:") return false;
  return chrome.permissions.contains({ origins: [`${u.protocol}//${u.hostname}/*`] });
}

if (chrome.debugger) {
  chrome.debugger.onEvent.addListener((source, method, params) => {
    const t = driven.get(source.tabId);
    const conn = t && conns.get(t.conn);
    if (!conn) return;
    if (method === "Fetch.requestPaused" && !source.sessionId) {
      paused(t, source.tabId, params, conn);
      return;
    }
    if (method === "Target.attachedToTarget") {
      children.set(params.sessionId, source.tabId);
      t.children.set(params.targetInfo.targetId, params.sessionId);
    } else if (method === "Target.detachedFromTarget") {
      children.delete(params.sessionId);
      for (const [id, s] of t.children) if (s === params.sessionId) t.children.delete(id);
    }
    conn.post({ method, params, sessionId: source.sessionId ?? root(source.tabId) });
  });
  chrome.debugger.onDetach.addListener((source, reason) => {
    const t = driven.get(source.tabId);
    if (!t) return;
    forget(source.tabId);
    if (reason === "canceled_by_user") {
      // The user's kill switch: it detached every session of this extension, so end them all.
      for (const conn of [...conns.values()]) {
        conn.end(CANCELED);
        end(conn.id);
      }
      return;
    }
    const conn = conns.get(t.conn);
    conn?.post({ method: "Target.targetDestroyed", params: { targetId: t.targetId } });
  });
  // A tab that one of a connection's tabs opens, as a click with target=_blank does. The tabs
  // API's openerTabId names the active tab instead, so it can't tell (measured, Chrome 158).
  chrome.webNavigation.onCreatedNavigationTarget.addListener(async ({ sourceTabId, tabId, url }) => {
    const opener = driven.get(sourceTabId);
    const conn = opener && conns.get(opener.conn);
    if (!conn?.discover) return;
    const targetId = (await chrome.debugger.getTargets()).find((t) => t.tabId === tabId)?.id;
    if (!targetId) return;
    conn.opened.set(targetId, tabId);
    const targetInfo = { targetId, type: "page", url, openerId: opener.targetId, attached: false };
    conn.post({ method: "Target.targetCreated", params: { targetInfo } });
  });
  chrome.tabs.onUpdated.addListener(async (tabId) => {
    for (const conn of conns.values()) {
      for (const [targetId, id] of conn.opened) {
        if (id !== tabId) continue;
        const t = (await chrome.debugger.getTargets()).find((x) => x.id === targetId);
        if (t) conn.post({ method: "Target.targetInfoChanged", params: { targetInfo: { targetId, type: "page", url: t.url, attached: false } } });
      }
    }
  });
  chrome.tabs.onRemoved.addListener((tabId) => {
    for (const conn of conns.values()) for (const [targetId, id] of conn.opened) if (id === tabId) conn.opened.delete(targetId);
  });
}
