// Answers ssoxy's cookie requests over native messaging, for the sites the user allowed.
// The host (`ssoxy` started by the browser) sends {id, url}; we answer {id, cookies} or {id, error}.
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
    const reply = await answer(msg.url);
    port?.postMessage({ id: msg.id, ...reply });
  }
}

async function answer(url) {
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
  const allowed = await chrome.permissions.contains({ origins: [`${u.protocol}//${u.hostname}/*`] });
  if (!allowed) {
    return {
      error:
        `the ssoxy extension is not allowed to read cookies for ${u.hostname}. Open ` +
        `${u.origin} in the browser, click the ssoxy extension icon and allow the site.`,
    };
  }
  // partitionKey {} returns partitioned cookies too; ssoxy keeps the ones for this top-level site.
  const cookies = await chrome.cookies.getAll({ url: u.href, partitionKey: {} });
  return { cookies };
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
