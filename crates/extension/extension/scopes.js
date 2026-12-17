// Which sites a permission may name, for the popup, the options page and the worker: loaded as a
// classic script after suffixes.js (a worker has no `import`, and act.js is loaded the same way).
//
// A permission on a public suffix (`*.com.br`, `*.github.io`) would give ssoxy every site under it,
// never what a user means (docs/adr/0047-no-public-suffix-in-allow.md). `scopes` never offers one,
// `wide` names one, and the rest of the extension ignores a permission that is.
globalThis.ssoxyScopes = (() => {
  const LEAF = new Map([["", 1]]);
  let root;

  // suffixes.js's trie: `a(,b,c(d))` is `a`, `b.a` and `d.c.a`, each node a Map of its labels;
  // a "" label says the node is a rule itself.
  function parse(s) {
    let i = 0;
    const list = () => {
      const node = new Map();
      while (i < s.length) {
        const from = i;
        while (i < s.length && !",()".includes(s[i])) i++;
        const label = s.slice(from, i);
        node.set(label, s[i] === "(" ? (i++, list()) : LEAF);
        if (s[i] !== ",") break;
        i++;
      }
      i++; // the ")"
      return node;
    };
    return list();
  }

  /**
   * How many labels of `labels` are the public suffix, by the list's own algorithm
   * (https://github.com/publicsuffix/list/wiki/Format#algorithm): the longest rule that matches,
   * an exception rule over any other, and `1` for a name the list doesn't know.
   */
  function suffixLabels(labels) {
    root ??= parse(globalThis.ssoxySuffixes);
    let best = 1;
    let nodes = [root];
    for (let k = 0; k < labels.length && nodes.length; k++) {
      const label = labels[labels.length - 1 - k];
      const next = [];
      for (const node of nodes) {
        if (node.has(`!${label}`)) return k;
        for (const child of [node.get(label), node.get("*")]) {
          if (!child) continue;
          if (child.has("")) best = k + 1;
          next.push(child);
        }
      }
      nodes = next;
    }
    return best;
  }

  const scopeOf = (p) => p.replace(/^[^:]+:\/\//, "").replace(/\/\*$/, "");

  /**
   * Whether the permission `p` is `*.domain` for a `domain` that is a public suffix (`com.br`,
   * `github.io`) or has rules beneath it (`amazonaws.com`, `kawasaki.jp`): it covers sites of
   * many owners, never one.
   */
  const wide = (p) => {
    const scope = scopeOf(p);
    if (!scope.startsWith("*.")) return false;
    const labels = scope.slice(2).split(".");
    if (suffixLabels(labels) >= labels.length) return true;
    let node = root;
    for (let i = labels.length - 1; i >= 0 && node; i--) node = node.get(labels[i]);
    return node !== undefined && node.size > 0;
  };

  /** Whether the permission `p` covers `host`. */
  const covers = (p, host) => {
    const scope = scopeOf(p);
    return (
      p === "<all_urls>" ||
      scope === "*" ||
      scope === host ||
      (scope.startsWith("*.") && (host === scope.slice(2) || host.endsWith(scope.slice(1))))
    );
  };

  /**
   * The host itself, then each parent domain below its public suffix: a site may set its session
   * cookie on a parent domain, and the browser only hands an extension the cookies of domains it
   * may access. `sacola.example.com.br` gives itself and `*.example.com.br`, never `*.com.br`. A
   * parent with a public suffix beneath it (`amazonaws.com`) is offered as that host alone, never
   * as `*.amazonaws.com`.
   */
  function scopes(host) {
    // A trailing dot (`example.org.`) names the same host, and no pattern carries one.
    host = host.replace(/\.$/, "");
    if (/^[\d.]+$/.test(host) || host.startsWith("[")) return [host];
    const labels = host.split(".");
    const parents = [];
    for (let i = 1; i < labels.length - suffixLabels(labels); i++) {
      const parent = labels.slice(i).join(".");
      parents.push(wide(`*.${parent}`) ? parent : `*.${parent}`);
    }
    return [host, ...parents];
  }

  return { scopeOf, wide, covers, scopes, suffixLabels };
})();
