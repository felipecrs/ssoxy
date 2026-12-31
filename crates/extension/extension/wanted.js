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
//                       whatever the host, since the popup lists every request, and again after the user
//                       allowed a site. The popup reads it too, to hold its buttons for a moment
//                       (docs/adr/0061-open-the-popup-for-the-allow.md).
//   front:              when the browser was last brought forward: once in POPUP_GAP. Neither a
//                       refused popup nor an allowed site removes it (docs/adr/0103).
//   diag:               the last few things `nudge` decided, as [{text, n, at}]: why the popup did or
//                       didn't open, and what the browser said. No site names or addresses. The popup
//                       shows it under "Diagnostics", for a report when it doesn't open by itself.
globalThis.ssoxyWanted = (() => {
  const WANT = "want:";
  const POPUP = "popup:";
  const FRONT = "front:";
  const DIAG = "diag:";
  // How many diagnostics are kept.
  const DIAGS = 8;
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

  // The same note as the last one is counted, not added: a poll repeats every two seconds.
  const note = async (store, text, now) => {
    const all = (await store.get(DIAG))[DIAG] ?? [];
    const last = all[all.length - 1];
    if (last?.text === text) Object.assign(last, { n: last.n + 1, at: now });
    else all.push({ text, n: 1, at: now });
    await store.set({ [DIAG]: all.slice(-DIAGS) });
  };

  let turn = Promise.resolve();
  const show = async (store, action, prompt, now, forward) => {
    const n = (await entries(store, now)).length;
    await Promise.all([
      action.setBadgeText({ text: n ? String(n) : "" }),
      action.setBadgeBackgroundColor({ color: BADGE }),
      action.setTitle({ title: n ? `ssoxy: ${n} ${n === 1 ? "site" : "sites"} asked to be allowed` : "ssoxy" }),
    ]);
    if (!n) return false;
    if (!prompt) {
      // Only a request says that ssoxy didn't ask; the alarm and a grant only refresh the badge, and
      // must not write over what the last request left.
      if (prompt === false) await note(store, "badge only: ssoxy didn't ask for the popup (dialogs off, or an older ssoxy)", now);
      return false;
    }
    const was = (await store.get(POPUP))[POPUP];
    if (typeof was === "number" && now - was < POPUP_GAP) {
      await note(store, "no popup: one opened less than five minutes ago", now);
      return false;
    }
    await store.set({ [POPUP]: now });
    // The browser opens the popup only in its active window (docs/adr/0103). The focus is taken once
    // in POPUP_GAP, whatever becomes of the popup.
    if (forward && !(now - (await store.get(FRONT))[FRONT] < POPUP_GAP)) {
      await store.set({ [FRONT]: now });
      await forward().catch(() => {});
    }
    try {
      await action.openPopup();
      await note(store, "popup opened", now);
      return true;
    } catch (e) {
      await note(store, `popup refused by the browser: ${e?.message ?? e}`, now);
      // `was` is none or older than POPUP_GAP (or this would have returned above), so it limits nothing
      // now: removing is the same as putting it back, and can't undo an `answered` that ran meanwhile.
      await store.remove(POPUP);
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
     * Shows on the icon (`action`, chrome.action) how many requests asked, and with `prompt` opens
     * the popup that lists them. Resolves to whether it opened. The badge is for every refusal; the
     * popup only when ssoxy said it may be opened (`prompt`: the user hasn't turned dialogs off),
     * at most once in POPUP_GAP, and only if the browser accepts: it refuses unless its window is
     * the one the user is in, a popup isn't open already, and the active tab has one. `prompt` is
     * true or false for a request, and left out for a refresh of the badge, which writes no note.
     * The time is written before the attempt, because the popup it opens reads it as it loads
     * (`opened`), and removed when the browser refuses, so the next poll tries again. `forward`,
     * which brings the browser to the front, runs before an attempt: ssoxy asks for it on the look
     * where it tells the user of a wait.
     */
    nudge(store, action, prompt, now = Date.now(), forward = undefined) {
      // One at a time: the time is read and then written, across awaits.
      const run = turn.then(() => show(store, action, prompt, now, forward));
      turn = run.catch(() => {});
      return run;
    },

    /** The user allowed a site: the next request may open the popup again, so a site after a site isn't left to the badge. */
    answered: (store) => store.remove(POPUP),

    /** What `nudge` decided lately, oldest first: [{text, n, at}]. */
    async diagnostics(store) {
      return (await store.get(DIAG))[DIAG] ?? [];
    },

    /** Whether this worker opened the popup within the last `ms`: its buttons are held then. */
    async opened(store, ms, now = Date.now()) {
      const at = (await store.get(POPUP))[POPUP];
      return typeof at === "number" && now - at < ms;
    },
  };
})();
