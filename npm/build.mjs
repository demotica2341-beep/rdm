// Makes the npm packages: rdm-cli, and one per platform with the programs.
//
//   node npm/build.mjs --win32-x64 DIR --linux-x64 DIR [--out DIR]
//
// Each DIR holds that platform's rdm and rdm-host. Leaving a platform out
// makes packages to try on this computer; a release needs both. Writes the
// .tgz files, ready for `npm publish FILE`, to npm/dist. Run it on Linux for
// a release: Windows can't mark the Linux programs as executable.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.join(here, "..");
const { values } = parseArgs({
  options: { "win32-x64": { type: "string" }, "linux-x64": { type: "string" }, out: { type: "string" } },
});
const out = path.resolve(values.out ?? path.join(here, "dist"));
const version = fs.readFileSync(path.join(root, "Cargo.toml"), "utf8").match(/^version = "(.+)"/m)[1];
const main = JSON.parse(fs.readFileSync(path.join(here, "rdm-cli", "package.json"), "utf8"));
const LICENSES = ["LICENSE-MIT", "LICENSE-APACHE"];

fs.rmSync(out, { recursive: true, force: true });
fs.mkdirSync(out, { recursive: true });

function pack(dir, manifest) {
  for (const f of LICENSES) fs.copyFileSync(path.join(root, f), path.join(dir, f));
  fs.writeFileSync(path.join(dir, "package.json"), JSON.stringify(manifest, null, 2) + "\n");
  // Through the shell, because npm is a .cmd file on Windows.
  const name = execFileSync("npm pack --silent", { cwd: dir, shell: true, encoding: "utf8" }).trim();
  fs.renameSync(path.join(dir, name), path.join(out, name));
  fs.rmSync(dir, { recursive: true });
  console.log(path.join(out, name));
}

const optionalDependencies = {};
for (const [os, cpu] of [["win32", "x64"], ["linux", "x64"]]) {
  const from = values[`${os}-${cpu}`];
  if (!from) continue;
  const name = `${main.name}-${os}-${cpu}`;
  const dir = path.join(out, name);
  fs.mkdirSync(dir);
  const programs = ["rdm", "rdm-host"].map((p) => (os === "win32" ? `${p}.exe` : p));
  for (const p of programs) {
    fs.copyFileSync(path.join(from, p), path.join(dir, p));
    fs.chmodSync(path.join(dir, p), 0o755);
  }
  fs.writeFileSync(
    path.join(dir, "README.md"),
    `# ${name}\n\nThe ${os} ${cpu} programs of [rdm-cli](https://www.npmjs.com/package/rdm-cli). Install that one.\n`,
  );
  const { homepage, bugs, repository, license } = main;
  pack(dir, {
    name,
    version,
    description: `The ${os} ${cpu} programs of rdm-cli`,
    homepage,
    bugs,
    repository: { ...repository, directory: "npm" },
    license,
    os: [os],
    cpu: [cpu],
    ...(os === "linux" ? { libc: ["glibc"] } : {}),
    files: [...programs, ...LICENSES],
    preferUnplugged: true,
  });
  optionalDependencies[name] = version;
}
if (!Object.keys(optionalDependencies).length) throw new Error("give at least one platform's programs");

const dir = path.join(out, main.name);
fs.cpSync(path.join(here, main.name), dir, { recursive: true });
for (const f of ["extension", "extension-firefox"]) fs.cpSync(path.join(root, "extension"), path.join(dir, f), { recursive: true });
fs.rmSync(path.join(dir, "extension", "manifest.firefox.json"));
fs.renameSync(path.join(dir, "extension-firefox", "manifest.firefox.json"), path.join(dir, "extension-firefox", "manifest.json"));
pack(dir, { ...main, version, optionalDependencies });
