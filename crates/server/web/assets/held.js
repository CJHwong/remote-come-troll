// A message from another agent that waits for you. The troll holds it above the message box
// until you send it or drop it.
import { t } from "./i18n.js";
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

const senderName = ({ title, host }, unnamed) => `${visible(title) || unnamed}${host === "Local" ? "" : t(" on {host}", { host })}`;

/** You can open another session while a note shows, so it names its own. */
const inSession = ({ title }, words) => t("{title}: {words}", { title: title || t("A session"), words });

/** `api` holds load, act, sent, report, room, offline, agentName, agentMark and clock. */
export function heldPanel(root, api) {
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  let session = null;
  let row;
  let known = "";
  let reads = 0;
  /** A failed look is no news: the last one failed too, or the reason of a refusal says more. */
  let quiet = false;
  let messages = [];
  let shown = "";
  let shownAt = 0;
  let folded = "";
  let leaving = false;
  let refocus = false;
  /** Presses without an answer yet, also those of a session that you left. */
  const running = new Set();
  const busy = () => running.has(messages[0]?.task);
  /** Why the last press changed nothing, and the card that it was on, until the next look is done. */
  let refusal = null;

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
    remove();
    explain();
    quiet = Boolean(refusal);
    refusal = null;
    session = row || null;
    reads += 1;
    known = "";
    messages = [];
    refocus = false;
    api.room(0, true);
  }

  function compare() {
    const waiting = summary(row?.held || []);
    if (busy() || waiting === known) return;
    known = waiting;
    if (waiting) {
      void read();
      return;
    }
    reads += 1;
    show([]);
  }

  /** Only the newest look decides what shows. */
  async function read() {
    const mine = (reads += 1);
    try {
      const found = await api.load(session);
      if (mine !== reads) return;
      // The list can be newer than the row. The next news then differs, and reads again.
      known = summary(found);
      quiet = false;
      show(found.sort((one, other) => one.time - other.time));
    } catch (error) {
      if (mine !== reads) return;
      // The card stays. The next news from the server tries again.
      known = null;
      if (!quiet) api.report(error.message);
      quiet = true;
      refusal = null;
    }
  }

  const place = () => (messages.length > 1 ? t("1 of {total}", { total: messages.length }) : "");

  function show(list) {
    messages = list;
    if (!list.length) api.room(0);
    turnOver();
    const line = root.querySelector(".held-place");
    if (line) line.textContent = place();
    explain();
    refusal = null;
  }

  /** A reason stands on its card. If the card is folded or leaves, a note says it. */
  function explain() {
    if (!refusal || refusal.noted) return;
    const readable = refusal.card === shown && !leaving && folded !== messages[0]?.task;
    if (readable) {
      say(refusal.reason);
      return;
    }
    refusal.noted = true;
    api.report(inSession(session, refusal.reason));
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
    root.classList.toggle("busy", busy());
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
      all.lastChild.data = open ? t("Show less") : t("Show more");
      all.ariaExpanded = String(open);
    }, t("Show more"));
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
    const from = senderName(sender, t("An agent"));
    // A name with a hyphen stays on one line.
    const mode = (name) => (MODES[name] || name).replaceAll("-", "\u2011");
    const problem = el("p", { className: "dock-problem", role: "alert", hidden: true });
    const why = el("p", { className: "held-why" }, el("strong", { textContent: t("Why it waits. ") }), message.reason);
    const sides = el(
      "dl",
      { className: "held-sides" },
      side(sender.agent, t("Sender"), t(mode(message.senderMode))),
      side(receiver, t("Receiver"), t(mode(message.receiverMode))),
      step > 1 && side("", t("Step"), t("{step} of {total}", { step, total: LAST_STEP })),
    );
    const drop = button("plain", () => void act("drop", drop, t("Dropping")), t("Drop it"));
    const send = button("done", () => void act("release", send, t("Sending")), t("Send it"));
    const middle = el("span", { className: "held-place", textContent: place() });
    const parts = {
      title: t("{from} has a message for {receiver}", { from, receiver }),
      label: t("A message from {from} waits for you", { from }),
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
    if (busy() || leaving || api.offline() || performance.now() - shownAt < READ_FIRST) return;
    const asked = session;
    const seen = row;
    const message = messages[0];
    const card = shown;
    const label = pressed.lastChild.data;
    refusal = null;
    running.add(message.task);
    root.classList.add("busy");
    pressed.lastChild.data = doing;
    const reason = await api.act(asked, message, action);
    running.delete(message.task);
    if (reason) {
      root.classList.toggle("busy", busy());
      quiet = true;
    }
    if (action === "release" && !reason) api.sent(senderName(message.sender, t("that agent")));
    if (asked !== session) {
      if (reason) api.report(inSession(asked, reason));
      // After a switch and back, the news waited for this answer.
      compare();
      return;
    }
    if (reason) {
      pressed.lastChild.data = label;
      refusal = { reason, card };
      explain();
      // The news of the last moments waited for this answer.
      known = null;
      compare();
      return;
    }
    // A look that still runs can have the message that just went.
    reads += 1;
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
  /** Redraw the card in a new language without reading the computer again. */
  function redraw() {
    if (!messages.length) return;
    remove();
    show(messages);
  }

  return { update, redraw };
}
