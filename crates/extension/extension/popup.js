// Shows whether ssoxy is connected, and lets the user allow or remove the current tab's site.
const statusEl = document.getElementById("status");
const siteEl = document.getElementById("site");

// The names `ssoxy --browser` takes, as the user knows them.
const NAMES = { chrome: "Chrome", edge: "Edge", brave: "Brave", chromium: "Chromium" };

chrome.runtime.sendMessage("status", ({ status, browser }) => {
  statusEl.textContent =
    status !== "ready"
      ? `Not connected to ssoxy: ${status}`
      : browser
        ? `Connected to ssoxy as ${NAMES[browser] ?? browser}: --browser ${browser} picks this browser.`
        : "Connected to ssoxy.";
});

chrome.tabs.query({ active: true, currentWindow: true }, ([tab]) => {
  let url;
  try {
    url = new URL(tab?.url);
  } catch {}
  if (!url || (url.protocol !== "https:" && url.protocol !== "http:")) {
    siteEl.textContent = "Open the site you want ssoxy to use in this tab, then click here again.";
    return;
  }
  render(url.hostname);
});

// The host itself and each parent domain: a site may set its session cookie on a parent domain,
// and the browser only hands an extension the cookies of domains it may access.
function scopes(host) {
  if (/^[\d.]+$/.test(host) || host.startsWith("[")) return [host];
  const labels = host.split(".");
  return [host, ...labels.slice(1, -1).map((_, i) => `*.${labels.slice(i + 1).join(".")}`)];
}

async function render(host) {
  const buttons = [];
  for (const scope of scopes(host)) {
    const origins = [`*://${scope}/*`];
    const allowed = await chrome.permissions.contains({ origins });
    const button = document.createElement("button");
    button.textContent = `${allowed ? "Remove" : "Allow"} ${scope}`;
    // permissions.request needs the click itself, so nothing is awaited before it.
    button.onclick = () =>
      (allowed ? chrome.permissions.remove({ origins }) : chrome.permissions.request({ origins }))
        .then(() => render(host));
    buttons.push(button);
  }
  siteEl.replaceChildren(...buttons);
}
