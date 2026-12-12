// The sites ssoxy asked for and the extension refused ("Requested by ssoxy" in the popup,
// docs/adr/0049-wait-for-the-allow.md). A classic script the worker and the popup both load, after
// scopes.js; every function takes the storage area to use, so a test runs the real code on a plain
// object.
//
// The list lives in storage.session: it stays in memory and never reaches the disk or the sync list,
// the browser clears it when it restarts (a request can't outlive the wait that made it: ssoxy
// gives up after five minutes), and a worker that stops keeps it. A host name is all that is kept,
// never a path.
//
//   want:<host>         {host, allow, first, last, count}: the host ssoxy asked for, the pattern the
//                       popup offers for it (the host, or a parent domain), when it was first and
//                       last asked, and how many separate requests that was.
//   popup:              when this worker last opened the popup by itself (`nudge`): once in POPUP_GAP,
//                       whatever the host, since the popup lists every request. The popup reads it
//                       too, to hold its buttons for a moment (docs/adr/0060-open-the-popup-for-the-allow.md).
globalThis.ssoxyWanted = (() => {
  const WANT = "want:";
  const POPUP = "popup:";
  // The popup opens by itself at most once in this long: ssoxy waits five minutes for a click, so
  // each wait gets one, and whatever asks in between is on the icon's badge and in the list.
  const POPUP_GAP = 5 * 60 * 1000;
  // The badge's colour: the amber of the popup's "warn" (`--warn` in ssoxy.css).
  const BADGE = "#9a6700";
  // A request is forgotten after a day.
  const DAY = 24 * 60 * 60 * 1000;
  // `ssoxy web` asks again every couple of seconds while it waits: asks closer than this are one
  // request, so the count is requests and not polls.
  const GAP = 10 * 1000;
  // The most hosts listed. Any program that can run ssoxy can add one, so the list is short and
  // the oldest goes first.
  const MAX = 20;
  // The longest host name (DNS's limit): a longer one is not a host, and is not kept.
  const LONGEST = 253;
  const entries = async (store, now) => {
    const all = await store.get(null);
    const live = [];
    const stale = [];
    for (const [k, v] of Object.entries(all)) {
      if (!k.startsWith(WANT)) continue;
      // A value this code didn't write is dropped, as is one past its day.
      if (typeof v?.host !== "string" || typeof v.allow !== "string" || !(now - v.last < DAY)) stale.push(k);
      else live.push(v);
    }
    if (stale.length) await store.remove(stale);
    return live.sort((a, b) => b.last - a.last);
  };

  let turn = Promise.resolve();
  const show = async (store, action, prompt, now) => {
    const n = (await entries(store, now)).length;
    await Promise.all([
      action.setBadgeText({ text: n ? String(n) : "" }),
      action.setBadgeBackgroundColor({ color: BADGE }),
      action.setTitle({ title: n ? `ssoxy: ${n} ${n === 1 ? "site is" : "sites are"} waiting for your Allow` : "ssoxy" }),
    ]);
    if (!prompt || !n) return false;
    const was = (await store.get(POPUP))[POPUP];
    if (typeof was === "number" && now - was < POPUP_GAP) return false;
    await store.set({ [POPUP]: now });
    try {
      await action.openPopup();
      return true;
    } catch {
      await (was === undefined ? store.remove(POPUP) : store.set({ [POPUP]: was }));
      return false;
    }
  };

  return {
    WANT,
    POPUP,
    POPUP_GAP,
    DAY,
    GAP,
    MAX,

    /** The requests still open, newest first. */
    list: (store, now = Date.now()) => entries(store, now),

    /** Notes that ssoxy asked for `host`, which `allow` (a host or `*.domain`) would let in. */
    async ask(store, host, allow, now = Date.now()) {
      if (host.length > LONGEST || allow.length > LONGEST) return;
      const all = await entries(store, now);
      const had = all.find((e) => e.host === host);
      const entry = {
        host,
        allow,
        first: had?.first ?? now,
        last: now,
        count: had && now - had.last < GAP ? had.count : (had?.count ?? 0) + 1,
      };
      // Room for the new one: the least recently asked goes.
      const out = had ? [] : all.slice(MAX - 1).map((e) => WANT + e.host);
      if (out.length) await store.remove(out);
      await store.set({ [WANT + host]: entry });
    },

    /** Drops the requests that the allowed `patterns` (`*://host/*`) now cover. */
    async granted(store, patterns, covers, now = Date.now()) {
      const done = (await entries(store, now)).filter((e) => patterns.some((p) => covers(p, e.host)));
      if (done.length) await store.remove(done.map((e) => WANT + e.host));
    },

    /**
     * Shows on the icon (`action`, chrome.action) how many requests wait, and with `prompt` opens
     * the popup that lists them. Resolves to whether it opened. The badge is for every refusal; the
     * popup only when ssoxy said it may be opened (`prompt`: the user hasn't turned dialogs off),
     * at most once in POPUP_GAP, and only if the browser accepts: it refuses unless its window is
     * the one the user is in, a popup isn't open already, and the active tab has one. The time is
     * written before the attempt, so a request that comes while it is made doesn't make another,
     * and put back when the browser refuses, so the next poll tries again.
     */
    nudge(store, action, prompt, now = Date.now()) {
      // One at a time: the time is read and then written, across awaits.
      const run = turn.then(() => show(store, action, prompt, now));
      turn = run.catch(() => {});
      return run;
    },

    /** Whether this worker opened the popup within the last `ms`: its buttons are held then. */
    async opened(store, ms, now = Date.now()) {
      const at = (await store.get(POPUP))[POPUP];
      return typeof at === "number" && now - at < ms;
    },
  };
})();
