// The DevTools relay of "ssoxy actions": the ssoxy extension with the `debugger` permission
// (docs/adr/0022-extension-debugger.md). ssoxy-webtools opens a connection through the native
// host and speaks the DevTools protocol over it, as it would to the browser itself, and the
// extension answers with chrome.debugger. chrome.debugger reaches every site and every cookie, so
// the bounds are kept here, whatever the other end sends:
// - Only the tabs this extension opened for that connection, and the tabs those open.
// - A command runs only while the page it runs in is on a site the user allowed in the popup, and
//   such a page can't leave for another site: a tab's top-level request, or that of a frame on an
//   allowed site, to any other site is stopped before it goes out, service workers are bypassed so
//   every page comes from a request, and the tab's history is only ever its current page. A script
//   checks its page's origin itself, as it starts. ssoxy-webtools lets a tab go with
//   `Fetch.disable` (an action's hand-off, a tab held for the user): its next top-level request
//   goes wherever it goes, and from then on only its address can be read.
// - Only the methods actions use, with the parameters they use. Network.* and Storage.*, which
//   read and write any site's cookies, are among those refused.
// Host to extension: {cdp, open}, {cdp, msg} (a command), {cdp, close}. Extension to host:
// {cdp, opened}, {cdp, msg} (a reply or an event), {cdp, closed} (why the extension ended it).
// This file loads before background.js, which is the ssoxy extension's own, unchanged: the relay
// rides on its port to the host.

// The tab-level methods ssoxy-webtools may send, and the parameters each may pass. Fetch.* is
// answered here (see `fetch_`).
const IN_TAB = new Map([
  ["Page.navigate", ["url"]],
  ["Page.createIsolatedWorld", ["frameId", "worldName"]],
  ["Runtime.evaluate", ["expression", "contextId", "returnByValue", "awaitPromise"]],
  ["DOM.describeNode", ["objectId"]],
  ["Input.dispatchMouseEvent", ["type", "x", "y", "button", "clickCount"]],
  ["Emulation.setFocusEmulationEnabled", ["enabled"]],
  ["Fetch.enable", []],
  ["Fetch.disable", []],
  ["Fetch.continueRequest", ["requestId"]],
  ["Fetch.failRequest", ["requestId", "errorReason"]],
]);
const DOCUMENTS = { patterns: [{ resourceType: "Document", requestStage: "Request" }] };
// What a script the relay runs throws when its page isn't the one the relay checked.
const ELSEWHERE = "ssoxy: the page left";
const CANCELED =
  'the browser\'s "started debugging this browser" bar was cancelled, so the ssoxy extension ' +
  "stopped driving the browser. Run it again to go on.";

// Open connections by id: {id, post, end, discover, opened: Map(targetId -> tabId)}.
const conns = new Map();
// The tabs being driven, by tab id: {conn, targetId, ready, guarded, letGo, free, paused, running,
// worlds, frames, children: Map(targetId -> sessionId)}. `ready`: its guards are on, so commands
// may run. `guarded`: ssoxy-webtools decides where the page may go;
// `letGo`: it let the tab go, which happens at the tab's next top-level request; `free`: that
// happened. `paused`: the top-level requests passed on to ssoxy-webtools, by request id.
// `running`: the commands sent to the tab and not answered yet. `worlds`: the isolated worlds made
// through the relay, by session: the origin of the page each was made in. `frames`: the address
// of each of the tab's frames, by frame id, from the Page events.
const driven = new Map();
// Child sessions (cross-site frames) by session id: their tab's id.
const children = new Map();
const root = (tabId) => `tab-${tabId}`;

const connectNative = chrome.runtime.connectNative.bind(chrome.runtime);
chrome.runtime.connectNative = (name) => {
  const port = connectNative(name);
  // A reply can come after the port is gone.
  const post = (m) => {
    try {
      port.postMessage(m);
    } catch {}
  };
  port.onMessage.addListener((m) => m.cdp != null && relay(m, post));
  port.onDisconnect.addListener(() => {
    for (const c of [...conns.keys()]) end(c);
  });
  return port;
};

