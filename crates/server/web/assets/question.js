// The panel that takes the place of the message box while an agent waits for you.
// It shows the agent's question with its choices. For a prompt that the server cannot
// read, such as a permission request, it shows the end of the terminal and its keys.
import { t } from "./i18n.js";
import { agentKind } from "./agents.js";
import { peek } from "./troll.js";

const KEY_GROUPS = [
  ["answers", [["1", "1"], ["2", "2"], ["3", "3"]]],
  ["controls", [["Esc", "Escape"], ["Tab", "Tab"]]],
  ["arrows", [["↑", "Up"], ["↓", "Down"], ["Shift+←", "S-Left", "Shift+Left"]]],
  ["enter", [["Enter", "Enter"]]],
];
/** Only Codex uses Shift+Left to reopen its queued question. */
const keysFor = (session) => KEY_GROUPS
  .map(([group, keys]) => [group, keys.filter(([, key]) => key !== "S-Left" || agentKind(session.runtime) === "codex")])
  .filter(([, keys]) => keys.length);
const READ_EVERY = 1500;
const LAST_LINES = 60;
/** The agent's own hook clears the prompt soon after the answer. */
const SETTLES_IN = 6000;
/** The server takes 2,000 bytes. A Chinese character is 3. */
const LONGEST_ANSWER = 600;
const UNCERTAIN = "The answer may be incomplete. Check the terminal before you continue.";
const CHECK = '<svg viewBox="0 0 20 20" aria-hidden="true"><path d="M4.5 10.5l3.6 3.6 7.4-8"/></svg>';
const CARET = '<svg viewBox="0 0 20 20" aria-hidden="true"><path d="M5 7.5l5 5 5-5"/></svg>';

export function el(tag, props = {}, ...children) {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children.filter(Boolean));
  return node;
}
export const button = (className, onclick, ...children) => el("button", { type: "button", className, onclick }, ...children);
/** Enter can also pick a word of an input method. WebKit ends the composition before that
    key, so there only the code 229 tells. */
export const isComposing = (event) => event.isComposing || event.keyCode === 229;
const given = (answer) => answer.picked.size > 0 || Boolean(answer.other.trim());

