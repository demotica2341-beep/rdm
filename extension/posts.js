// Remembers which addresses were just requested with POST.
//
// A download that answers a submitted form can't be handed to rdm: rdm would
// ask for the address again with GET, without the form's data, and often get
// a different file or an error page. The browser's download event doesn't
// say how the request was made, so the background worker notes POST requests
// as they happen and leaves a download alone when its address is among them.

export class RecentPosts {
  /**
   * @param {number} ttlMs  how long an address is remembered
   * @param {number} max    how many addresses are kept
   */
  constructor(ttlMs = 60_000, max = 200) {
    this.ttlMs = ttlMs;
    this.max = max;
    this.seen = new Map(); // url -> time noted
  }

  add(url, now = Date.now()) {
    if (typeof url !== "string" || !/^https?:/i.test(url)) return;
    this.seen.delete(url); // re-adding moves it to the newest end
    this.seen.set(url, now);
    this.prune(now);
  }

  has(url, now = Date.now()) {
    const at = this.seen.get(url);
    return at !== undefined && now - at <= this.ttlMs;
  }

  prune(now = Date.now()) {
    for (const [url, at] of this.seen) {
      if (now - at > this.ttlMs || this.seen.size > this.max) this.seen.delete(url);
      else break; // the rest are newer
    }
  }
}
