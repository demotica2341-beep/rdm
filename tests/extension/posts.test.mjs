// Checks extension/posts.js: which downloads count as "started by a form".
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const src = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "..", "extension");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "rdm-posts-test-"));
fs.copyFileSync(path.join(src, "posts.js"), path.join(tmp, "posts.mjs"));
const { RecentPosts } = await import(pathToFileURL(path.join(tmp, "posts.mjs")).href);

let failures = 0;
const check = (cond, what) => {
  console.log(`${cond ? "ok  " : "FAIL"} ${what}`);
  if (!cond) failures++;
};

const p = new RecentPosts(60_000, 3);
p.add("https://site.example/export", 1000);
check(p.has("https://site.example/export", 1500), "a POSTed address is remembered");
check(!p.has("https://site.example/file.zip", 1500), "an address that was not POSTed is not");
check(!p.has("https://site.example/export?x=1", 1500), "a different query is a different address");
check(p.has("https://site.example/export", 61_000), "still remembered at one minute");
check(!p.has("https://site.example/export", 61_001), "forgotten after a minute");

p.add("blob:https://site.example/1", 2000);
p.add(undefined, 2000);
check(p.seen.size === 1, "only web addresses are kept");

// Capacity: the oldest go first.
const q = new RecentPosts(60_000, 3);
for (let i = 0; i < 5; i++) q.add(`https://h/${i}`, 1000 + i);
check(q.seen.size === 3, "no more than the limit are kept");
check(!q.has("https://h/0", 2000) && !q.has("https://h/1", 2000), "the oldest were dropped");
check(q.has("https://h/4", 2000), "the newest is kept");

// Posting to the same address again keeps it fresh.
const r = new RecentPosts(1000, 10);
r.add("https://h/a", 0);
r.add("https://h/b", 500);
r.add("https://h/a", 900);
check(r.has("https://h/a", 1800), "a repeated POST renews the address");
check(!r.has("https://h/b", 1800), "while an older one expires");

fs.rmSync(tmp, { recursive: true, force: true });
console.log(failures ? `${failures} FAILED` : "all form-download checks passed");
process.exit(failures ? 1 : 0);
