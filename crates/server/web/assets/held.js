// A message from another agent that waits for you. The troll holds it above the message box
// until you send it or drop it.
import { button, el, foldingDock } from "./question.js";
import { peek } from "./troll.js";

/** The same limit as LAST_STEP in envelope.rs. */
export const LAST_STEP = 4;
/** The words that Claude Code shows for its modes. Every other mode comes with its own words. */
const MODES = { default: "manual mode", acceptEdits: "accept edits", plan: "plan mode", auto: "auto mode" };
/** The second tap of a quick finger must not send the next message unread. */
const READ_FIRST = 600;
/** Nobody sees these characters, but an agent reads them. Emoji and some scripts need the two joiners. */
const HIDDEN = /(?![\u200c\u200d])[\p{Cf}\u{e0100}-\u{e01ef}]/gu;
const SLIDE = { duration: 260, easing: "cubic-bezier(0.32, 0.72, 0, 1)", fill: "forwards" };
/** Between the last line of the conversation and the troll. */
const CLEAR = 14;

/** You must see everything that you send on. */
const visible = (text) =>
  text.replace(HIDDEN, (sign) => `[U+${sign.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}]`);

/** What the user decides on. In another mode the same message needs a new look. */
const decision = ({ task, receiverMode }) => `${task} ${receiverMode}`;

/** Everything that waits. The row of a session and the full list give the same words. */
const summary = (list) => list.map(decision).sort().join("\n");

const senderName = ({ title, host }, unnamed) => `${visible(title) || unnamed}${host === "Local" ? "" : ` on ${host}`}`;

