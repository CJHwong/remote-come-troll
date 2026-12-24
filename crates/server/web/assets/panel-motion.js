// How the side panel moves. The page takes its new layout at once, and then the panel
// slides from its old place. Only translate and opacity move, so nothing repaints.
const calm = matchMedia("(prefers-reduced-motion: reduce)");
const GLIDE = "cubic-bezier(0.32, 0.72, 0, 1)";
const SLIDE_TIME = 300;
const moving = new Map();

/** Stops the movement of a part and puts the part in its final state. */
function settle(node) {
  const move = moving.get(node);
  if (!move) return;
  moving.delete(node);
  move.motion.cancel();
  node.classList.remove("leaving", "shrinking");
  node.removeAttribute("style");
}

function move(node, frames, { duration = SLIDE_TIME, state = "", place = {} } = {}) {
  settle(node);
  if (calm.matches) return;
  if (state) node.classList.add(state);
  Object.assign(node.style, place);
  const motion = node.animate(frames, { duration, easing: GLIDE });
  motion.onfinish = () => settle(node);
  moving.set(node, { motion });
}

const shown = (node) => node.getClientRects().length > 0;

/** A new view comes from the side of its tab: `side` is 1 for the right and -1 for the left. */
export function enterView(view, side) {
  move(view, { translate: [`${side * 48}px 0`, "0 0"], opacity: [0, 1] }, { duration: 260 });
}

/** Call this before the old view is hidden. It stays in sight until it has faded. */
export function leaveView(view, side) {
  const place = { top: `${view.offsetTop}px` };
  move(view, { translate: ["0 0", `${side * -32}px 0`], opacity: [1, 0] }, { duration: 130, state: "leaving", place });
}

export function openPanel(panel, backdrop) {
  // A panel that is still on its way out comes back from where it is.
  const from = moving.has(panel) ? getComputedStyle(panel).translate : "100% 0";
  move(panel, { translate: [from, "0 0"] });
  if (shown(backdrop)) move(backdrop, { opacity: [0, 1] });
}

/** Call this before the panel and its view are hidden. */
export function closePanel(panel, backdrop, view) {
  const { left, width } = panel.getBoundingClientRect();
  if (view) move(view, { opacity: [1, 1] }, { state: "leaving", place: { top: `${view.offsetTop}px` } });
  if (shown(backdrop)) move(backdrop, { opacity: [1, 0] }, { state: "leaving" });
  move(panel, { translate: ["0 0", "100% 0"] }, { state: "leaving", place: { left: `${left}px`, width: `${width}px` } });
}

/** `apply` gives the panel its new width. Its left edge then glides to the new place. */
export function resizePanel(panel, apply) {
  settle(panel);
  const before = panel.getBoundingClientRect().left;
  apply();
  const change = before - panel.getBoundingClientRect().left;
  if (change) move(panel, { translate: [`${change}px 0`, "0 0"] }, { state: change < 0 ? "shrinking" : "" });
}
