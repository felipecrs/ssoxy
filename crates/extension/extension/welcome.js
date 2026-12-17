// The page background.js opens when the extension is first installed: what ssoxy is, whether it is
// connected to this browser, and the next step.
import { allow, connection, h, label, sites, some, statusLine } from "./sites.js";

const $ = (id) => document.getElementById(id);

// While ssoxy isn't connected, asks again every few seconds: the user is installing it in another
// window. Each ask makes the extension try to start ssoxy's host, so after two minutes this stops
// and offers "Check again", instead of starting it for as long as the page stays open.
const EVERY_MS = 3000;
const GIVE_UP_MS = 2 * 60 * 1000;
let shown = "";
async function connect(since = Date.now()) {
  const late = Date.now() - since >= GIVE_UP_MS;
  const c = connection(await chrome.runtime.sendMessage({ type: "status" }), late ? "Then check again." : "This page checks again by itself.");
  // An extension that is connected but old has nothing to wait for: no asking again, and no "checks again by itself".
  const connected = c.state === "ok" || c.state === "warn";
  const line = statusLine(connected ? { ...c, after: null } : c);
  // Only when it changed: #status is a live region, so each rewrite is read out again.
  if (line.textContent + late !== shown) {
    shown = line.textContent + late;
    $("status").replaceChildren(line, ...(late && !connected ? [h("p", {}, h("button", { onclick: () => connect() }, "Check again"))] : []));
  }
  if (!connected && !late) setTimeout(() => connect(since), EVERY_MS);
}
connect();

// Sites remembered by the browser's sync storage from another browser.
async function restore() {
  const { missing } = await sites();
  $("restore").classList.toggle("hidden", !missing.length);
  $("restore").replaceChildren(
    ...(missing.length
      ? [
          h("strong", {}, `Allow the ${missing.length === 1 ? "site" : `${missing.length} sites`} you used before`),
          h("p", { className: "muted" }, some(missing.map(label), 5)),
          h("button", { className: "primary", onclick: () => allow(missing).then(restore, restore) }, `Allow ${missing.length === 1 ? "this site" : "these sites"} again`),
        ]
      : []),
  );
}
restore();
