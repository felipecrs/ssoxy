// Answers ssoxy's requests over native messaging, for the sites the user allowed. The host
// (`ssoxy` started by the browser) sends {id, url}; we answer {id, cookies} or {id, error}. With
// `read`, ssoxy-webtools asks for the page itself: it loads in a background tab, is read, and the
// tab closes ({id, page}).
const HOST = "io.github.felipecrs.ssoxy";
const RECONNECT = "reconnect";

let port = null;
// "connecting", "ready", or why the host is not serving.
let status = "not connected";

function connect() {
  if (port) return;
  status = "connecting";
  port = chrome.runtime.connectNative(HOST);
  port.onMessage.addListener(onMessage);
  port.onDisconnect.addListener(() => {
    // Keep an error the host sent before it exited; it says more than "Native host has exited."
    if (status === "connecting" || status === "ready") {
      status = chrome.runtime.lastError?.message ?? "the ssoxy host exited";
    }
    port = null;
  });
}

async function onMessage(msg) {
  if (msg.ready) {
    status = "ready";
  } else if (msg.error) {
    status = msg.error;
  } else if (typeof msg.id === "number") {
    const reply = msg.read ? await readPage(msg.url, msg.read) : await answer(msg.url);
    port?.postMessage({ id: msg.id, ...reply });
  }
}

// The URL, if it is an http(s) URL of a site the user allowed; else {error}.
async function allowed(url, what) {
  let u;
  try {
    u = new URL(url);
  } catch {
    return { error: `not a URL: ${url}` };
  }
  if (u.protocol !== "https:" && u.protocol !== "http:") {
    return { error: `not an http or https URL: ${url}` };
  }
  // chrome.cookies would quietly return nothing for a site without access; say why instead.
  const ok = await chrome.permissions.contains({ origins: [`${u.protocol}//${u.hostname}/*`] });
  if (!ok) {
    return {
      error:
        `the ssoxy extension is not allowed to read ${what} for ${u.hostname}. Open ` +
        `${u.origin} in the browser, click the ssoxy extension icon and allow the site.`,
    };
  }
  return { url: u };
}

async function answer(url) {
  const { url: u, error } = await allowed(url, "cookies");
  if (error) return { error };
  // partitionKey {} returns partitioned cookies too; ssoxy keeps the ones for this top-level site.
  const cookies = await chrome.cookies.getAll({ url: u.href, partitionKey: {} });
  return { cookies };
}

// How long a page may take to show its content, as ssoxy-webtools waits in its own browser.
const LOAD_MS = 25000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const run = (tabId, func, args = [], world = "ISOLATED") =>
  chrome.scripting
    .executeScript({ target: { tabId }, func, args, world })
    .then(([r]) => r?.result);

// Loads `url` in a background tab, waits as `read` says ({ready, scroll, state, linked}), reads
// it, and closes the tab. Read-only: nothing on the page is clicked or typed into.
async function readPage(url, read) {
  const { url: u, error } = await allowed(url, "pages");
  if (error) return { error };
  const tab = await chrome.tabs.create({ url: u.href, active: false });
  try {
    await settle(tab.id, read.ready ?? null);
    for (let i = 0; i < (read.scroll ?? 0); i++) {
      await run(tab.id, () => window.scrollBy(0, innerHeight * 2));
      await sleep(600);
    }
    const page = await run(tab.id, snapshot, [read.linked ?? null]);
    // A page's own state is in its JavaScript, which only the page's world sees.
    if (read.state) page.state = await run(tab.id, pathValue, [read.state], "MAIN");
    return { page };
  } catch (e) {
    // The tab went to a site the user didn't allow, such as a sign-in page elsewhere.
    return { error: `could not read ${u.hostname} in a background tab: ${e.message}` };
  } finally {
    chrome.tabs.remove(tab.id).catch(() => {});
  }
}

// Waits until `ready` matches, or the loaded page's text stops changing, as ssoxy-webtools does.
async function settle(tabId, ready) {
  const deadline = Date.now() + LOAD_MS;
  let last = null;
  let stable = 0;
  while (Date.now() < deadline) {
    await sleep(400);
    let p;
    try {
      p = await run(tabId, probe, [ready]);
    } catch {
      continue; // a navigation in flight
    }
    if (!p || p.ready || !p.html) return;
    stable = p.len > 0 && p.len === last ? stable + 1 : 0;
    last = p.len;
    if (stable >= (p.complete ? (ready ? 8 : 1) : 8)) return;
  }
}

function probe(ready) {
  return {
    complete: document.readyState === "complete",
    len: document.body?.innerText.length ?? 0,
    ready: !!ready && !!document.querySelector(ready),
    html: document.contentType.includes("html"),
  };
}

async function snapshot(linked) {
  let text = null;
  const l = linked && document.querySelector(linked);
  if (l?.href) {
    try {
      const r = await fetch(l.href);
      if (r.ok) text = await r.text();
    } catch {}
  }
  return {
    url: location.href,
    title: document.title,
    html: document.documentElement.outerHTML,
    status: performance.getEntriesByType("navigation")[0]?.responseStatus ?? 0,
    type: document.contentType,
    linked: text,
  };
}

// The value at a plain path such as `window.__NEXT_DATA__.props.items[0]`, never code.
function pathValue(path) {
  try {
    let v = window;
    for (const k of path.replace(/^window\.?/, "").match(/[^.[\]]+/g) ?? []) v = v?.[k];
    return v === undefined ? null : JSON.parse(JSON.stringify(v));
  } catch {
    return null;
  }
}

// The listeners make the browser start this service worker when the profile opens.
chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
chrome.alarms.onAlarm.addListener((alarm) => alarm.name === RECONNECT && connect());
// Try to connect each minute; connect() does nothing while connected. The host may be installed or
// repaired later, another profile that holds the endpoint may close, or the browser may stop this
// worker. Unlike a timer, an alarm also wakes a stopped worker.
chrome.alarms.create(RECONNECT, { periodInMinutes: 1 });
chrome.runtime.onMessage.addListener((msg, _sender, reply) => {
  if (msg !== "status") return;
  connect();
  // A missing host only shows up as a disconnect a moment later.
  setTimeout(() => reply({ status }), 500);
  return true;
});
connect();
