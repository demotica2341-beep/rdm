"use strict";
// Starts the real program from the package for this platform, which npm
// installed as an optional dependency.
const { spawn } = require("node:child_process");
const path = require("node:path");

const PACKAGES = {
  "win32 x64": "rdm-cli-win32-x64",
  "linux x64": "rdm-cli-linux-x64",
};

function find(name) {
  const here = `${process.platform} ${process.arch}`;
  const pkg = PACKAGES[here];
  if (!pkg) {
    throw new Error(
      `rdm has no ready-made program for ${here}. Build it from source: https://github.com/demotica2341-beep/rdm`,
    );
  }
  try {
    const dir = path.dirname(require.resolve(`${pkg}/package.json`));
    return path.join(dir, process.platform === "win32" ? `${name}.exe` : name);
  } catch {
    throw new Error(
      `The package ${pkg} is missing. Install again without --omit=optional: npm install -g rdm-cli`,
    );
  }
}

module.exports = function run(name) {
  let program;
  try {
    program = find(name);
  } catch (e) {
    console.error(`error: ${e.message}`);
    process.exit(1);
  }
  const args = process.argv.slice(2);
  const child = spawn(program, args, { stdio: "inherit" });
  // Ctrl-C reaches rdm too, which then saves its progress. Wait for it
  // instead of ending first. The other signals are only sent to us.
  process.on("SIGINT", () => {});
  for (const s of ["SIGTERM", "SIGHUP"]) process.on(s, () => child.kill(s));
  child.on("error", (e) => {
    console.error(`error: can't start ${program}: ${e.message}`);
    process.exit(1);
  });
  child.on("exit", (code, signal) => {
    if (name === "rdm-host" && args[0] === "install" && code === 0) {
      const ext = path.join(__dirname, "..", "extension");
      console.log(
        `\nThe browser extension is in ${ext}\n` +
          "Open chrome://extensions, turn on Developer mode, click Load unpacked and choose it.\n" +
          `For Firefox, use ${ext}-firefox (see the README).`,
      );
    }
    process.exit(signal ? 1 : code);
  });
};
