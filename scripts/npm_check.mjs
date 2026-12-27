// Installs the npm packages the way a user does, from a registry on this
// computer, and uses rdm from there.
//
//   cargo build --release
//   node npm/build.mjs --win32-x64 target/release     (or --linux-x64)
//   node scripts/npm_check.mjs
//
// Everything happens in a temporary folder: your npm packages, rdm and its
// settings aren't touched.
import { spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
const dist = path.join(root, "npm", "dist");
const win = process.platform === "win32";
const work = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "rdm-npm-check-")));
let failures = 0;
const check = (ok, what, detail = "") => {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}${ok || !detail ? "" : `\n     ${detail}`}`);
  if (!ok) failures++;
};

// ---- a registry with just our packages ------------------------------------
const packages = {};
for (const f of fs.readdirSync(dist).filter((f) => f.endsWith(".tgz"))) {
  const data = fs.readFileSync(path.join(dist, f));
  const tar = spawnSync("tar", ["-xzOf", f, "package/package.json"], { cwd: dist, encoding: "utf8" });
  packages[JSON.parse(tar.stdout).name] = { f, data, manifest: JSON.parse(tar.stdout) };
}
const registry = http.createServer((req, res) => {
  const p = packages[decodeURIComponent(req.url.slice(1))];
  const file = Object.values(packages).find((p) => req.url === `/files/${p.f}`);
  if (file) return res.end(file.data);
  if (!p) return res.writeHead(404).end("{}");
  const { name, version } = p.manifest;
  const integrity = "sha512-" + crypto.createHash("sha512").update(p.data).digest("base64");
  res.end(
    JSON.stringify({
      name,
      "dist-tags": { latest: version },
      versions: { [version]: { ...p.manifest, dist: { integrity, tarball: `http://${req.headers.host}/files/${p.f}` } } },
    }),
  );
});
await new Promise((r) => registry.listen(0, "127.0.0.1", r));

const prefix = path.join(work, "global");
const home = path.join(work, "home");
fs.mkdirSync(home);
fs.writeFileSync(path.join(home, "prefs.json"), '{"notify":false,"updates":false}');
fs.writeFileSync(path.join(work, "npmrc"), "");
const env = {
  ...process.env,
  npm_config_registry: `http://127.0.0.1:${registry.address().port}/`,
  npm_config_prefix: prefix,
  npm_config_cache: path.join(work, "cache"),
  npm_config_userconfig: path.join(work, "npmrc"),
  npm_config_audit: "false",
  npm_config_fund: "false",
  RDM_HOME: home,
  RDM_HOST_CONFIG: path.join(work, "host.json"),
  RDM_NO_NOTIFY: "1",
};
// Not spawnSync: the registry runs in this process and has to answer.
const run = (cmd, args, opts = {}) =>
  new Promise((done) => {
    // .cmd files need the shell. Only quote what needs it: npm.cmd can't
    // find itself when it is started as "npm" in quotes.
    const quote = (a) => (/\s/.test(a) ? `"${a}"` : a);
    const p = win
      ? spawn([cmd, ...args].map(quote).join(" "), { env, shell: true, ...opts })
      : spawn(cmd, args, { env, ...opts });
    let out = "";
    p.stdout.on("data", (d) => (out += d));
    p.stderr.on("data", (d) => (out += d));
    p.on("close", (code) => done({ code, out }));
  });
const bin = (n) => (win ? path.join(prefix, `${n}.cmd`) : path.join(prefix, "bin", n));
const modules = win ? path.join(prefix, "node_modules") : path.join(prefix, "lib", "node_modules");

const server = spawn(path.join(root, "target", "release", win ? "rdm-testserver.exe" : "rdm-testserver"), ["--port", "0", "--size", "8M", "--throttle", "1M"]);
const line = await new Promise((r) => server.stdout.once("data", (d) => r(String(d))));
const url = line.match(/http\S+/)[0];
const want = line.match(/[0-9a-f]{64}/)[0];

try {
  const version = packages["rdm-cli"].manifest.version;
  let r = await run("npm", ["install", "-g", "rdm-cli"]);
  check(r.code === 0, "npm install -g rdm-cli", r.out);
  const scripts = Object.values(packages).some((p) => Object.keys(p.manifest.scripts ?? {}).length);
  check(!scripts, "  without install scripts");
  for (const n of ["rdm", "rdm-host"]) {
    r = await run(bin(n), ["--version"]);
    check(r.code === 0 && r.out.trim() === `${n} ${version}`, `  ${n} runs and has the package's version`, r.out);
  }
  const dl = path.join(work, "my downloads");
  r = await run(bin("rdm"), [url, "-o", dl, "--allow-private", "-q"]);
  const file = path.join(dl, "file");
  const sha = fs.existsSync(file) && crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
  check(r.code === 0 && sha === want, "it downloads a file correctly", r.out);
  r = await run(bin("rdm"), ["ftp://example.com/x"]);
  check(r.code === 1 && r.out.includes("error:"), "errors and exit codes come through", `${r.code} ${r.out}`);
  if (!win) {
    // Ctrl-C signals the whole process group, as a terminal does.
    const p = spawn(bin("rdm"), [url + "/paused.bin", "-o", dl, "--allow-private", "--limit", "500K"], { env, detached: true });
    p.stderr.resume();
    setTimeout(() => process.kill(-p.pid, "SIGINT"), 2500);
    const code = await new Promise((done) => p.on("close", done));
    check(code === 130 && fs.existsSync(path.join(dl, "paused.bin.part.rdm")), "Ctrl-C pauses and saves", `exit ${code}`);
  }
  // A stand-in release that is newer: this copy must point to npm.
  const news = http.createServer((q, s) => s.end(q.url.endsWith("version.txt") ? "99.0.0\n" : ""));
  await new Promise((done) => news.listen(0, "127.0.0.1", done));
  env.RDM_UPDATE_BASE = `http://127.0.0.1:${news.address().port}`;
  r = await run(bin("rdm"), ["update"]);
  check(r.code === 1 && r.out.includes("npm install -g rdm-cli@latest"), "rdm update leaves the files to npm", r.out);
  news.close();
  const ext = JSON.parse(fs.readFileSync(path.join(modules, "rdm-cli", "extension", "manifest.json")));
  const fx = JSON.parse(fs.readFileSync(path.join(modules, "rdm-cli", "extension-firefox", "manifest.json")));
  check(ext.version === version && fx.version === version && fx.browser_specific_settings, "both browser extensions are included");
  r = await run("npm", ["uninstall", "-g", "rdm-cli"]);
  check(r.code === 0 && !fs.existsSync(bin("rdm")) && !fs.existsSync(path.join(modules, "rdm-cli")), "npm uninstall removes it", r.out);
} finally {
  server.kill();
  registry.close();
  fs.rmSync(work, { recursive: true, force: true, maxRetries: 5 });
}
console.log(failures ? `${failures} FAILED` : "all npm checks passed");
process.exit(failures ? 1 : 0);
