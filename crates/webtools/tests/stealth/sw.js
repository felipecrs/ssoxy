// A service worker that answers a message with what it reads, and the headers a request of its own carried.
self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', e => e.waitUntil(clients.claim()));
self.addEventListener('fetch', e => e.respondWith(fetch(e.request)));
self.addEventListener('message', e => e.waitUntil((async () => {
  const n = navigator, headers = await (await fetch('/headers')).json();
  e.ports[0].postMessage({ ua: n.userAgent, header: headers['user-agent'], headers, platform: n.platform,
    cores: n.hardwareConcurrency, memory: n.deviceMemory ?? null, languages: n.languages.join(),
    brands: n.userAgentData?.brands.map(b => b.brand) ?? null,
    full: (await n.userAgentData?.getHighEntropyValues(['fullVersionList']))?.fullVersionList.map(b => b.brand + ' ' + b.version).join() ?? null });
})()));
