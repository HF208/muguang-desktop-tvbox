// [mediahub catpaw runner] Load a catpaw-style CommonJS plugin (exports.start/stop)
// and keep its local HTTP server alive. The only stdout protocol line is:
//   @@CATPAW_READY@@{"port":<actual port>, "pid":<pid>}
// Everything else from the plugin is redirected to stderr / drained by Rust.
'use strict';

const path = require('node:path');
const http = require('node:http');
const fs = require('node:fs');

const READY = '@@CATPAW_READY@@';
const pluginPath = process.argv[2];
const preferred = Number(process.argv[3] || 0);

function fmt(v) {
  if (typeof v === 'string') return v;
  if (v instanceof Error) return v.stack || String(v);
  try { return JSON.stringify(v); } catch (_) { return String(v); }
}
function writeErr(s) { try { process.stderr.write(s); } catch (_) {} }
// Keep stdout clean for the ready marker.
for (const m of ['log', 'info', 'warn', 'debug']) {
  console[m] = (...parts) => writeErr(`[plugin-console] ${parts.map(fmt).join(' ')}\n`);
}
console.error = (...parts) => writeErr(`[plugin-console] ${parts.map(fmt).join(' ')}\n`);

// Some plugins listen on fixed/mirror ports besides the main one. Record them
// so we can discover the actual port even when start() returns undefined.
const listenPorts = [];
const origListen = http.Server.prototype.listen;
http.Server.prototype.listen = function (...args) {
  const a0 = args[0];
  const p = a0 && typeof a0 === 'object' ? a0.port : a0;
  if (Number.isFinite(Number(p))) listenPorts.push(Number(p));
  return origListen.apply(this, args);
};

function probe(port) {
  return new Promise((resolve) => {
    const req = http.get({ host: '127.0.0.1', port, path: '/config', timeout: 2000 }, (res) => {
      res.resume();
      res.on('end', () => resolve(res.statusCode >= 200 && res.statusCode < 500));
    });
    req.on('error', () => resolve(false));
    req.on('timeout', () => { req.destroy(); resolve(false); });
  });
}

(async () => {
  if (!pluginPath) {
    writeErr('[catpaw-runner] missing plugin path\n');
    process.exit(2);
  }
  let mod;
  try {
    mod = require(path.resolve(pluginPath));
  } catch (e) {
    writeErr(`[catpaw-runner] require failed: ${fmt(e)}\n`);
    process.exit(2);
  }
  if (!mod || typeof mod.start !== 'function') {
    writeErr('[catpaw-runner] plugin does not export start()\n');
    process.exit(2);
  }
  let ret;
  try {
    ret = await mod.start({ port: preferred || 0, host: '127.0.0.1' });
  } catch (e) {
    writeErr(`[catpaw-runner] start failed: ${fmt(e)}\n`);
    process.exit(2);
  }
  let port = 0;
  try {
    const a = ret && typeof ret.address === 'function' ? ret.address() : null;
    if (a && Number(a.port)) port = Number(a.port);
  } catch (_) {}
  if (!port) port = Number(process.env.PORT || preferred || listenPorts[0] || 0);
  if (!port) {
    writeErr(`[catpaw-runner] cannot determine listening port (listenPorts=${JSON.stringify(listenPorts)})\n`);
    process.exit(2);
  }
  // Be defensive about a port race: prefer the first listen port that answers.
  const candidates = [port, ...listenPorts.filter((p) => p !== port)];
  let reachable = false;
  for (let attempt = 0; attempt < 20 && !reachable; attempt += 1) {
    for (const p of candidates) {
      if (await probe(p)) { port = p; reachable = true; break; }
    }
    if (!reachable) await new Promise((r) => setTimeout(r, 150));
  }
  if (!reachable) {
    writeErr(`[catpaw-runner] plugin started but no local endpoint answered (ports=${JSON.stringify(candidates)})\n`);
    try { if (typeof mod.stop === 'function') await mod.stop(); } catch (_) {}
    process.exit(2);
  }
  fs.writeSync(1, `${READY}${JSON.stringify({ port, pid: process.pid })}\n`);
  // Keep alive and handle graceful termination.
  const keepAlive = setInterval(() => {}, 1 << 30);
  let stopping = false;
  async function shutdown() {
    if (stopping) return;
    stopping = true;
    clearInterval(keepAlive);
    try { if (typeof mod.stop === 'function') await mod.stop(); } catch (_) {}
    process.exit(0);
  }
  process.on('SIGTERM', shutdown);
  process.on('SIGINT', shutdown);
  process.on('uncaughtException', (e) => writeErr(`[catpaw-runner] uncaught: ${fmt(e)}\n`));
  process.on('unhandledRejection', (e) => writeErr(`[catpaw-runner] rejection: ${fmt(e)}\n`));
})().catch((e) => {
  writeErr(`[catpaw-runner] fatal: ${fmt(e)}\n`);
  process.exit(2);
});