/** `api` holds load, act, sent, report, room, offline, agentName, agentMark and clock. */
export function heldPanel(root, api) {
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  let session = null;
  let row;
  let known = "";
  let reads = 0;
  let messages = [];
  let shown = "";
  let shownAt = 0;
  let folded = "";
  let busy = false;
  let leaving = false;
  let refocus = false;

  /** `next` is the row of the open session, or nothing while a question of the session comes first. */
  function update(next) {
    root.classList.toggle("offline", api.offline());
    if (next === row) return;
    row = next;
    if (row?.id !== session?.id || row?.host !== session?.host) start();
    compare();
  }

  /** Another session is open now, so the card of the last one goes at once. */
  function start() {
    session = row || null;
    reads += 1;
    known = "";
    messages = [];
    busy = false;
    refocus = false;
    remove();
    api.room(0, true);
  }

  function compare() {
    const waiting = summary(row?.held || []);
    if (busy || waiting === known) return;
    known = waiting;
    if (waiting) {
      void read();
      return;
    }
    reads += 1;
    show([]);
  }

  /** False when a newer look started before this one ended. Only the newest one decides what shows. */
  async function read() {
    const mine = (reads += 1);
    try {
      const found = await api.load(session);
      if (mine !== reads) return false;
      // The list can be newer than the row. The next news then differs, and reads again.
      known = summary(found);
      show(found.sort((one, other) => one.time - other.time));
    } catch (error) {
      if (mine !== reads) return false;
      // The next news from the server tries again.
      known = null;
      api.report(error.message);
    }
    return true;
  }

  const place = () => (messages.length > 1 ? `1 of ${messages.length}` : "");

  function show(list) {
    messages = list;
    if (!list.length) api.room(0);
    turnOver();
    const line = root.querySelector(".held-place");
    if (line) line.textContent = place();
  }

  /** One card at a time: the old one leaves before the next one comes. */
  function turnOver() {
    const next = messages[0];
    if (leaving || (next ? decision(next) : "") === shown) return;
    if (shown) leave();
    else arrive(next);
  }

  /** He ducks behind a folded card. */
  const trollHeight = () => root.firstElementChild.offsetHeight * (folded ? 0.42 : 1);
  const away = () => root.offsetHeight + trollHeight();
  /** `down` is how far the card still slides. */
  const fit = (down = 0) => api.room(root.offsetHeight - down + trollHeight() + CLEAR);

  function slide(from, to, done) {
    const timing = calm.matches ? { ...SLIDE, duration: 0 } : SLIDE;
    const motion = root.animate({ translate: [`0 ${from}px`, `0 ${to}px`] }, timing);
    motion.onfinish = () => {
      done?.();
      motion.cancel();
    };
  }

  function arrive(message) {
    root.replaceChildren(peek("awake"), card(message));
    root.hidden = false;
    shown = decision(message);
    shownAt = performance.now();
    cutLongText();
    fit();
    slide(away(), 0);
    if (refocus) root.querySelector(".dock-head").focus({ preventScroll: true });
  }

  function leave() {
    leaving = true;
    refocus = root.contains(document.activeElement);
    slide(0, away(), () => {
      remove();
      turnOver();
      // Only the next card takes the keyboard. A later one could come while you write.
      refocus = false;
    });
  }

  function remove() {
    for (const motion of root.getAnimations()) motion.cancel();
    leaving = false;
    shown = "";
    root.hidden = true;
    root.classList.remove("busy");
    root.replaceChildren();
  }

  /** Long text shows its first lines. The width decides what is long. */
  function cutLongText() {
    const text = root.querySelector(".held-text");
    if (!text.offsetHeight) return;
    const cut = text.scrollHeight > text.clientHeight + 2;
    text.classList.toggle("cut", cut);
    text.nextElementSibling.hidden = !cut && !text.classList.contains("open");
  }

  function letter({ text, time }) {
    const words = el("p", { className: "held-text", textContent: visible(text) });
    words.prepend(el("time", { textContent: api.clock(time) }));
    const all = button("plain", () => {
      const open = words.classList.toggle("open");
      all.lastChild.data = open ? "Show less" : "Show more";
      all.ariaExpanded = String(open);
    }, "Show more");
    all.ariaExpanded = "false";
    return el("div", { className: "held-letter" }, words, all);
  }

  function side(agent, name, value) {
    const line = el("div", {}, el("dt", { textContent: name }), el("dd", { textContent: value }));
    if (agent) line.insertAdjacentHTML("afterbegin", api.agentMark(agent));
    return line;
  }

  function card(message) {
    const { task, sender, step } = message;
    const receiver = api.agentName(session);
    const from = senderName(sender, "An agent");
    // A name with a hyphen stays on one line.
    const mode = (name) => (MODES[name] || name).replaceAll("-", "\u2011");
    const problem = el("p", { className: "dock-problem", role: "alert", hidden: true });
    const why = el("p", { className: "held-why" }, el("strong", { textContent: "Why it waits. " }), message.reason);
    const sides = el(
      "dl",
      { className: "held-sides" },
      side(sender.agent, "Sender", mode(message.senderMode)),
      side(receiver, "Receiver", mode(message.receiverMode)),
      step > 1 && side("", "Step", `${step} of ${LAST_STEP}`),
    );
    const drop = button("plain", () => void act("drop", drop, "Dropping"), "Drop it");
    const send = button("done", () => void act("release", send, "Sending"), "Send it");
    const middle = el("span", { className: "held-place", textContent: place() });
    const parts = {
      title: `${from} has a message for ${receiver}`,
      label: `A message from ${from} waits for you`,
      content: [problem, letter(message), why, sides],
      foot: el("div", { className: "dock-foot dock-steps" }, drop, middle, send),
    };
    return foldingDock(root, parts, folded === task, (value, down) => {
      folded = value ? task : "";
      if (shown) fit(down);
    });
  }

  function say(problem) {
    const line = root.querySelector(".dock-problem");
    line.textContent = problem;
    line.hidden = false;
    line.parentElement.scrollTop = 0;
  }

  async function act(action, pressed, doing) {
    if (busy || leaving || api.offline() || performance.now() - shownAt < READ_FIRST) return;
    const asked = session;
    const seen = row;
    const message = messages[0];
    const before = shown;
    const label = pressed.lastChild.data;
    busy = true;
    root.classList.add("busy");
    pressed.lastChild.data = doing;
    const problem = await api.act(asked, message, action);
    if (action === "release" && !problem) api.sent(senderName(message.sender, "that agent"));
    if (asked !== session) {
      if (problem) api.report(`${asked.title || "A session"}: ${problem}`);
      return;
    }
    busy = false;
    if (problem) {
      root.classList.remove("busy");
      pressed.lastChild.data = label;
      // A newer look can still replace this card, and its words would leave with it.
      if ((await read()) && shown === before && !leaving) say(problem);
      else api.report(problem);
      return;
    }
    const rest = messages.filter((one) => one.task !== message.task);
    known = summary(rest);
    show(rest);
    // The list may have changed for another reason while the request ran.
    if (row !== seen) compare();
  }

  new ResizeObserver(() => {
    if (!shown) return;
    cutLongText();
    // A slide knows where it ends, and it made the room before it started.
    if (!root.getAnimations().length && !root.style.translate) fit();
  }).observe(root);
  return { update };
}
