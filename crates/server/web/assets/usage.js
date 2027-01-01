// Plan usage per machine, under the session list. The server decides when to
// read each machine. The page only asks for the latest numbers once a minute.
// A tap expands a row in place. A floating card covered the rows on a phone.
import { currentLanguage, t } from "./i18n.js";
const strip = document.querySelector("#usage");

const POLL_MS = 60_000;
const READING_MS = 5_000;
const WARN = 80;
const FULL = 95;
const LOCAL = "Local";
const LOGOS = { ollama: "i-ollama", codex: "i-openai", claude: "i-claude" };
const NAMES = { ollama: "Ollama", codex: "Codex", claude: "Claude" };
const SPANS = { session: "5h", weekly: "7d" };
const SPAN_NAMES = { session: "5 hours", weekly: "7 days" };
const locale = () => (currentLanguage() === "zh-TW" ? "zh-TW" : []);

let machines = [];
let selected = null;
let timer = 0;

function el(tag, className = "", text = "") {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
}

function logo(provider) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("aria-hidden", "true");
  const use = document.createElementNS(ns, "use");
  use.setAttribute("href", `#${LOGOS[provider] || "i-claude"}`);
  svg.append(use);
  return svg;
}

const level = (percent) => (percent >= FULL ? "full" : percent >= WARN ? "warn" : "");
const percent = (value) => `${Math.round(value)}%`;
const key = (host, provider) => `${host}\n${provider}`;

function bar(value) {
  const track = el("span", "bar");
  const fill = el("i");
  // The page's security policy refuses style attributes, so set the width here.
  fill.style.width = `${Math.max(0, Math.min(100, value))}%`;
  track.append(fill);
  return track;
}

function meter(window, wide) {
  const node = el("span", ["meter", wide ? "wide" : "", level(window.used_percent)].filter(Boolean).join(" "));
  const label = el("span", "", `${t(SPANS[window.span])} `);
  label.append(el("b", "", percent(window.used_percent)));
  node.append(label, bar(window.used_percent));
  return node;
}

// Plan-wide windows only. A model limit, such as Fable, shows when expanded.
function planWindows(reading) {
  const windows = (reading.windows || []).filter((window) => !window.model);
  return ["session", "weekly"].map((span) => windows.find((window) => window.span === span)).filter(Boolean);
}

function row(machine, reading) {
  const button = el("button", "usage-row");
  button.type = "button";
  const id = key(machine.host, reading.provider);
  button.setAttribute("aria-expanded", String(selected === id));
  button.addEventListener("click", () => toggle(machine.host, reading.provider));
  const name = NAMES[reading.provider] || reading.provider;
  button.title = name;
  button.append(logo(reading.provider), el("span", "usage-name", name));
  if (reading.state !== "working") {
    button.append(el("span", "usage-note", t("Not working")));
    return button;
  }
  const windows = planWindows(reading);
  if (!windows.length) {
    button.append(el("span", "usage-note", t("No plan limit")));
    return button;
  }
  for (const window of windows) button.append(meter(window, windows.length === 1));
  return button;
}

function ordered() {
  return [...machines].sort((a, b) => (a.host === LOCAL ? -1 : b.host === LOCAL ? 1 : a.host.localeCompare(b.host)));
}

function renderStrip() {
  const shown = ordered().filter((machine) => machine.readings.length || machine.error);
  strip.hidden = !shown.length;
  strip.replaceChildren();
  for (const machine of shown) {
    // One machine needs no label: the session list above already names it.
    if (shown.length > 1 || machine.error) {
      strip.append(el("div", `usage-host${machine.error ? " failed" : ""}`, machine.host === LOCAL ? t("Local") : machine.host));
    }
    // A phone has no hover, so the reason is a line, not a tooltip.
    if (machine.error) strip.append(el("div", "usage-error", machine.error));
    for (const reading of machine.readings) {
      strip.append(row(machine, reading));
      if (selected === key(machine.host, reading.provider)) strip.append(detail(machine, reading));
    }
  }
}

function clock(seconds) {
  return new Date(seconds * 1000).toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit", hour12: false });
}

function until(seconds) {
  const minutes = Math.max(0, Math.round((seconds * 1000 - Date.now()) / 60_000));
  const days = Math.floor(minutes / 1440);
  const hours = Math.floor((minutes % 1440) / 60);
  if (days) return t("{days}d {hours}h", { days, hours });
  return hours ? t("{hours}h {minutes}m", { hours, minutes: minutes % 60 }) : t("{minutes}m", { minutes });
}

function resetText(window) {
  if (!window.resets_at) return t("No reset time reported");
  const date = new Date(window.resets_at * 1000).toLocaleDateString(locale(), { month: "short", day: "numeric" });
  return t("Resets in {until}, {date} {time}", { until: until(window.resets_at), date, time: clock(window.resets_at) });
}

function windowLine(window) {
  const line = el("div", ["line", level(window.used_percent)].filter(Boolean).join(" "));
  const name = window.model ? `${window.model} ${t(SPANS[window.span])}` : t(SPAN_NAMES[window.span]);
  line.append(el("span", "", name), bar(window.used_percent), el("b", "", percent(window.used_percent)));
  return [line, el("div", "reset", resetText(window))];
}

function detail(machine, reading) {
  const box = el("div", "usage-detail");
  if (reading.state === "working") {
    for (const window of reading.windows || []) box.append(...windowLine(window));
    if (!planWindows(reading).some((window) => window.span === "session")) {
      box.append(el("div", "note", t("This plan reports no 5-hour limit.")));
    }
  } else {
    box.append(el("p", "problem", reading.reason || t("The last read failed.")));
  }
  const time = machine.readAt ? clock(machine.readAt / 1000) : "";
  const when = machine.reading
    ? (time ? t("Read at {time}. Reading again", { time }) : t("Reading again"))
    : (time ? t("Read at {time}", { time }) : "");
  box.append(el("div", "read", when));
  return box;
}

function render() {
  renderStrip();
}

async function load() {
  try {
    const response = await fetch("/api/usage", { cache: "no-store" });
    if (!response.ok) return;
    const data = await response.json();
    machines = Array.isArray(data.machines) ? data.machines : [];
  } catch {
    // The connection state in the footer already reports a dead server.
    return;
  }
  render();
  // A read a tap asked for: look again soon instead of in a minute.
  plan(machines.some((machine) => machine.reading) ? READING_MS : POLL_MS);
}

function plan(delay) {
  clearTimeout(timer);
  timer = setTimeout(load, delay);
}

async function refresh(host) {
  try {
    const response = await fetch(`/api/usage/refresh?host=${encodeURIComponent(host)}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: "{}",
    });
    const data = await response.json().catch(() => ({}));
    if (data.reading) plan(READING_MS);
  } catch {
    // The next poll shows the same numbers. Nothing else to undo.
  }
}

function toggle(host, provider) {
  const id = key(host, provider);
  selected = selected === id ? null : id;
  render();
  if (selected) void refresh(host);
}

export function startUsage() {
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") void load();
  });
  document.addEventListener("rc-language", render);
  void load();
}
