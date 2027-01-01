// Search in the open conversation. The server reads the whole transcript, and a result far
// above the loaded messages loads only the messages around it. A gap then stands between
// those and the newer ones, until you fill it.
import { t } from "./i18n.js";
import { isComposing } from "./question.js";

const MARK_MS = 2000;
/** The jump bar lies over the top of the conversation and must not cover the message. */
const TOP_ROOM = 60;
/** One open page. A new search ends only the old search of the same page. */
const READER = Math.random().toString(36).slice(2);
const ON_MAC = /mac|iphone|ipad/i.test(navigator.platform);

const el = (tag, className, text = "") => {
  const node = document.createElement(tag);
  node.className = className;
  node.textContent = text;
  return node;
};

export const gapHtml = () =>
  `<div class="chat-gap"><button class="btn history-btn" type="button" data-gap>${t("Load the messages in between")}</button></div>`;

/** Turns never join messages from the two sides of a gap. */
export function turnsAroundGap(messages, gap, build) {
  const at = gap === null ? 0 : messages.findIndex((message) => message.seq > gap);
  if (at <= 0) return build(messages);
  return [...build(messages.slice(0, at)), { gap: true }, ...build(messages.slice(at))];
}

function day(iso) {
  const date = new Date(iso || "");
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleDateString([], { year: "numeric", month: "short", day: "numeric" });
}

