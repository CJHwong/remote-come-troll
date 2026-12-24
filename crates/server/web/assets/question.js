// The panel that takes the place of the message box while an agent waits for you.
// It shows the agent's question with its choices. For a prompt that the server cannot
// read, such as a permission request, it shows the end of the terminal and its keys.
import { peek } from "./troll.js";

const KEYS = [
  ["Esc", "Escape"], ["Tab", "Tab"], ["1", "1"], ["2", "2"], ["3", "3"],
  ["↑", "Up"], ["↓", "Down"], ["Enter", "Enter"],
];
const READ_EVERY = 1500;
const LAST_LINES = 60;
/** The agent's own hook clears the prompt soon after the answer. */
const SETTLES_IN = 6000;
/** The server takes 2,000 bytes. A Chinese character is 3. */
const LONGEST_ANSWER = 600;
const UNCERTAIN = "The answer may be incomplete. Check the terminal before you continue.";
const CHECK = '<svg viewBox="0 0 20 20" aria-hidden="true"><path d="M4.5 10.5l3.6 3.6 7.4-8"/></svg>';
const CARET = '<svg viewBox="0 0 20 20" aria-hidden="true"><path d="M5 7.5l5 5 5-5"/></svg>';

function el(tag, props = {}, ...children) {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children.filter(Boolean));
  return node;
}
const button = (className, onclick, ...children) => el("button", { type: "button", className, onclick }, ...children);
const given = (answer) => answer.picked.size > 0 || Boolean(answer.other.trim());

/** A heading shows the words, not the Markdown around them. */
const plain = (text) => text.replace(/`([^`]+)`|\*\*([^*]+)\*\*/g, (_, code, bold) => code ?? bold);

function words(question, answer) {
  const picked = [...answer.picked].sort((a, b) => a - b).map((place) => question.choices[place].label);
  return [...picked, answer.other.trim()].filter(Boolean).join(", ");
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

  /** It folds to one line, so the reply above it can be read on a small screen. */
  function frame({ title, content, foot }) {
    const head = button("dock-head", null, el("span", { textContent: plain(title) }));
    head.insertAdjacentHTML("beforeend", CARET);
    const dock = el(
      "section",
      { className: "dock", ariaLabel: `${api.agentName(session)} needs you` },
      head,
      el("div", { className: "dock-body" }, ...content),
      foot,
    );
    const id = sessionId();
    const fold = (value) => {
      folded[value ? "add" : "delete"](id);
      dock.classList.toggle("folded", value);
      root.classList.toggle("folded", value);
      head.ariaExpanded = String(!value);
      if (!value && screen) void read();
    };
    fold(folded.has(id));
    let from = null;
    let dragged = false;
    head.onpointerdown = (event) => {
      from = event.clientY;
      dragged = false;
      head.setPointerCapture(event.pointerId);
    };
    head.onpointermove = (event) => {
      const moved = from === null ? 0 : event.clientY - from;
      if (dragged || Math.abs(moved) < 28) return;
      dragged = true;
      fold(moved > 0);
    };
    head.onpointerup = head.onpointercancel = () => { from = null; };
    head.onclick = () => {
      if (!dragged) fold(!dock.classList.contains("folded"));
      dragged = false;
    };
    return dock;
  }

  const problem = (text) => text && el("p", { className: "dock-problem", role: "alert", textContent: text });

  /* The end of the terminal, and its keys */

  function drawKeys() {
    screen = el("pre", { className: "screen dock-screen", tabIndex: 0, ariaLabel: "End of the terminal", textContent: "Reading the terminal..." });
    const keys = KEYS.map(([label, key]) => {
      const node = button("btn", () => press(key), label);
      node.ariaLabel = `Send ${key}`;
      return node;
    });
    const row = el("div", { className: "dock-keys", role: "group", ariaLabel: "Terminal keys" }, ...keys);
    const known = session.question;
    const back = known && draft().state === "open" && button("plain", () => {
      draft().byKeys = false;
      redraw();
    }, "Back to the choices");
    const open = button("plain", api.openTerminal, "Open Terminal");
    return {
      title: known ? known.questions[0].text : `${api.agentName(session)} needs you`,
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
        screen.textContent = error.message || "Could not read the terminal.";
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
    const back = at > 0 && button("plain", () => go(at - 1), "Back");
    const place = questions.length > 1 && at < questions.length ? `${at + 1} of ${questions.length}` : "";
    const keys = at === 0 && button("plain", () => {
      draft().byKeys = true;
      redraw();
    }, "Terminal keys");
    return el("div", { className: "dock-foot dock-steps" }, back || keys, el("span", { textContent: place }), next);
  }

  function drawOne(question, at) {
    const mine = draft();
    const answer = mine.answers[at];
    const alone = session.question.questions.length === 1;
    const next = button("done", () => (alone ? void send() : go(at + 1)), alone ? "Send answer" : "Next");
    const choices = question.choices.map((choice, place) => {
      const node = button("choice", () => pick(place), el("i"), el("strong", { textContent: choice.label }));
      node.firstElementChild.innerHTML = CHECK;
      if (choice.description) node.append(el("span", { textContent: choice.description }));
      node.append(el("kbd", { textContent: place + 1, ariaHidden: "true" }));
      return node;
    });
    const other = el("input", {
      className: "other-line", type: "text", placeholder: "Something else", ariaLabel: `Another answer: ${question.text}`,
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
      if (event.key === "Enter" && !event.isComposing && !next.disabled) next.click();
    };
    changed();
    const group = el("div", { className: `choices${question.many ? " many" : ""}`, role: "group", ariaLabel: question.text }, ...choices, other);
    const hint = question.many && el("p", { className: "dock-hint", textContent: "Pick as many as you like." });
    return { title: question.text, content: [problem(mine.error), hint, group], foot: steps(next) };
  }

  function drawReview(questions) {
    const mine = draft();
    const rows = questions.map((question, place) =>
      button("review", () => go(place), el("span", { textContent: question.header || question.text }),
        el("strong", { textContent: words(question, mine.answers[place]) }), el("em", { textContent: "Change" })));
    const all = button("done", () => void send(), "Send answers");
    return { title: "Ready to send?", content: [problem(mine.error), el("div", { className: "reviews" }, ...rows)], foot: steps(all) };
  }

  function drawSent() {
    return { title: "Answer sent", content: [], foot: null };
  }

  async function send() {
    const mine = draft();
    if (mine.state !== "open" || api.offline()) return;
    const asked = session;
    mine.state = "sending";
    mine.error = "";
    root.classList.add("busy");
    root.querySelector(".done").textContent = "Sending...";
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
      mine.error = result.message || UNCERTAIN;
    } else {
      mine.state = "open";
      mine.request = api.newId();
      mine.error = result.message;
    }
    const here = session?.id === asked.id && session.host === asked.host;
    if (here) redraw();
    if (here && result.uncertain) api.openTerminal();
    else if (!here && !result.ok) api.report(`${asked.title || "A session"}: ${mine.error}`);
  }

  document.addEventListener("visibilitychange", () => { if (screen) void read(); });
  document.addEventListener("keydown", (event) => {
    if (root.hidden || root.classList.contains("folded") || event.metaKey || event.ctrlKey || event.altKey || event.repeat) return;
    if (event.target.closest("input, textarea, .file-panel, dialog, .dialog") || !/^[1-9]$/.test(event.key)) return;
    root.querySelectorAll(".choice")[event.key - 1]?.click();
  });
  return { update };
}
