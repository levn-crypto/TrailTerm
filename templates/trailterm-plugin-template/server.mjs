import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PLUGIN_TOKEN = process.env.TRAILTERM_PLUGIN_TOKEN || "";
const PLUGIN_ID = process.env.TRAILTERM_PLUGIN_ID || "hello-split";
const INDEX_HTML = fs.readFileSync(path.join(__dirname, "index.html"), "utf8");
const APP_JS = fs.readFileSync(path.join(__dirname, "app.js"), "utf8");

if (!PLUGIN_TOKEN) {
  console.error("Missing TRAILTERM_PLUGIN_TOKEN");
  process.exit(1);
}

function safeEqual(a, b) {
  const ba = Buffer.from(String(a || ""), "utf8");
  const bb = Buffer.from(String(b || ""), "utf8");
  return ba.length === bb.length && crypto.timingSafeEqual(ba, bb);
}

let expectedHost = "";

const server = http.createServer((req, res) => {
  if (!expectedHost || req.headers.host !== expectedHost) {
    res.writeHead(403, { "Content-Type": "text/plain; charset=utf-8" });
    res.end("Forbidden host");
    return;
  }

  const url = new URL(req.url || "/", `http://${expectedHost}`);
  const securityHeaders = {
    "X-Content-Type-Options": "nosniff",
    "Cache-Control": "no-store",
    "Referrer-Policy": "no-referrer",
    "Content-Security-Policy":
      "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; frame-ancestors http://tauri.localhost https://tauri.localhost http://127.0.0.1:1420; base-uri 'none'; form-action 'none'",
  };

  if (req.method === "GET" && url.pathname === "/") {
    if (!safeEqual(url.searchParams.get("token"), PLUGIN_TOKEN)) {
      res.writeHead(401, { ...securityHeaders, "Content-Type": "text/plain; charset=utf-8" });
      res.end("Unauthorized");
      return;
    }
    res.writeHead(200, { ...securityHeaders, "Content-Type": "text/html; charset=utf-8" });
    res.end(INDEX_HTML);
    return;
  }

  if (req.method === "GET" && url.pathname === "/app.js") {
    res.writeHead(200, { ...securityHeaders, "Content-Type": "application/javascript; charset=utf-8" });
    res.end(APP_JS);
    return;
  }

  if (url.pathname.startsWith("/api/")) {
    const expectedOrigin = `http://${expectedHost}`;
    if (req.headers.origin && req.headers.origin.toLowerCase() !== expectedOrigin.toLowerCase()) {
      res.writeHead(403, { ...securityHeaders, "Content-Type": "application/json" });
      res.end(JSON.stringify({ error: "forbidden origin" }));
      return;
    }
    if (!safeEqual(req.headers["x-trailterm-token"], PLUGIN_TOKEN)) {
      res.writeHead(401, { ...securityHeaders, "Content-Type": "application/json" });
      res.end(JSON.stringify({ error: "unauthorized" }));
      return;
    }
    if (req.method === "GET" && url.pathname === "/api/ping") {
      res.writeHead(200, { ...securityHeaders, "Content-Type": "application/json" });
      res.end(JSON.stringify({ ok: true, pluginId: PLUGIN_ID, time: new Date().toISOString() }));
      return;
    }
  }

  res.writeHead(404, { ...securityHeaders, "Content-Type": "text/plain; charset=utf-8" });
  res.end("Not found");
});

server.listen(0, "127.0.0.1", () => {
  const addr = server.address();
  if (!addr || typeof addr === "string") process.exit(1);
  expectedHost = `127.0.0.1:${addr.port}`;
  // TrailTerm handshake contract (must be the first JSON line on stdout)
  process.stdout.write(`${JSON.stringify({ ready: true, port: addr.port, protocol: 1 })}\n`);
});

process.on("SIGTERM", () => server.close(() => process.exit(0)));
process.on("SIGINT", () => server.close(() => process.exit(0)));