/** `api` holds the state of the page and the functions that show a conversation. */
export function conversationSearch(api) {
  const { ui, chat } = api;
  const $ = (selector) => document.querySelector(selector);
  const [root, field, note, toggle, list] = ["", "-text", "-note", "-toggle", "-results"]
    .map((part) => $(`#chat-search${part}`));
  const button = $("#search-btn");
  let key = "";
  let running = null;
  let filling = false;
  let offline = false;
  let counted = "";

  /** A change of height moves the end of the conversation, and the page follows only the end. */
  function resize(change) {
    const atEnd = api.nearBottom();
    change();
    if (atEnd) chat.scrollTop = chat.scrollHeight;
  }

  function say(words, failed = false) {
    note.textContent = words;
    note.classList.toggle("failed", failed);
  }

  function showList(shown) {
    list.hidden = !shown;
    toggle.hidden = !list.childElementCount;
    toggle.textContent = shown ? t("Hide results") : t("Show results");
    toggle.setAttribute("aria-expanded", String(shown));
  }

  function stop() {
    running?.abort();
    running = null;
    root.removeAttribute("aria-busy");
  }

  function clear() {
    stop();
    counted = "";
    list.replaceChildren();
    showList(false);
    say(t("Finds your words and the agent’s words, not the output of tools."));
  }

  function offlineWords() {
    return t("{host} is offline. You can search when it reconnects.", { host: api.session()?.host || "" });
  }

  function open() {
    if (!api.session() || api.main.inert || document.querySelector("dialog[open]")) return;
    if (root.hidden) {
      key = api.selectionKey();
      resize(() => { root.hidden = false; });
      button.setAttribute("aria-expanded", "true");
      clear();
      offline = false;
      api.render();
    }
    field.focus();
    field.select();
  }

  function close(refocus = true) {
    if (root.hidden) return;
    clear();
    field.value = "";
    resize(() => { root.hidden = true; });
    button.setAttribute("aria-expanded", "false");
    if (refocus) (button.offsetParent ? button : $("#tools-toggle")).focus();
  }

  /** Runs with each draw of the page, so a change of the session ends the search at once. */
  function sync() {
    const session = api.session();
    button.disabled = !session;
    if (root.hidden) return;
    if (key !== api.selectionKey() || !session) {
      close(false);
      return;
    }
    const gone = api.offline(session);
    if (gone === offline) return;
    offline = gone;
    if (gone) stop();
    say(gone ? offlineWords() : counted || t("Finds your words and the agent’s words, not the output of tools."), gone);
  }

  /** Ask the server, or give nothing when a newer request or another session took over. */
  async function ask(path, values) {
    stop();
    const request = new AbortController();
    running = request;
    root.setAttribute("aria-busy", "true");
    const query = new URLSearchParams(values);
    try {
      const response = await fetch(
        `/api/sessions/${encodeURIComponent(ui.selectedId)}/search${path}?${query}&${api.hostQuery(ui.selectedId)}`,
        { cache: "no-store", signal: request.signal },
      );
      const data = await response.json().catch(() => ({}));
      if (running !== request) return null;
      if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
      return data;
    } catch (error) {
      if (running !== request) return null;
      throw error;
    } finally {
      if (running === request) stop();
    }
  }

  function writer(result) {
    if (result.kind === "compact") return t("Context compacted");
    if (result.from) return result.from;
    return result.role === "user" ? t("You") : api.agentName(api.session()?.runtime);
  }

  function row(result) {
    const item = el("li", "");
    const press = el("button", "chat-search-result");
    press.type = "button";
    const head = el("span", "chat-search-head");
    const time = el("time", "", [day(result.ts), api.clock(result.ts)].filter(Boolean).join(" "));
    head.append(el("strong", "", writer(result)), time);
    const words = el("span", "chat-search-words", result.before);
    words.append(el("mark", "", result.match), result.after);
    press.append(head, words);
    press.addEventListener("click", () => void jump(result.seq, press));
    item.append(press);
    return item;
  }

  function countWords({ results, total, complete }, text) {
    const words = [];
    if (!total) words.push(t("No message has “{text}”.", { text }));
    else if (total > results.length) words.push(t("The newest {shown} of {total} messages", { shown: results.length, total }));
    else words.push(total === 1 ? t("1 message") : t("{count} messages", { count: total }));
    if (!complete) words.push(t("This conversation is very long, so only its newer part was searched."));
    return words.join(total ? ". " : " ");
  }

  async function find() {
    const text = field.value.trim();
    clear();
    if (!text) return;
    if (offline) {
      say(offlineWords(), true);
      return;
    }
    say(t("Searching the whole conversation"));
    try {
      const data = await ask("", { q: text, reader: READER });
      if (!data) return;
      counted = countWords(data, text);
      say(counted);
      list.replaceChildren(...data.results.map(row));
      list.scrollTop = 0;
      showList(data.results.length > 0);
    } catch (error) {
      say(t("The search failed. {reason}", { reason: t(error.message) }), true);
    }
  }

  const loaded = (seq) => api.messagesReady(ui.selectedId) && ui.messages.some((message) => message.seq === seq);

  /** The newest messages without a break. The stream adds to these. */
  const newest = () => (ui.gapAfter === null ? ui.messages : ui.messages.filter((message) => message.seq > ui.gapAfter));

  function redraw() {
    ui.chatStructure = "";
    ui.chatToolState = "";
    api.render();
  }

  /** Put the messages around a result above the newest ones, in place of the last such part. */
  function place(data) {
    const tail = newest();
    const first = tail.length ? tail[0].seq : Infinity;
    const part = data.messages.filter((message) => message.seq < first);
    if (!part.length) return;
    ui.messages = part.concat(tail);
    ui.gapAfter = part.at(-1).seq < first - 1 ? part.at(-1).seq : null;
    ui.earliest = data.earliestSeq;
    ui.hasEarlier = Boolean(data.hasEarlier);
    ui.earlierFailed = false;
  }

  function reveal(seq) {
    ui.anchorUser = false;
    ui.earlierAnchor = null;
    ui.scrollBottom = false;
    // The match can be in the folded part of a long message.
    ui.expandedUsers.add(`user-${ui.selectedId}-${seq}`);
    redraw();
    const find = () => chat.querySelector(
      `.turn.user[data-seq="${seq}"], .message-text[data-seq="${seq}"], .compacted[data-key="compact-${seq}"]`,
    );
    if (!find()) return false;
    // The page keeps an open part open when it draws the conversation again.
    if (find().matches("details")) find().open = true;
    const align = (first) => {
      const node = find();
      if (!node || (!first && ui.userScroll)) return;
      const delta = node.getBoundingClientRect().top - chat.getBoundingClientRect().top - TOP_ROOM;
      if (Math.abs(delta) > 1) chat.scrollTop += delta;
    };
    align(true);
    // Pictures and code colours change the height after the first draw.
    for (const wait of [80, 220, 420]) setTimeout(align, wait);
    const marked = find();
    marked.classList.add("search-hit");
    setTimeout(() => marked.classList.remove("search-hit"), MARK_MS);
    return true;
  }

  async function jump(seq, press) {
    list.querySelector("[aria-current]")?.removeAttribute("aria-current");
    press.setAttribute("aria-current", "true");
    try {
      if (!loaded(seq)) {
        say(t("Loading the message"));
        const data = await ask("/around", { seq });
        if (!data) return;
        place(data);
      }
      if (!loaded(seq)) throw new Error("The conversation has changed. Search again.");
      say(counted);
      showList(false);
      toggle.focus({ preventScroll: true });
      if (!reveal(seq)) throw new Error("The conversation has changed. Search again.");
    } catch (error) {
      say(t("Could not open the message. {reason}", { reason: t(error.message) }), true);
    }
  }

  /** Load what follows the part above the gap, until it meets the newest messages. */
  async function fill(press) {
    if (filling || ui.gapAfter === null) return;
    const [from, started] = [ui.gapAfter, api.selectionKey()];
    filling = true;
    press.disabled = true;
    try {
      const response = await fetch(
        `/api/sessions/${encodeURIComponent(ui.selectedId)}/search/around?seq=${from}&${api.hostQuery(ui.selectedId)}`,
        { cache: "no-store" },
      );
      const data = await response.json().catch(() => ({}));
      if (started !== api.selectionKey() || ui.gapAfter !== from) return;
      if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
      const tail = newest();
      const more = data.messages.filter((message) => message.seq > from && message.seq < tail[0].seq);
      const last = more.at(-1)?.seq ?? tail[0].seq;
      ui.earlierAnchor = api.captureEarlierAnchor();
      ui.messages = ui.messages.filter((message) => message.seq <= from).concat(more, tail);
      ui.gapAfter = last < tail[0].seq - 1 ? last : null;
      redraw();
    } catch (error) {
      press.textContent = t("Could not load the messages. {reason}", { reason: t(error.message) });
    } finally {
      filling = false;
      press.disabled = false;
    }
  }

  $("#chat-search-form").addEventListener("submit", (event) => {
    event.preventDefault();
    void find();
  });
  toggle.addEventListener("click", () => showList(list.hidden));
  $("#chat-search-close").addEventListener("click", () => close());
  button.addEventListener("click", () => (root.hidden ? open() : close()));
  $("#search-item").addEventListener("click", () => {
    api.menu.hidePopover();
    open();
  });
  root.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || isComposing(event)) return;
    event.preventDefault();
    event.stopPropagation();
    close();
  });
  chat.addEventListener("click", (event) => {
    const press = event.target.closest("[data-gap]");
    if (press) void fill(press);
  });
  // The browser keeps its own find, which has no Shift.
  document.addEventListener("keydown", (event) => {
    const chord = (ON_MAC ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey) && event.shiftKey && !event.altKey;
    if (!chord || event.key.toLowerCase() !== "f" || event.defaultPrevented) return;
    event.preventDefault();
    open();
  });

  return { sync };
}
