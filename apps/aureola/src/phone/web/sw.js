// Keeps the app's own files for when the PC can't be reached, so it still opens and says so.
// Everything else (the conversations, the live events) always comes from the PC.
const SHELL = "aureola-shell-v4";
const FILES = ["/", "/app.js", "/manifest.webmanifest", "/icon.png", "/icon-maskable.png"];

self.addEventListener("install", (event) => {
  event.waitUntil(caches.open(SHELL).then((cache) => cache.addAll(FILES)).then(() => self.skipWaiting()));
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== SHELL).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const url = new URL(event.request.url);
  if (event.request.method !== "GET" || url.pathname.startsWith("/api/")) return;
  // The PC first (the newest app), the kept copy when it can't be reached.
  event.respondWith(
    fetch(event.request)
      .then((response) => {
        const copy = response.clone();
        caches.open(SHELL).then((cache) => cache.put(event.request, copy));
        return response;
      })
      .catch(() => caches.match(event.request)),
  );
});

// Aureola's notices, sent by the PC even with the app closed: what it answered, or that it waits for you.
self.addEventListener("push", (event) => {
  let data = {};
  try { data = event.data.json(); } catch { data = { body: event.data ? event.data.text() : "" }; }
  event.waitUntil(self.registration.showNotification(data.title || "Aureola", {
    body: data.body || "",
    tag: data.tag || "aureola",
    renotify: true,
    requireInteraction: !!data.sticky,
    icon: "/icon.png",
    badge: "/icon.png",
    data: { url: data.url || "/" },
  }));
});

// Tapped: opens that conversation, in the app already open if there is one.
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const url = new URL(event.notification.data?.url || "/", self.location.origin).href;
  event.waitUntil(
    self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((windows) => {
      for (const client of windows) {
        if (client.url.startsWith(self.location.origin) && "focus" in client) {
          client.postMessage({ open: url });
          return client.focus();
        }
      }
      return self.clients.openWindow(url);
    }),
  );
});