// Handles one message from the host. `post` sends one back.
function relay(m, post) {
  const c = m.cdp;
  if (m.open) {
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
// closed, and the others are the user's. Ending one twice does nothing.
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
  // with windows. A window of its own is drawn (measured, docs/adr/0022-extension-debugger.md).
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
// its cross-site frames get child sessions, whose requests are held too.
async function drive(conn, tabId) {
  await chrome.debugger.attach({ tabId }, "1.3");
  // The connection may have ended while the attach ran: nothing would let the tab go then.
  if (!conns.has(conn.id)) {
    chrome.debugger.detach({ tabId }).catch(() => {});
    throw new Error("the connection ended");
  }
  const targetId = (await chrome.debugger.getTargets()).find((t) => t.tabId === tabId)?.id;
  // In the map at once, for the events; commands wait until `ready`.
  const entry = { conn: conn.id, targetId, ready: false, guarded: false, letGo: false, free: false, paused: new Map(), running: new Set(), worlds: new Map(), frames: new Map(), children: new Map() };
  driven.set(tabId, entry);
  const t = { tabId };
  await fence(t, entry);
  // A page the tab showed before may come back from the back/forward cache without a request
  // (measured): the history is only the current page, and stays so (see domContentEventFired).
  await chrome.debugger.sendCommand(t, "Page.resetNavigationHistory");
  // Each frame waits until its own guard is on (see the attachedToTarget handler).
  await chrome.debugger.sendCommand(t, "Target.setAutoAttach", {
    autoAttach: true,
    waitForDebuggerOnStart: true,
    flatten: true,
  });
  // A background tab is hidden, and a browser with windows doesn't deliver clicks there. Focus
  // emulation makes it visible to the page while the user's tab stays in front, as Playwright
  // does (measured in docs/adr/0022-extension-debugger.md).
  await chrome.debugger.sendCommand(t, "Emulation.setFocusEmulationEnabled", { enabled: true });
  entry.ready = true;
  return targetId;
}

// Holds `target` (a tab or a frame's session) to requests the relay sees, and notes the address
// of each of its frames in `t.frames`; the Page events keep them. A service worker answers a page
// it controls without a request Fetch sees (measured): Network.setBypassServiceWorker sends it to
// the network instead, and only while Network is enabled (measured, Chrome 158).
async function fence(target, t) {
  await chrome.debugger.sendCommand(target, "Fetch.enable", DOCUMENTS);
  await chrome.debugger.sendCommand(target, "Network.enable");
  await chrome.debugger.sendCommand(target, "Network.setBypassServiceWorker", { bypass: true });
  await chrome.debugger.sendCommand(target, "Page.enable");
  const walk = (tree) => {
    t.frames.set(tree.frame.id, tree.frame.url);
    for (const child of tree.childFrames ?? []) walk(child);
  };
  walk((await chrome.debugger.sendCommand(target, "Page.getFrameTree")).frameTree);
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

// The address of one of conn's tabs, or one they opened, wherever it is.
async function info(conn, targetId) {
  const known = conn.opened.has(targetId) || [...driven.values()].some((t) => t.conn === conn.id && t.targetId === targetId);
  if (!known) throw new Error("Not allowed");
  const t = (await chrome.debugger.getTargets()).find((x) => x.id === targetId);
  if (!t) throw new Error(`No target with given id found`);
  return { targetId, type: "page", url: t.url, attached: t.attached };
}

async function inTab(conn, sessionId, method, params) {
  const tabId = sessionId.startsWith("tab-") ? Number(sessionId.slice(4)) : children.get(sessionId);
  const t = driven.get(tabId);
  if (!t?.ready || t.conn !== conn.id) throw Object.assign(new Error("No session with given id"), { code: -32001 });
  if (!IN_TAB.has(method)) throw refused(method);
  const target = sessionId.startsWith("tab-") ? { tabId } : { tabId, sessionId };
  params = Object.fromEntries(IN_TAB.get(method).filter((k) => k in params).map((k) => [k, params[k]]));
  if (method === "Page.navigate") {
    // Wherever the tab is now (an error page after a blocked request, or a site it went to after
    // ssoxy-webtools let it go), it may go to a site the user allowed.
    if (target.sessionId || !(await allowedUrl(params.url))) throw notAllowed(params.url);
    return chrome.debugger.sendCommand(target, method, params);
  }
  if (t.free) throw new Error("ssoxy let this tab go: only its address can be read");
  if (method.startsWith("Fetch.")) {
    if (target.sessionId) throw refused(`${method} in a frame`);
    return fetch_(t, tabId, method, params);
  }
  // The page the command runs in, as the browser has it: a page can't pretend to be elsewhere,
  // and one on an allowed site can't leave, so the check holds until the command runs.
  const tree = (await chrome.debugger.sendCommand(target, "Page.getFrameTree")).frameTree;
  const frame = method === "Page.createIsolatedWorld" ? find(tree, params.frameId) : tree.frame;
  if (!frame) throw new Error("No frame with given id found");
  if (frame.unreachableUrl) throw new Error(`${frame.unreachableUrl} didn't load`);
  // The empty page has the origin of whoever opened it: a cross-site frame's window.open("") gives
  // an empty page of that site, and the browser reports its securityOrigin as "://", as for a new
  // tab's (measured). Nothing runs there.
  if (frame.url === "about:blank" || !(await allowedUrl(frame.url))) throw notAllowed(frame.url);
  // A world names its own page: only one made here, in a page checked when it was made.
  const worlds = t.worlds.get(sessionId) ?? new Map();
  if (params.contextId != null && !worlds.has(params.contextId)) throw new Error("Cannot find context with specified id");
  if (method === "Runtime.evaluate") {
    // The page can change between the check and the script, without a request the guard sees: a
    // navigation to the empty page, say. So the script checks its own page first: `location` can't
    // be replaced by the page, and a page's origin never changes.
    const origin = params.contextId != null ? worlds.get(params.contextId) : new URL(frame.url).origin;
    params.expression = `if (location.origin !== ${JSON.stringify(origin)}) throw ${JSON.stringify(ELSEWHERE)};\n${params.expression}`;
  }
  // The tab may have been let go while the checks ran; nothing runs in it after that.
  if (t.free || driven.get(tabId) !== t) throw new Error("ssoxy let this tab go: only its address can be read");
  const sent = chrome.debugger.sendCommand(target, method, params);
  t.running.add(sent);
  const result = await sent.finally(() => t.running.delete(sent));
  if (result.exceptionDetails?.exception?.value === ELSEWHERE) throw new Error("ssoxy: the page left the site it was checked on");
  if (method === "Page.createIsolatedWorld") t.worlds.set(sessionId, worlds.set(result.executionContextId, new URL(frame.url).origin));
  return result;
}

// The frame with id `id` in frame tree `tree`.
function find(tree, id) {
  if (tree.frame.id === id) return tree.frame;
  for (const child of tree.childFrames ?? []) {
    const f = find(child, id);
    if (f) return f;
  }
  return null;
}

// ssoxy-webtools' own guard (browser.rs `Tab::guard`) on top of the extension's: with
// Fetch.enable it sees each top-level request and decides; with Fetch.disable it lets the tab go.
// It can stop a request the extension would let through, never the reverse, until it lets go.
async function fetch_(t, tabId, method, params) {
  const target = { tabId };
  switch (method) {
    case "Fetch.enable":
      t.guarded = true;
      t.letGo = false;
      return {};
    case "Fetch.disable":
      t.guarded = false;
      t.letGo = true;
      // The requests ssoxy-webtools held go now: the first is the hand-off.
      for (const [requestId] of t.paused) handOff(t, target, requestId);
      t.paused.clear();
      return {};
    case "Fetch.continueRequest": {
      // Only a request passed on to ssoxy-webtools: another one is the relay's to decide.
      const url = t.paused.get(params.requestId);
      if (url == null) throw notPassedOn();
      t.paused.delete(params.requestId);
      if (!(await allowedUrl(url))) {
        return chrome.debugger.sendCommand(target, "Fetch.failRequest", {
          requestId: params.requestId,
          errorReason: "BlockedByClient",
        });
      }
      return chrome.debugger.sendCommand(target, method, params);
    }
    case "Fetch.failRequest":
      if (!t.paused.delete(params.requestId)) throw notPassedOn();
      return chrome.debugger.sendCommand(target, method, params);
  }
}
const notPassedOn = () => new Error("Invalid InterceptionId: ssoxy didn't pass that request on");

// The hand-off: from here on, only the tab's address can be read. A command sent before and not
// answered yet waits in the browser and would run in the next page (measured), so the request
// fails then. ssoxy-webtools sends none while it hands off.
function handOff(t, target, requestId) {
  t.free = true;
  const [method, params] = t.running.size
    ? ["Fetch.failRequest", { requestId, errorReason: "BlockedByClient" }]
    : ["Fetch.continueRequest", { requestId }];
  return chrome.debugger.sendCommand(target, method, params);
}

// A request for a page in a driven tab or one of its frames (`source`), paused before it goes
// out.
async function paused(t, source, p, conn) {
  const target = source.sessionId ? { tabId: source.tabId, sessionId: source.sessionId } : { tabId: source.tabId };
  const go = () => chrome.debugger.sendCommand(target, "Fetch.continueRequest", { requestId: p.requestId });
  const stop = () => chrome.debugger.sendCommand(target, "Fetch.failRequest", { requestId: p.requestId, errorReason: "BlockedByClient" });
  let done;
  if (source.sessionId || p.frameId !== t.targetId) {
    // A frame loads where the page sends it, unless it is on an allowed site: commands run there,
    // so it stays on the allowed sites. Its address comes from the Page events: a command sent
    // to a frame whose request is held here wouldn't answer until the request goes (measured).
    const url = t.frames.get(p.frameId);
    const leaves =
      !t.free && url != null && url !== "about:blank" && (await allowedUrl(url)) && !(await allowedUrl(p.request.url));
    done = leaves ? stop() : go();
  } else if (t.free || t.letGo) {
    done = handOff(t, target, p.requestId);
  } else if (t.guarded) {
    t.paused.set(p.requestId, p.request.url);
    conn.post({ method: "Fetch.requestPaused", params: p, sessionId: root(source.tabId) });
    return;
  } else {
    done = (await allowedUrl(p.request.url)) ? go() : stop();
  }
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

chrome.debugger.onEvent.addListener((source, method, params) => {
  const t = driven.get(source.tabId);
  const conn = t && conns.get(t.conn);
  if (!conn) return;
  if (method === "Fetch.requestPaused") {
    paused(t, source, params, conn);
    return;
  }
  // The relay's own: ssoxy-webtools can't enable Page or Network.
  if (method.startsWith("Network.")) return;
  if (method === "Page.frameNavigated") {
    t.frames.set(params.frame.id, params.frame.url);
    return;
  }
  // The page before may come back from the back/forward cache: no history behind a driven page.
  // At frameNavigated the browser hasn't added the new page to the history yet, so the reset would
  // keep the one before (measured); by DOMContentLoaded it has.
  if (method === "Page.domContentEventFired" && !source.sessionId && !t.free) {
    chrome.debugger.sendCommand({ tabId: source.tabId }, "Page.resetNavigationHistory").catch(() => {});
    return;
  }
  if (method === "Page.frameDetached") {
    // A frame that moves to a process of its own goes on in its child session.
    if (params.reason !== "swap") t.frames.delete(params.frameId);
    return;
  }
  if (method.startsWith("Page.")) return;
  if (method === "Target.attachedToTarget" && !source.sessionId) {
    // A cross-site frame, held until its own Fetch guard is on: the tab's guard doesn't see the
    // requests of a frame in another process (measured, Chrome 158).
    const child = { tabId: source.tabId, sessionId: params.sessionId };
    const guarded = params.targetInfo.type === "iframe" ? fence(child, t) : Promise.resolve();
    guarded
      .catch(() => {})
      .then(() => chrome.debugger.sendCommand(child, "Runtime.runIfWaitingForDebugger"))
      .catch(() => {});
    children.set(params.sessionId, source.tabId);
    t.children.set(params.targetInfo.targetId, params.sessionId);
  } else if (method === "Target.targetInfoChanged" && params.targetInfo.type === "iframe" && params.targetInfo.url) {
    t.frames.set(params.targetInfo.targetId, params.targetInfo.url);
  } else if (method === "Target.detachedFromTarget") {
    children.delete(params.sessionId);
    t.worlds.delete(params.sessionId);
    for (const [id, s] of t.children) if (s === params.sessionId) t.children.delete(id);
  }
  // A tab let go may be on a site the user didn't allow: its address only, never its title.
  if (params?.targetInfo) delete params.targetInfo.title;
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
