// The page background.js opens when the extension is first installed: what ssoxy is, whether it is
// connected to this browser, and the next step.
import { allow, connection, h, label, sites, some, statusLine } from "./sites.js";

const $ = (id) => document.getElementById(id);

// Asks again every few seconds: the user is installing ssoxy in another window, and the extension
// reconnects within a minute of the fix (or when asked, as here).
async function connect() {
  const c = connection(await chrome.runtime.sendMessage("status"), "This page checks again by itself.");
  $("status").replaceChildren(statusLine(c));
  if (c.state !== "ok") setTimeout(connect, 3000);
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
