// Each control is a cushion of moss. The side under the finger sinks first, a soft shade
// gathers there, and the cushion fills up again when the finger leaves.
// Only transform, translate, scale and opacity move, so a press never waits for a repaint.
const calm = matchMedia("(prefers-reduced-motion: reduce)");
const HOLLOW = 200;
// A finger that starts to scroll the list must not dent the row that it touches.
const SCROLL_WAIT = 70;
const SINK = spring(240, 0);
const FILL = spring(900, 0.36);

/** A real spring as an easing. A `bounce` of 0 settles, and 0.5 swings. */
function spring(duration, bounce) {
  const damping = 1 - bounce;
  const speed = 9;
  const swing = speed * Math.sqrt(Math.max(1 - damping * damping, 1e-4));
  const place = (time) => 1 - Math.exp(-damping * speed * time) * (Math.cos(swing * time) + (damping * speed / swing) * Math.sin(swing * time));
  const points = Array.from({ length: 40 }, (_, step) => place(step / 40).toFixed(4));
  return { duration, easing: `linear(${points.join(",")}, 1)`, fill: "forwards" };
}

const within = (value) => Math.max(-1, Math.min(1, value));

/** Where the finger is on the control, in pixels and from -1 to 1. */
function touchOn(control, event) {
  const box = control.getBoundingClientRect();
  const left = event.clientX - box.left;
  const top = event.clientY - box.top;
  return { left, top, width: box.width, height: box.height, across: within(left / box.width * 2 - 1), down: within(top / box.height * 2 - 1) };
}

/** A wide control turns less, so its far side moves as little as that of a small one. */
function tilt({ across, down, width, height }) {
  const back = -down * 420 / Math.max(height, 60);
  const side = across * 900 / Math.max(width, 90);
  return `perspective(520px) rotateX(${back.toFixed(2)}deg) rotateY(${side.toFixed(2)}deg) scale(0.985)`;
}

let press = null;

function shadeAt(touch) {
  press.shade.style.translate = `${touch.left - HOLLOW / 2}px ${touch.top - HOLLOW / 2}px`;
}

/** Gives the control its shade, or takes over the one that still fades from the last press. */
function findHollow(control) {
  const old = control.querySelector(":scope > .hollow");
  if (old) return old;
  // A div, because the styles of some controls reach each span inside them.
  const hollow = document.createElement("div");
  hollow.className = "hollow";
  hollow.append(document.createElement("div"));
  control.prepend(hollow);
  return hollow;
}

function sink() {
  const { control, touch } = press;
  const hollow = findHollow(control);
  const from = getComputedStyle(control).transform;
  const shown = getComputedStyle(hollow).opacity;
  for (const motion of hollow.motions || []) motion.cancel();
  const rest = getComputedStyle(control).transform;
  press.hollow = hollow;
  press.shade = hollow.firstElementChild;
  press.size = Math.max(0.7, Math.min(touch.width, 420) / 105);
  press.sunk = `${rest === "none" ? "" : rest} ${tilt(touch)}`;
  shadeAt(touch);
  hollow.motions = [
    hollow.animate({ opacity: [shown, 1] }, { duration: 110, fill: "forwards", easing: "ease-out" }),
    press.shade.animate({ scale: [press.size * 0.28, press.size] }, { duration: calm.matches ? 0 : 520, fill: "forwards", easing: "cubic-bezier(0.2, 0.7, 0.2, 1)" }),
  ];
  if (!calm.matches) hollow.motions.push(control.animate({ transform: [from, press.sunk] }, SINK));
}

/** Lets the cushion fill up. A quick tap sinks and fills in one movement. */
function fill({ control, hollow, shade, size, sunk }, { tapped = false, dropped = false } = {}) {
  const now = getComputedStyle(control).transform;
  const shown = Number(getComputedStyle(hollow).opacity);
  const spread = getComputedStyle(shade).scale;
  for (const motion of hollow.motions) motion.cancel();
  const rest = getComputedStyle(control).transform;
  const duration = dropped ? 160 : 680;
  const fade = hollow.animate({ opacity: [dropped ? shown : Math.max(shown, 0.85), 0] }, { duration, fill: "forwards", easing: "cubic-bezier(0.3, 0, 0.5, 1)" });
  hollow.motions = [fade, shade.animate({ scale: [spread, size * 1.35] }, { duration, fill: "forwards", easing: "ease-out" })];
  if (!calm.matches) {
    const rise = control.animate({ transform: tapped ? [rest, sunk, rest] : [now, rest] }, { ...FILL, fill: "none" });
    hollow.motions.push(rise);
  }
  // The control goes back to its own markup, unless a new press took the hollow over.
  const motions = hollow.motions;
  Promise.all(motions.map((motion) => motion.finished)).then(() => {
    if (hollow.motions === motions) hollow.remove();
  }, () => { /* A new press cancelled these motions and now owns the hollow. */ });
}

function release(dropped) {
  if (!press) return;
  clearTimeout(press.wait);
  const tapped = !press.hollow;
  if (tapped && !dropped) sink();
  if (press.hollow) fill(press, { tapped, dropped });
  press = null;
}

function begin(event) {
  if (event.button || !event.isPrimary) return;
  release(true);
  const control = event.target.closest?.("button:not(:disabled, .msg-rail-tick)");
  if (!control) return;
  press = { control, touch: touchOn(control, event) };
  if (event.pointerType === "touch" && control.matches(".thread")) press.wait = setTimeout(sink, SCROLL_WAIT);
  else sink();
}

/** One set of listeners serves each button, also those that the page draws later. */
export function startCushions() {
  // Capture, because some controls keep their pointer events to themselves.
  const listen = (name, handler) => document.addEventListener(name, handler, { capture: true, passive: true });
  listen("pointerdown", begin);
  listen("pointermove", (event) => {
    if (press?.hollow && event.isPrimary) shadeAt(touchOn(press.control, event));
  });
  listen("pointerup", (event) => event.isPrimary && release(false));
  listen("pointercancel", (event) => event.isPrimary && release(true));
}
