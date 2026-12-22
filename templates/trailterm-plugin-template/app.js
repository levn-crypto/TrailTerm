const HOST_ORIGINS = [
  "http://tauri.localhost",
  "https://tauri.localhost",
  "http://127.0.0.1:1420",
];
const params = new URLSearchParams(location.search);
const hash = new URLSearchParams(location.hash.replace(/^#/, ""));
const apiToken = params.get("token") || "";
const bridgeToken = hash.get("bridge") || "";
if (hash.get("theme")) document.documentElement.dataset.theme = hash.get("theme");
history.replaceState(null, "", "/");

window.addEventListener("message", (ev) => {
  if (window.parent === window || ev.source !== window.parent || !HOST_ORIGINS.includes(ev.origin)) return;
  if (ev.data && ev.data.type === "trailterm:host-state" && ev.data.theme) {
    document.documentElement.dataset.theme = ev.data.theme;
  }
});

for (const origin of HOST_ORIGINS) {
  window.parent.postMessage({ type: "trailterm:ready", bridgeToken }, origin);
}

document.getElementById("injectBtn").addEventListener("click", () => {
  const text = document.getElementById("snippet").value;
  for (const origin of HOST_ORIGINS) {
    window.parent.postMessage({ type: "trailterm:terminal.inject", bridgeToken, text }, origin);
  }
});

document.getElementById("pingBtn").addEventListener("click", async () => {
  const resp = await fetch("/api/ping", { headers: { "X-TrailTerm-Token": apiToken } });
  document.getElementById("out").textContent = JSON.stringify(await resp.json(), null, 2);
});
