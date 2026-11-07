// Speed limits shared by the popup, the context menu and the background
// worker. Limits are bytes per second; null means full speed. Units are
// binary (1 MiB = 1024 KiB), the same as the rdm command line.

export const KIB = 1024;
export const MIB = 1024 * 1024;

export const PRESETS = [
  { value: null, label: "Full speed" },
  { value: 10 * MIB, label: "10 MiB/s" },
  { value: 5 * MIB, label: "5 MiB/s" },
  { value: 2 * MIB, label: "2 MiB/s" },
  { value: 1 * MIB, label: "1 MiB/s" },
  { value: 512 * KIB, label: "512 KiB/s" },
  { value: 256 * KIB, label: "256 KiB/s" },
  { value: 100 * KIB, label: "100 KiB/s" },
];

/** "2 MiB/s", "750 KiB/s", or "Full speed". */
export function speedLabel(v) {
  if (!v) return "Full speed";
  const preset = PRESETS.find((p) => p.value === v);
  if (preset) return preset.label;
  if (v >= MIB) return `${+(v / MIB).toFixed(2)} MiB/s`;
  if (v >= KIB) return `${+(v / KIB).toFixed(1)} KiB/s`;
  return `${v} B/s`;
}

/**
 * Parses what a person types: "750K", "1.5M", "2 MB", "1g", "full" or "".
 * Returns { value } (bytes per second or null), or { error }.
 */
export function parseSpeed(text) {
  const t = String(text ?? "").trim().toLowerCase().replace(/\/s$/, "");
  if (t === "" || t === "full" || t === "off" || t === "none" || t === "0") return { value: null };
  const m = /^(\d+(?:\.\d+)?)\s*([kmg])?(?:i?b)?$/.exec(t);
  if (!m) return { error: `"${text}" isn't a speed. Try 750K, 2M or 1.5M.` };
  if (!m[2]) return { error: `Add a unit: ${m[1]}K for KiB/s or ${m[1]}M for MiB/s.` };
  const mult = { k: KIB, m: MIB, g: 1024 * MIB }[m[2]];
  const value = Math.round(parseFloat(m[1]) * mult);
  if (value < KIB) return { error: "The lowest limit is 1K (1 KiB/s)." };
  if (value > 4096 * MIB) return { error: "The highest limit is 4G." };
  return { value };
}

/** Fills a <select> with the presets, plus `current` if it isn't one. */
export function fillSpeedSelect(select, current, { custom = true } = {}) {
  const opts = PRESETS.map((p) => [p.value === null ? "" : String(p.value), p.label]);
  if (current && !PRESETS.some((p) => p.value === current)) {
    opts.push([String(current), speedLabel(current)]);
  }
  if (custom) opts.push(["custom", "Custom…"]);
  select.replaceChildren(
    ...opts.map(([v, label]) => {
      const o = document.createElement("option");
      o.value = v;
      o.textContent = label;
      return o;
    }),
  );
  select.value = current ? String(current) : "";
}

/** The limit a select stands for (not for the "custom" entry). */
export function selectValue(select) {
  return select.value === "" || select.value === "custom" ? null : Number(select.value);
}