/** A heading shows the words, not the Markdown around them. */
const plain = (text) => text.replace(/`([^`]+)`|\*\*([^*]+)\*\*/g, (_, code, bold) => code ?? bold);

function words(question, answer) {
  const picked = [...answer.picked].sort((a, b) => a - b).map((place) => question.choices[place].label);
  return [...picked, answer.other.trim()].filter(Boolean).join(", ");
}

/** The panel is a sheet. It follows the finger, then settles open or folded. `settle` also gets
    how far down it ends. */
function sheet(root, dock, head, settle) {
  const body = () => [...dock.children].filter((part) => part !== head);
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  let running = [];
  let depth = 0;
  let from = null;
  let moved = 0;
  let started = 0;
  let dragged = false;

  /** How far the open panel goes down until only its title shows. */
  function measure() {
    dock.classList.remove("folded");
    const open = dock.offsetHeight;
    dock.classList.add("folded");
    depth = Math.max(open - dock.offsetHeight, 1);
    dock.classList.remove("folded");
  }
  function place(down) {
    root.style.translate = `0 ${down}px`;
    for (const part of body()) part.style.opacity = 1 - Math.min(down / depth, 1);
  }
  function stop() {
    for (const one of running) one.cancel();
    running = [];
  }
  function clear() {
    root.style.translate = "";
    for (const part of body()) part.style.opacity = "";
  }
  const shift = () => parseFloat(getComputedStyle(root).translate.split(" ")[1]) || 0;

  function finish(fold, start) {
    const end = fold ? depth : 0;
    const timing = { duration: still.matches ? 0 : 260, easing: "cubic-bezier(0.32, 0.72, 0, 1)", fill: "forwards" };
    const opacity = (down) => 1 - Math.min(Math.max(down, 0) / depth, 1);
    const slide = root.animate({ translate: [`0 ${start}px`, `0 ${end}px`] }, timing);
    running = [slide, ...body().map((part) => part.animate({ opacity: [opacity(start), opacity(end)] }, timing))];
    slide.onfinish = () => {
      dock.classList.toggle("folded", fold);
      stop();
      clear();
    };
    settle(fold, end);
  }
  function grab() {
    const folded = dock.classList.contains("folded");
    const start = running.length ? shift() : folded ? null : 0;
    stop();
    measure();
    return start ?? depth;
  }

  head.onpointerdown = (event) => {
    if (event.button) return;
    from = { pointer: event.clientY, panel: null };
    started = event.timeStamp;
    moved = 0;
    dragged = false;
    head.setPointerCapture(event.pointerId);
  };
  head.onpointermove = (event) => {
    if (!from) return;
    moved = event.clientY - from.pointer;
    if (!dragged && Math.abs(moved) < 6) return;
    if (!dragged) from.panel = grab();
    dragged = true;
    const down = from.panel + moved;
    place(down < 0 ? down / 5 : Math.min(down, depth));
  };
  head.onpointerup = head.onpointercancel = (event) => {
    if (from && dragged) {
      const down = Math.min(from.panel + moved, depth);
      const speed = moved / Math.max(event.timeStamp - started, 1);
      const flicked = Math.abs(speed) > 0.5;
      clear();
      finish(flicked ? speed > 0 : down > depth / 2, down < 0 ? down / 5 : down);
    }
    from = null;
    if (event.type === "pointercancel") dragged = false;
  };
  head.onclick = () => {
    if (!dragged) {
      const fold = head.ariaExpanded === "true";
      finish(fold, grab());
    }
    dragged = false;
  };
}

/** It folds to one line, so the reply above it can be read on a small screen. */
export function foldingDock(root, { title, label, content, foot }, folded, settled) {
  // A new view can arrive while the old one still slides.
  for (const slide of root.getAnimations()) slide.cancel();
  root.style.translate = "";
  const head = button("dock-head", null, el("span", { textContent: title }));
  head.insertAdjacentHTML("beforeend", CARET);
  const body = el("div", { className: "dock-body" }, ...content);
  const dock = el("section", { className: "dock", ariaLabel: label }, head, body, foot);
  const settle = (value, down = 0) => {
    root.classList.toggle("folded", value);
    head.ariaExpanded = String(!value);
    settled(value, down);
  };
  dock.classList.toggle("folded", folded);
  settle(folded);
  sheet(root, dock, head, settle);
  return dock;
}

/** `api` holds readScreen, sendKey, sendAnswer, screenHtml, openTerminal, offline, report, newId and agentName. */
export function questionPanel(root, api) {
  const folded = new Set();
  const drafts = new Map();
  let session = null;
  let shown = "";
  let timer = 0;
  let reading = null;
  let screen = null;
  let pressing = false;

  const sessionId = () => `${session.host}\n${session.id}`;
  const draftId = () => `${sessionId()}\n${session.question.id}`;

  function draft() {
    const id = draftId();
    if (!drafts.has(id)) {
      const answers = session.question.questions.map(() => ({ picked: new Set(), other: "" }));
      drafts.set(id, { answers, at: 0, state: "open", error: "", request: api.newId(), byKeys: false });
    }
    return drafts.get(id);
  }

  /** The answer went out, and the client has not cleared the prompt yet. */
  function settling() {
    const sent = [...drafts].find(([id, one]) => id.startsWith(`${sessionId()}\n`) && one.state === "sent");
    return sent && Date.now() - sent[1].sentAt < SETTLES_IN ? sent[1] : null;
  }

  function mode() {
    const sent = settling();
    if (sent && (!session.question || drafts.get(draftId()) === sent)) return "sent";
    return session.question && !draft().byKeys ? "question" : "keys";
  }

  function update(next) {
    if (!next) {
      hide();
      return;
    }
    const other = !session || session.id !== next.id || session.host !== next.host;
    session = next;
    const now = mode();
    const signature = [sessionId(), session.question?.id, now, now === "question" ? draft().at : ""].join("\n");
    root.classList.toggle("offline", api.offline());
    if (signature === shown) return;
    shown = signature;
    draw(now, other);
    if (now === "sent") setTimeout(() => session && update(session), SETTLES_IN);
  }

  function hide() {
    if (!session) return;
    // Forget old answers. A question that is still open somewhere keeps its draft.
    for (const [id, one] of drafts) if (one.state === "sent") drafts.delete(id);
    session = null;
    shown = "";
    stopReading();
    root.hidden = true;
    root.replaceChildren();
  }

  const redraw = () => {
    shown = "";
    if (session) update(session);
  };

  function draw(now, fresh) {
    const hadFocus = root.contains(document.activeElement);
    stopReading();
    screen = null;
    const view = { question: drawQuestion, keys: drawKeys, sent: drawSent }[now]();
    const troll = fresh || !root.firstElementChild ? peek("awake") : root.firstElementChild;
    root.replaceChildren(troll, frame(view));
    root.hidden = false;
    root.classList.toggle("sent", now === "sent");
    if (hadFocus) root.querySelector(".dock-head").focus({ preventScroll: true });
    if (now === "keys") void read();
  }

  function frame({ title, content, foot }) {
    const id = sessionId();
    const parts = { title: plain(title), label: t("{agent} needs you", { agent: api.agentName(session) }), content, foot };
    return foldingDock(root, parts, folded.has(id), (value) => {
      folded[value ? "add" : "delete"](id);
      if (!value && screen) void read();
    });
  }

  const problem = (text) => text && el("p", { className: "dock-problem", role: "alert", textContent: text });

  /* The end of the terminal, and its keys */

  function drawKeys() {
    screen = el("pre", { className: "screen dock-screen", tabIndex: 0, ariaLabel: t("End of the terminal"), textContent: t("Reading the terminal") });
    const groups = keysFor(session).map(([group, keys]) => el(
      "div",
      { className: `key-group ${group}` },
      ...keys.map(([label, key, spoken]) => {
        const node = button("key", () => press(key), label);
        node.ariaLabel = t("Send {key}", { key: spoken || key });
        return node;
      }),
    ));
    const row = el("div", { className: "dock-keys", role: "group", ariaLabel: t("Terminal keys") }, ...groups);
    const known = session.question;
    const back = known && draft().state === "open" && button("plain", () => {
      draft().byKeys = false;
      redraw();
    }, t("Back to the choices"));
    const open = button("plain", api.openTerminal, t("Open Terminal"));
    return {
      title: known ? known.questions[0].text : t("{agent} needs you", { agent: api.agentName(session) }),
      content: [problem(known && draft().error), screen],
      foot: el("div", { className: "dock-foot keys" }, row, el("div", { className: "dock-steps" }, back, el("span"), open)),
    };
  }

  function stopReading() {
    clearTimeout(timer);
    reading?.abort();
    reading = null;
  }

  function showScreen(html) {
    if (screen.dataset.html === html) return;
    const follow = !screen.dataset.html || screen.scrollHeight - screen.scrollTop - screen.clientHeight < 4;
    screen.dataset.html = html;
    screen.innerHTML = html;
    if (follow) screen.scrollTop = screen.scrollHeight;
  }

  async function read() {
    stopReading();
    if (!session || !screen || document.hidden || folded.has(sessionId())) return;
    const here = screen;
    const abort = new AbortController();
    reading = abort;
    try {
      const text = await api.readScreen(session, abort.signal);
      if (here === screen) showScreen(api.screenHtml(text.split("\n").slice(-LAST_LINES).join("\n")));
    } catch (error) {
      if (here === screen && !abort.signal.aborted) {
        delete screen.dataset.html;
        screen.textContent = error.message || t("Could not read the terminal.");
      }
    } finally {
      if (reading === abort) {
        reading = null;
        timer = setTimeout(read, READ_EVERY);
      }
    }
  }

  async function press(key) {
    if (pressing || api.offline()) return;
    pressing = true;
    root.classList.add("busy");
    try {
      await api.sendKey(session, key);
    } catch (error) {
      api.report(error.message);
    } finally {
      pressing = false;
      root.classList.remove("busy");
      void read();
    }
  }

  /* The question itself */

  function go(at) {
    draft().at = at;
    draft().error = "";
    redraw();
  }

  function drawQuestion() {
    const { questions } = session.question;
    const { at } = draft();
    return at < questions.length ? drawOne(questions[at], at) : drawReview(questions);
  }

  function steps(next) {
    const { questions } = session.question;
    const { at } = draft();
    const back = at > 0 && button("plain", () => go(at - 1), t("Back"));
    const place = questions.length > 1 && at < questions.length ? t("{at} of {total}", { at: at + 1, total: questions.length }) : "";
    const keys = at === 0 && button("plain", () => {
      draft().byKeys = true;
      redraw();
    }, t("Terminal keys"));
    return el("div", { className: "dock-foot dock-steps" }, back || keys, el("span", { textContent: place }), next);
  }

  function drawOne(question, at) {
    const mine = draft();
    const answer = mine.answers[at];
    const alone = session.question.questions.length === 1;
    const next = button("done", () => (alone ? void send() : go(at + 1)), alone ? t("Send answer") : t("Next"));
    const choices = question.choices.map((choice, place) => {
      const node = button("choice", () => pick(place), el("i"), el("strong", { textContent: choice.label }));
      node.firstElementChild.innerHTML = CHECK;
      if (choice.description) node.append(el("span", { textContent: choice.description }));
      node.append(el("kbd", { textContent: place + 1, ariaHidden: "true" }));
      return node;
    });
    const other = el("input", {
      className: "other-line", type: "text", placeholder: t("Something else"), ariaLabel: t("Another answer: {question}", { question: question.text }),
      value: answer.other, maxLength: LONGEST_ANSWER, autocomplete: "off", enterKeyHint: alone ? "send" : "next",
    });
    function changed() {
      // A changed answer is a new answer, so it gets its own request id.
      mine.request = api.newId();
      choices.forEach((node, place) => { node.ariaPressed = String(answer.picked.has(place)); });
      next.disabled = !given(answer);
    }
    function pick(place) {
      const has = answer.picked.has(place);
      if (question.many) {
        answer.picked[has ? "delete" : "add"](place);
      } else {
        answer.picked = new Set([place]);
        answer.other = other.value = "";
      }
      changed();
    }
    other.oninput = () => {
      answer.other = other.value;
      if (!question.many && other.value.trim()) answer.picked.clear();
      changed();
    };
    other.onkeydown = (event) => {
      if (event.key === "Enter" && !isComposing(event) && !next.disabled) next.click();
    };
    changed();
    const group = el("div", { className: `choices${question.many ? " many" : ""}`, role: "group", ariaLabel: question.text }, ...choices, other);
    const hint = question.many && el("p", { className: "dock-hint", textContent: t("Pick as many as you like.") });
    return { title: question.text, content: [problem(mine.error), hint, group], foot: steps(next) };
  }

  function drawReview(questions) {
    const mine = draft();
    const rows = questions.map((question, place) =>
      button("review", () => go(place), el("span", { textContent: question.header || question.text }),
        el("strong", { textContent: words(question, mine.answers[place]) }), el("em", { textContent: t("Change") })));
    const all = button("done", () => void send(), t("Send answers"));
    return { title: t("Ready to send?"), content: [problem(mine.error), el("div", { className: "reviews" }, ...rows)], foot: steps(all) };
  }

  function drawSent() {
    return { title: t("Answer sent"), content: [], foot: null };
  }

  async function send() {
    const mine = draft();
    if (mine.state !== "open" || api.offline()) return;
    const asked = session;
    mine.state = "sending";
    mine.error = "";
    root.classList.add("busy");
    root.querySelector(".done").textContent = t("Sending");
    const answers = mine.answers.map((answer) => ({ picked: [...answer.picked].sort((a, b) => a - b), other: answer.other.trim() }));
    const result = await api.sendAnswer(asked, { questionId: asked.question.id, requestId: mine.request, answers });
    root.classList.remove("busy");
    if (result.ok) {
      mine.state = "sent";
      mine.sentAt = Date.now();
    } else if (result.uncertain) {
      // Nothing here sends it again. The person looks at the terminal and goes on there.
      mine.state = "uncertain";
      mine.byKeys = true;
      mine.error = result.message || t(UNCERTAIN);
    } else {
      mine.state = "open";
      mine.request = api.newId();
      mine.error = result.message;
    }
    const here = session?.id === asked.id && session.host === asked.host;
    if (here) redraw();
    if (here && result.uncertain) api.openTerminal();
    else if (!here && !result.ok) api.report(t("{title}: {error}", { title: asked.title || t("A session"), error: mine.error }));
  }

  document.addEventListener("visibilitychange", () => { if (screen) void read(); });
  document.addEventListener("keydown", (event) => {
    if (root.hidden || root.classList.contains("folded") || event.metaKey || event.ctrlKey || event.altKey || event.repeat) return;
    if (event.target.closest("input, textarea, .file-panel, dialog, .dialog") || !/^[1-9]$/.test(event.key)) return;
    root.querySelectorAll(".choice")[event.key - 1]?.click();
  });
  return { update };
}
