// The options page: every site the user allowed, in this browser and in the list the browsers
// share, to allow again here or to remove everywhere.
import { NOT_SYNCED, allow, forget, h, label, sites, some } from "./sites.js";

const $ = (id) => document.getElementById(id);

const asking = (patterns) => () => allow(patterns).then(() => render(), () => render());
const dropping = (patterns) => async () => render(!(await forget(patterns)));

async function render(notSynced = false) {
  const { granted, synced, missing } = await sites();
  $("note").textContent = notSynced ? NOT_SYNCED : "";
  $("note").classList.toggle("hidden", !notSynced);
  $("restore").classList.toggle("hidden", !missing.length);
  $("restore").replaceChildren(
    ...(missing.length
      ? [
          h("strong", {}, `${missing.length} ${missing.length === 1 ? "site" : "sites"} you allowed aren't allowed in this browser`),
          h("p", { className: "muted small" }, some(missing.map(label), 5)),
          h("button", { className: "primary", onclick: asking(missing) }, `Allow ${missing.length === 1 ? "this site" : `these ${missing.length} sites`} again`),
        ]
      : []),
  );
  const all = [...new Set([...granted, ...synced])].sort();
  $("sites").replaceChildren(
    all.length
      ? h(
          "ul",
          { className: "sites" },
          all.map((p) =>
            h(
              "li",
              {},
              h("span", { className: "name" }, label(p)),
              !synced.includes(p) && h("span", { className: "muted small" }, "this browser only"),
              missing.includes(p) ? h("span", { className: "muted small" }, "not allowed here") : null,
              h("span", {}, missing.includes(p) && h("button", { className: "small", ariaLabel: `Allow ${label(p)}`, onclick: asking([p]) }, "Allow here"), " ", h("button", { className: "small", ariaLabel: `Remove ${label(p)}`, onclick: dropping([p]) }, "Remove")),
            ),
          ),
        )
      : h("p", { className: "muted" }, "None yet. Open a site, click the ssoxy icon and allow it."),
  );
}
render();
chrome.storage.onChanged.addListener((_, area) => area === "sync" && render());
chrome.permissions.onAdded.addListener(() => render());
chrome.permissions.onRemoved.addListener(() => render());
