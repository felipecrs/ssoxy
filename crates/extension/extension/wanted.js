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
globalThis.ssoxyWanted = (() => {
  const WANT = "want:";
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

  return {
    WANT,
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
  };
})();
