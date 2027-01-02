import { releasePreview } from "./image-viewer.js";
import { attachmentDrafts } from "./attachments.js";
import { ansiHtml } from "./terminal-colors.js";
import { agentClass, agentIcon, agentKind, agentMark, agentName, renameCommand } from "./agents.js";
import { terminalKeyboard } from "./terminal-keyboard.js";
import { shamanSettings } from "./shaman.js";
import { startUsage } from "./usage.js";
import { connection } from "./connection.js";
import * as outbox from "./outbox.js";
import { startCushions } from "./cushion.js";
import * as panelMotion from "./panel-motion.js";
import { largeScreen, panelBorder } from "./panel-border.js";
import { isComposing, questionPanel } from "./question.js";
import { heldPanel, LAST_STEP } from "./held.js";
import { sessionName } from "./session-name.js";
import { keepSelectionInside } from "./selection.js";
import { conversationSearch, gapHtml, turnsAroundGap } from "./search.js";
import { besideFile, fileView } from "./file-view.js";
import { face, figure, miner, peek } from "./troll.js";
import { currentLanguage, initLanguage, languagePreference, setLanguagePreference, t } from "./i18n.js";

initLanguage();

const DOT_LABEL = {
  working: "Working", attention: "Unread reply", ready: "Ready", failed: "Failed",
  interrupted: "Interrupted", closed: "Closed", unknown: "Unknown",
};

function dotState(session) {
  if (Object.hasOwn(DOT_LABEL, session?.dotState)) return session.dotState;
  switch (session?.status) {
    case "busy": return "working";
    case "needs_you": return "attention";
    case "idle": return "ready";
    default: return "unknown";
  }
}

function needsTerminalInput(session) {
  if (typeof session?.needsInput === "boolean") return session.needsInput;
  return session?.status === "needs_you";
}

function stateLabel(session) {
  if (needsTerminalInput(session)) return t("Needs you");
  return t(DOT_LABEL[dotState(session)]);
}

const state = {
  role: "",
  sessions: [],
  selected: null,
  serverTime: 0,
  tmuxAvailable: true,
  discoveryError: "",
  remoteErrors: {},
  remoteLoading: [],
  hosts: [],
  starters: [],
  connect: null,
};
// The menu bar fallback opens the console at the session that has no terminal.
const launchSelection = { session: "", host: "" };

const ui = {
  selectedId: null,
  // The machine of the selected session. One session id can exist on two machines.
  selectedHost: "",
  messages: [],
  after: 0,
  since: 0,
  pending: null,
  pendingTimer: null,
  sending: null,
  drafts: new Map(),
  draftKey: "",
  events: null,
  pollTimer: null,
  polling: false,
  failures: 0,
  sidebarOpen: false,
  emptyMenuShown: false,
  connectOpen: false,
  connectRevision: 0,
  connectView: "",
  rotateOpen: false,
  connectTimer: null,
  revealed: false,
  sessionsSignature: "",
  loaded: false,
  selectedThreadId: null,
  chatStructure: "",
  scrollBottom: false,
  anchorUser: false,
  railTurns: [],
  railTicks: [],
  railSignature: "",
  railHideTimer: null,
  railHover: false,
  railDrag: null,
  railDragMoved: false,
  userScroll: false,
  userScrollTimer: null,
  railFrame: 0,
  settleToken: 0,
  earlierAnchor: null,
  earliest: 0,
  hasEarlier: false,
  earlierLoading: false,
  // The last message before a gap: a search result was far above the loaded messages.
  gapAfter: null,
  // The stream brought the messages from here on. Older ones never confirm a send.
  liveFrom: 0,
  // After a failure only the button asks again, because each scroll step would repeat the toast.
  earlierFailed: false,
  renderedSessionKey: null,
  renderedMessages: [],
  renderedTurnCount: 0,
  messagesSessionId: null,
  expandedUsers: new Set(),
  fileRequest: 0,
  fileChecks: new Map(),
  fileCheckTimer: null,
  fileCheckFailures: new Map(),
  fileCheckInFlight: false,
  filePrefetching: false,
  filePrefetchSession: null,
  filePrefetchToken: 0,
  taskOutputs: new Map(),
  taskOpen: new Set(),
  taskLoading: new Set(),
  loadingTimer: null,
  loadingStartedAt: 0,
  refreshKey: "",
  refreshTimer: null,
  sending: new Set(),
  confirmed: false,
  folderOpen: false,
  folderRequest: 0,
  folderPath: "",
  folderParent: null,
  newSessionRequest: 0,
};

const storage = {
  get(key) {
    try {
      return localStorage.getItem(key);
    } catch {
      return null;
    }
  },
  set(key, value) {
    try {
      localStorage.setItem(key, value);
    } catch {
      /* private mode */
    }
  },
  remove(key) {
    try {
      localStorage.removeItem(key);
    } catch {
      /* private mode */
    }
  },
  keys() {
    try {
      return Object.keys(localStorage);
    } catch {
      return [];
    }
  },
};

const $ = (selector, root = document) => root.querySelector(selector);

const el = (tag, className = "", text = null) => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== null) node.textContent = text;
  return node;
};

const ESCAPES = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };
const escapeHtml = (value) => String(value ?? "").replace(/[&<>"']/g, (char) => ESCAPES[char]);

/* Messages from other agents. Each program can write any name into one, so all of its words
   are shown as text. */

/** The same rules as plain() in envelope.rs, so a listed name equals the name in a message. */
const nameInMessage = (title) => {
  const readable = String(title || "").replace(/[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g, "");
  const words = readable.split(/[\p{Cc}\s"()[\]]+/u).map((word) => word.replace(/^@+/, "")).filter(Boolean);
  return [...words.join(" ")].slice(0, 60).join("").trimEnd() || "no name";
};

/** The session that wrote the message. The message has no id of it, so only one clear match counts. */
function senderOf({ title, agent, host }) {
  const matches = state.sessions.filter((session) => !sameSelection(session) && groupOf(session) === host
    && session.runtime === agent.toLowerCase() && nameInMessage(session.title) === title);
  return matches.length === 1 ? matches[0] : null;
}

function senderHtml(from) {
  const details = [
    agentKind(from.agent) ? "" : from.agent,
    from.host === "Local" ? "" : t("on {host}", { host: from.host }),
    // These words stay on one line.
    from.step > 1 ? t("step {step} of {last}", { step: from.step, last: LAST_STEP }) : "",
  ].filter(Boolean).join(", ");
  const words = `<strong>${escapeHtml(from.title)}</strong><span>${escapeHtml(t("wrote this, not you"))}${details ? ` (${escapeHtml(details)})` : ""}</span>`;
  const arrow = '<svg class="chev" viewBox="0 0 20 20" aria-hidden="true"><path d="M7 5l6 5-6 5"/></svg>';
  const link = senderOf(from) ? `title="${escapeHtml(t("Open this session"))}"` : "disabled";
  return `<button type="button" class="sender" ${link}>${agentMark(from.agent)}<span class="sender-words">${words}</span>${arrow}</button>`;
}

/** During a switch the last conversation still shows, but its messages are gone. */
function sessionBehind(sender) {
  const { seq } = sender.closest(".bubble").dataset;
  const message = ui.messages.find((item) => String(item.seq) === seq);
  return message?.from ? senderOf(message.from) : null;
}

/** The list changes, so a sender can come or go while its message stays. */
function linkSenders() {
  for (const sender of chatInner.querySelectorAll(".sender")) {
    sender.disabled = !sessionBehind(sender);
    sender.title = sender.disabled ? "" : t("Open this session");
  }
}

const FILE_EXTENSIONS = new Set(
  "md js css json jsonl py sh toml yaml yml txt html ts tsx jsx go rs c h java rb php sql log csv ini conf cfg png jpg jpeg gif webp svg bmp ico avif".split(" "),
);

const cleanFilePath = (value) =>
  value
    .trim()
    .replace(/^@/, "")
    .replace(/^\.\//, "");

const FILE_AT_LINE = /^(.+\.[A-Za-z][A-Za-z0-9]{0,7}):(\d+)(?::\d+)?$/;

const splitFilePath = (value) => {
  const base = cleanFilePath(value);
  const match = FILE_AT_LINE.exec(base);
  return match ? { path: match[1], line: Number(match[2]) } : { path: base, line: 0 };
};

const isFilePath = (value) => {
  const text = splitFilePath(value).path;
  if (!text || text.length > 300 || /[\s;|&<>]/.test(text)) return false;
  if (/^(https?:|mailto:)/i.test(text)) return false;
  const extension = /\.([A-Za-z][A-Za-z0-9]{0,7})$/.exec(text);
  if (!extension || !FILE_EXTENSIONS.has(extension[1].toLowerCase())) return false;
  return text.includes("/") || /^[\w.-]+\.[A-Za-z][A-Za-z0-9]{0,7}$/.test(text);
};

const PATH_EDGE = /^([([{<"'`]*)([\s\S]*?)([)\]}>"'`,.;:!?]*)$/;

function userTextHtml(text, imageCount) {
  return String(text ?? "")
    .split(imageCount ? /(\[Image #\d+\]|\s+)/ : /(\s+)/)
    .map((token) => {
      if (!token || /^\s+$/.test(token)) return escapeHtml(token);
      const number = imageCount && Number(/^\[Image #(\d+)\]$/.exec(token)?.[1]);
      if (number > 0 && number <= imageCount) {
        return `<button type="button" class="image-ref" data-index="${number - 1}" aria-label="${escapeHtml(t("View image {number}", { number }))}" aria-haspopup="dialog">${escapeHtml(t("Image {number}", { number }))}</button>`;
      }
      const match = PATH_EDGE.exec(token);
      if (!match) return escapeHtml(token);
      const lead = match[1];
      const core = match[2];
      const trail = match[3];
      if (!isFilePath(core)) return escapeHtml(token);
      const file = splitFilePath(core);
      return escapeHtml(lead) + fileButton(file, `<code>${escapeHtml(core)}</code>`) + escapeHtml(trail);
    })
    .join("");
}

const INLINE_MARKDOWN = /`([^`\n]+)`|(!?)\[([^\]\n]*)\]\((?:<([^<>\n]+)>|([^\s()]+))\)|\*\*([^*\n]+)\*\*/g;

function fileButton(file, labelHtml, picture = false) {
  return `<button type="button" class="file-link pending" tabindex="-1"${picture ? ' data-picture="1"' : ""} data-path="${escapeHtml(file.path)}" data-line="${file.line || ""}">${labelHtml}</button>`;
}

function namedLinkFile(destination) {
  if (/^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(destination)) return null;
  const file = splitFilePath(destination);
  const extension = /\.([A-Za-z0-9]+)$/.exec(file.path);
  return extension && file.path.length <= 1000 && FILE_EXTENSIONS.has(extension[1].toLowerCase()) ? file : null;
}

function namedLinkHtml(label, destination, picture = false) {
  const labelHtml = inlineMarkdown(label || destination.split("/").pop(), true);
  if (/^https?:\/\//i.test(destination)) {
    return `<a href="${escapeHtml(destination)}" target="_blank" rel="noreferrer noopener">${labelHtml}</a>`;
  }
  const file = namedLinkFile(destination);
  if (file) return fileButton(file, labelHtml, picture);
  return `${labelHtml} (<code>${escapeHtml(destination)}</code>)`;
}

// Claude Code, Codex and Pi run a prompt that starts with "! " as a shell command.
const SHELL_COMMAND = /^!\s+\S/;

function shellCommand(text) {
  const trimmed = text.trim();
  return SHELL_COMMAND.test(trimmed) ? trimmed : "";
}

function runCommandButton(code) {
  return `<button type="button" class="run-command" data-command="${escapeHtml(code)}" aria-label="${escapeHtml(t("Run command: {command}", { command: code.replace(/^!\s+/, "") }))}"><span class="run-icon" aria-hidden="true">▶</span><code>${escapeHtml(code)}</code></button>`;
}

function inlineMarkdown(text, inLabel = false, runCommands = false) {
  let html = "";
  let last = 0;
  for (const match of text.matchAll(INLINE_MARKDOWN)) {
    html += escapeHtml(text.slice(last, match.index));
    const [whole, code, bang, label, enclosed, bare, bold] = match;
    if (code !== undefined) {
      const command = runCommands && !inLabel ? shellCommand(code) : "";
      if (command) {
        html += runCommandButton(command);
      } else {
        const codeHtml = `<code>${escapeHtml(code)}</code>`;
        html += !inLabel && isFilePath(code) ? fileButton(splitFilePath(code), codeHtml) : codeHtml;
      }
    } else if (bold !== undefined) {
      html += `<strong>${inlineMarkdown(bold, inLabel, runCommands)}</strong>`;
    } else if (!bang && !label) {
      html += escapeHtml(whole);
    } else {
      html += namedLinkHtml(label, enclosed ?? bare, Boolean(bang));
    }
    last = match.index + match[0].length;
  }
  return html + escapeHtml(text.slice(last));
}

function isTableSeparator(line) {
  return /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)+\|?\s*$/.test(line);
}

/** A bar splits cells, except one that is escaped or inside inline code. */
function splitRow(line) {
  const cells = [""];
  for (const [part] of line.trim().matchAll(/(`+)(?!`).*?[^`]\1(?!`)|\\\||\||[^`|\\]+|[\s\S]/g)) {
    if (part === "|") cells.push("");
    else cells[cells.length - 1] += part.replaceAll("\\|", "|");
  }
  if (!cells[0].trim()) cells.shift();
  if (cells.length && !cells.at(-1).trim()) cells.pop();
  return cells.map((cell) => cell.trim());
}

/** One or more numbers with a short unit: 1,204 or 12.5% or 8m 40s. A date or a version is not one. */
const QUANTITY = /^([-+−~$]?\d[\d,]*(\.\d+)?\s?(%|[a-zµ]{1,3})?(\s+|$))+$/i;

/** What the separator row asks for. Without that, a column of quantities lines up on the right. */
function columnAlign(mark, cells, index) {
  if (/^:-+:$/.test(mark)) return "center";
  if (/^-+:$/.test(mark)) return "right";
  const filled = cells.filter(Boolean);
  return index > 0 && !mark.startsWith(":") && filled.length && filled.every((cell) => QUANTITY.test(cell)) ? "right" : "";
}

/** Only a long text needs a least width. Short cells may share a narrow screen. */
const LONG_CELL = 24;
/** With more columns than this, a table may be wider than the text around it. */
const TEXT_WIDE_COLUMNS = 5;

function tableHtml(lines, start, runCommands = false) {
  const head = splitRow(lines[start]);
  let index = start + 2;
  const rows = [];
  while (index < lines.length && lines[index].includes("|") && lines[index].trim()) {
    rows.push(splitRow(lines[index]));
    index += 1;
  }
  const marks = splitRow(lines[start + 1]);
  const aligns = head.map((_, column) =>
    columnAlign(marks[column] || "", rows.map((row) => row[column] || ""), column));
  const cellHtml = (tag, cell, column) => {
    const align = aligns[column] ? ` data-align="${aligns[column]}"` : "";
    const long = tag === "td" && cell.length > LONG_CELL ? ' class="long"' : "";
    return `<${tag}${align}${long}>${inlineMarkdown(cell, false, runCommands)}</${tag}>`;
  };
  const cells = (tag, row) =>
    head.concat(row.slice(head.length)).map((_, column) => cellHtml(tag, row[column] || "", column)).join("");
  return {
    html: `<div class="table-wrap${head.length > TEXT_WIDE_COLUMNS ? " wide" : ""}"><table class="data"><thead><tr>${cells("th", head)}</tr></thead><tbody>${rows
      .map((row) => `<tr>${cells("td", row)}</tr>`)
      .join("")}</tbody></table></div>`,
    next: index,
  };
}

/// Quotes inside quotes stop here, so a file of ">" cannot exhaust the stack.
const MAX_QUOTE_DEPTH = 4;

function proseHtml(text, quoted = 0, runCommands = false) {
  if (!text || !text.trim()) return "";
  const lines = text.split("\n");
  const blocks = [];
  let paragraph = [];
  let list = null;

  const flushParagraph = () => {
    if (!paragraph.length) return;
    blocks.push(`<p>${inlineMarkdown(paragraph.join(" "), false, runCommands)}</p>`);
    paragraph = [];
  };
  const flushList = () => {
    if (!list) return;
    const items = list.items
      .map((item) => {
        const depth = item.depth > 1 ? ` class="depth-${item.depth}"` : "";
        return `<li${depth}>${inlineMarkdown(item.text, false, runCommands)}</li>`;
      })
      .join("");
    blocks.push(`<${list.tag}>${items}</${list.tag}>`);
    list = null;
  };
  const flush = () => {
    flushParagraph();
    flushList();
  };

  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    if (!line.trim()) {
      flush();
      continue;
    }
    if (line.includes("|") && index + 1 < lines.length && isTableSeparator(lines[index + 1])) {
      flush();
      const table = tableHtml(lines, index, runCommands);
      blocks.push(table.html);
      index = table.next - 1;
      continue;
    }
    if (quoted < MAX_QUOTE_DEPTH && /^\s{0,3}>/.test(line)) {
      flush();
      const inside = [];
      while (index < lines.length && /^\s{0,3}>/.test(lines[index])) {
        inside.push(lines[index].replace(/^\s{0,3}> ?/, ""));
        index += 1;
      }
      index -= 1;
      blocks.push(`<blockquote>${proseHtml(inside.join("\n"), quoted + 1, runCommands)}</blockquote>`);
      continue;
    }
    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading) {
      flush();
      blocks.push(`<div class="md-h md-h${Math.min(3, heading[1].length)}">${inlineMarkdown(heading[2], false, runCommands)}</div>`);
      continue;
    }
    if (/^\s*(?:-{3,}|\*{3,})\s*$/.test(line)) {
      flush();
      blocks.push("<hr>");
      continue;
    }
    const bullet = /^(\s*)[-*+]\s+(.*)$/.exec(line);
    const ordered = /^(\s*)\d+[.)]\s+(.*)$/.exec(line);
    const marker = bullet || ordered;
    if (marker) {
      flushParagraph();
      const tag = bullet ? "ul" : "ol";
      if (!list || list.tag !== tag) {
        flushList();
        list = { tag, items: [] };
      }
      const indent = marker[1].replace(/\t/g, "  ").length;
      list.items.push({ text: marker[2], depth: Math.min(3, Math.floor(indent / 2) + 1) });
      continue;
    }
    if (list && /^\s{2,}\S/.test(line)) {
      list.items[list.items.length - 1].text += ` ${line.trim()}`;
      continue;
    }
    flushList();
    paragraph.push(line.trim());
  }
  flush();

  return blocks.length ? `<div class="prose">${blocks.join("")}</div>` : "";
}

// The first word after the backticks names the language. Words after it, such as
// title="lib.rs", are dropped, but only on a line of their own: a one-line fence
// like ```ls -la``` keeps its text, as it always did.
const FENCE = /```([A-Za-z0-9_+-]*)(?:(?:[ \t][^\n`]*)?\n)?([\s\S]*?)```/g;

function codeBlockHtml(language, source) {
  const attr = language ? ` data-lang="${escapeHtml(language)}"` : "";
  return `<div class="code-block"${attr}><div class="code-head"><span class="code-lang">${escapeHtml(language || "text")}</span><button type="button" class="code-copy">${escapeHtml(t("Copy"))}</button></div><pre><code>${escapeHtml(source)}</code></pre></div>`;
}

function richTextHtml(text, runCommands = false) {
  const parts = String(text ?? "").split(FENCE);
  let html = "";
  for (let index = 0; index < parts.length; index += 3) {
    html += proseHtml(parts[index] || "", 0, runCommands);
    if (index + 2 < parts.length) {
      const language = (parts[index + 1] || "").toLowerCase();
      html += codeBlockHtml(language, (parts[index + 2] || "").replace(/\n$/, ""));
    }
  }
  return html;
}

// The bundled highlight.js has no name for these, but a close grammar fits.
const LANGUAGE_ALIASES = { zsh: "bash", jsonc: "json" };

const MAX_PROSE_HIGHLIGHT_CHARS = 20_000;

function highlightCodeBlocks(root = chatInner) {
  if (!window.hljs) return;
  for (const block of root.querySelectorAll(".code-block[data-lang]")) {
    const code = block.querySelector("code");
    if (!code || code.classList.contains("hljs")) continue;
    const source = code.textContent || "";
    if (!source || source.length > MAX_PROSE_HIGHLIGHT_CHARS) continue;
    const language = LANGUAGE_ALIASES[block.dataset.lang] || block.dataset.lang;
    if (!window.hljs.getLanguage(language)) continue;
    try {
      code.innerHTML = window.hljs.highlight(source, {
        language,
        ignoreIllegals: true,
      }).value;
      code.classList.add("hljs");
    } catch {
      code.textContent = source;
      code.classList.remove("hljs");
    }
  }
}

const projectName = (cwd) => {
  const parts = String(cwd || "").split("/").filter(Boolean);
  return parts.length ? parts[parts.length - 1] : "";
};

function relativeTime(ms) {
  if (!ms) return "";
  const seconds = Math.max(0, (Date.now() - ms) / 1000);
  if (seconds < 60) return t("{seconds}s", { seconds: Math.round(seconds) });
  if (seconds < 3600) return t("{minutes}m", { minutes: Math.round(seconds / 60) });
  if (seconds < 86400) return t("{hours}h", { hours: Math.round(seconds / 3600) });
  return t("{days}d", { days: Math.round(seconds / 86400) });
}

function formatBytes(value) {
  const size = Number(value) || 0;
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${Math.round(size / 1024)} KB`;
  return `${(size / (1024 * 1024)).toFixed(1)} MB`;
}

function clock(iso) {
  if (!iso) return "";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

function toolState(status) {
  if (status === "error") return t("Failed");
  if (status === "running") return t("Running");
  if (status === "stopped") return t("Stopped");
  return "";
}

const groupOf = (session) => (session.host && session.host !== "Local" ? session.host : "Local");

const app = $("#app");
const mainEl = $(".main");
const threadsEl = $("#threads");
const threadsScroll = $("#threads-scroll");
const focusGlide = $("#focus-glide");
const lightAbove = $("#light-above");
const lightBelow = $("#light-below");
const brandEl = $("#brand");
const usageEl = $("#usage");
const settingsDialog = $("#settings-dialog");
const configErrorEl = $("#config-error");
const titleEl = $("#title");
const metaEl = $("#meta");
const headMark = $("#head-mark");
const hostEl = $("#host");
const jumpUserBtn = $("#jump-user");
const jumpUserText = $("#jump-user-text");
const statusEl = $("#status");
const chatEl = $("#chat");
const chatInner = $("#chat-inner");
const workingIndicator = $("#working-indicator");
const taskLine = $("#task-line");
const stopBtn = $("#stop-agent");
workingIndicator.prepend(miner());
const msgRail = $("#msg-rail");
const transcriptNotice = $("#transcript-notice");
const historyMore = $("#history-more");
const historyBtn = $("#history-btn");
const composerEl = $("#composer");
const attachmentTray = $("#attachments");
const sendBtn = $("#send");
const sideState = $("#side-state");
const connectionEl = $("#connection");
const sendError = $("#send-error");
const attachments = attachmentDrafts({
  input: composerEl, session: () => selectionKey(), update: renderComposer,
  edited: draftEdited, error: showSendError, formatBytes,
});
const phoneView = new URLSearchParams(location.search).get("view") === "phone";
if (phoneView) {
  document.documentElement.classList.add("phone-app");
}
// The same rule as the drawer in style.css.
const drawerLayout = window.matchMedia("(max-width: 599px), (pointer: coarse) and (max-device-height: 500px)");
const phoneLayout = window.matchMedia("(max-width: 599px)");
const compactDialog = window.matchMedia("(pointer: coarse), (max-width: 599px), (max-height: 520px)");
const touchDialog = window.matchMedia("(pointer: coarse), (max-width: 599px)");
if (window.matchMedia("(pointer: coarse)").matches) {
  // The console behaves like an app on a phone, so stop pinch and gesture zoom.
  document.addEventListener("gesturestart", (event) => event.preventDefault());
  document.addEventListener("touchmove", (event) => {
    if (event.touches.length > 1) event.preventDefault();
  }, { passive: false });
}
const backdrop = $("#backdrop");
const screenDialog = $("#screen-dialog");
const screenText = $("#screen-text");
const screenWarning = $("#screen-warning");
const screenRefresh = $("#screen-refresh");
const screenKeys = $("#screen-keys");
const screenWrapBtn = $("#screen-wrap");
const screenFontDown = $("#screen-font-down");
const screenFontUp = $("#screen-font-up");
const screenCopy = $("#screen-copy");
const screenLatest = $("#screen-latest");
const connectDialog = $("#connect-dialog");
const connectBody = $("#connect-body");
const rotateDialog = $("#rotate-dialog");
const rotateCancel = $("#rotate-cancel");
const rotateConfirm = $("#rotate-confirm");
const runDialog = $("#run-dialog");
const runCommandEl = $("#run-command");
const runClose = $("#run-close");
const runCancel = $("#run-cancel");
const runConfirm = $("#run-confirm");
const newSessionBtn = $("#new-session-btn");
const newSessionMobileBtn = $("#new-session-mobile-btn");
const newSessionDialog = $("#new-session-dialog");
const newSessionClose = $("#new-session-close");
const newSessionCancel = $("#new-session-cancel");
const newSessionSubmit = $("#new-session-submit");
const newSessionHost = $("#new-session-host");
const newSessionHostTrigger = $("#new-session-host-trigger");
const newSessionHostValue = $("#new-session-host-value");
const newSessionHostMenu = $("#new-session-host-menu");
const newSessionRuntime = $("#new-session-runtime");
const newSessionRuntimeTrigger = $("#new-session-runtime-trigger");
const newSessionRuntimeValue = $("#new-session-runtime-value");
const newSessionRuntimeMenu = $("#new-session-runtime-menu");
const newSessionRuntimeIcon = $("#new-session-runtime-icon");
const newSessionFolder = $("#new-session-folder");
const newSessionBrowse = $("#new-session-browse");
const folderPickBtn = $("#new-session-folder-pick");
const folderPickText = $("#new-session-folder-pick-text");
const newSessionPrompt = $("#new-session-prompt");
const newSessionErrorEl = $("#new-session-error");
const folderDialog = $("#folder-dialog");
const folderClose = $("#folder-close");
const folderMachine = $("#folder-machine");
const folderPathEl = $("#folder-path");
const folderUp = $("#folder-up");
const folderList = $("#folder-list");
const folderStatusEl = $("#folder-status");
const folderBack = $("#folder-back");
const folderChoose = $("#folder-choose");
const brandMenuBtn = $("#brand-menu-btn");
const brandMenu = $("#brand-menu");
const filePanel = $("#file-panel");
const fileBackdrop = $("#file-backdrop");
const fileClose = $("#file-close");
const fileMaxBtn = $("#file-max");
const fileCopyPath = $("#file-copy-path");
const fileSplitBtn = $("#file-split");
const filesDialog = $("#files-dialog");
const filesList = $("#files-list");
const tasksDialog = $("#tasks-dialog");
const tasksList = $("#tasks-list");
const toolsToggle = $("#tools-toggle");
const toolsPopover = $("#tools-popover");
const tasksBtn = $("#tasks-btn");
const tasksBadge = $("#tasks-badge");
const filesBtn = $("#files-btn");
const filesBadge = $("#files-badge");
const taskEntry = toolsPopover.querySelector('[data-tool="tasks"]');
const fileEntry = toolsPopover.querySelector('[data-tool="files"]');
const fileTitle = $("#file-title");
const fileMeta = $("#file-meta");
const fileText = $("#file-text");
const fileImage = $("#file-image");
const fileImageEl = $("#file-image-el");
const toastEl = $("#toast");
const toastWrap = $("#toast-wrap");
const composerWrap = $(".composer-wrap");

const dialogs = { connect: connectDialog, rotate: rotateDialog };
const dialogOpeners = new Map();

/** Text on its way to the end counts as there: its motion makes the conversation longer. */
let glidesToEnd = false;

function nearBottom() {
  return glidesToEnd || chatEl.scrollHeight - chatEl.scrollTop - chatEl.clientHeight < 8;
}

function parseTeammates(text) {
  const messages = [];
  const pattern = /<teammate-message\s+([^>]*)>([\s\S]*?)<\/teammate-message>/gi;
  let match;
  while ((match = pattern.exec(String(text || "")))) {
    const attrs = match[1];
    const body = match[2].trim();
    const id = (/teammate_id="([^"]*)"/.exec(attrs) || [])[1] || "";
    let data = null;
    try {
      data = JSON.parse(body);
    } catch {
      /* raw text */
    }
    messages.push({
      id,
      type: data && typeof data.type === "string" ? data.type : "message",
      from: data && typeof data.from === "string" ? data.from : id,
      summary: data && typeof data.summary === "string" ? data.summary : "",
      result: data && typeof data.result === "string" ? data.result : body,
    });
  }
  return messages;
}

function renderTeammate(notice) {
  const type = notice.type.replace(/_/g, " ");
  const summary = notice.summary
    ? `<p class="teammate-summary">${escapeHtml(notice.summary)}</p>`
    : "";
  return `<details class="teammate" data-key="teammate-${escapeHtml(notice.key)}"><summary><span class="teammate-mark" aria-hidden="true">T</span><span class="teammate-from">${escapeHtml(notice.from || notice.id || t("Teammate"))}</span><span class="teammate-type">${escapeHtml(type)}</span></summary>${summary}<pre class="teammate-body">${escapeHtml(notice.result)}</pre></details>`;
}

function renderTeammates(notices) {
  if (!notices.length) return "";
  const count = notices.length;
  return `<details class="teammates" data-key="teammates-${escapeHtml(notices[0].key)}"><summary><span class="teammate-mark" aria-hidden="true">T</span>${escapeHtml(t(count === 1 ? "{count} teammate message" : "{count} teammate messages", { count }))}</summary><div class="teammate-list">${notices.map(renderTeammate).join("")}</div></details>`;
}

// The client writes these as user messages, but the person did not say them.
const NOTE_KINDS = new Set(["compact", "interrupted"]);

function startsTurn(message) {
  return message.role === "user" && message.kind !== "tool" && !NOTE_KINDS.has(message.kind);
}

function buildTurns(messages) {
  const turns = [];
  let turn = null;
  for (const message of messages) {
    if (startsTurn(message)) {
      const teammates = message.from ? [] : parseTeammates(message.text);
      if (teammates.length) {
        if (!turn) {
          turn = { user: null, assistant: [], tools: [], items: [], teammates: [], time: null };
          turns.push(turn);
        }
        teammates.forEach((notice, index) => {
          notice.key = `${message.seq}-${index}`;
        });
        turn.teammates = (turn.teammates || []).concat(teammates);
        continue;
      }
      turn = { user: message, assistant: [], tools: [], items: [], teammates: [], time: null };
      turns.push(turn);
      continue;
    }
    if (!turn) {
      turn = { user: null, assistant: [], tools: [], items: [], teammates: [], time: null };
      turns.push(turn);
    }
    if (message.kind === "tool") {
      turn.tools.push(message);
      turn.items.push({ kind: "tool", message });
    } else if (NOTE_KINDS.has(message.kind)) {
      turn.items.push({ kind: message.kind, message });
    } else if (message.role === "assistant") {
      turn.assistant.push(message);
      turn.items.push({ kind: "text", message });
      if (!turn.time) turn.time = message.ts;
    }
  }
  return turns;
}

function toolActivity(tools) {
  const counts = new Map();
  for (const message of tools) {
    const kind = message.tool?.kind || "tool";
    counts.set(kind, (counts.get(kind) || 0) + 1);
  }
  const formats = {
    shell: (count) => t(count === 1 ? "{count} shell command" : "{count} shell commands", { count }),
    search: (count) => t(count === 1 ? "{count} search" : "{count} searches", { count }),
    read: (count) => t(count === 1 ? "{count} file read" : "{count} file reads", { count }),
    edit: (count) => t(count === 1 ? "{count} file edit" : "{count} file edits", { count }),
    web: (count) => t(count === 1 ? "{count} web lookup" : "{count} web lookups", { count }),
    agent: (count) => t(count === 1 ? "{count} subagent" : "{count} subagents", { count }),
    schedule: (count) => t(count === 1 ? "{count} schedule" : "{count} schedules", { count }),
    task: (count) => t(count === 1 ? "{count} task" : "{count} tasks", { count }),
  };
  const parts = [];
  for (const [kind, format] of Object.entries(formats)) {
    const count = counts.get(kind);
    if (!count) continue;
    parts.push(format(count));
    counts.delete(kind);
  }
  const other = [...counts.values()].reduce((total, count) => total + count, 0);
  if (other) parts.push(t(other === 1 ? "{count} other tool" : "{count} other tools", { count: other }));
  const separator = currentLanguage() === "zh-TW" ? "、" : ", ";
  return parts.length
    ? parts.join(separator)
    : t(tools.length === 1 ? "{count} tool call" : "{count} tool calls", { count: tools.length });
}

function toolDisclosure(tools) {
  const rows = tools
    .map((message) => {
      const tool = message.tool || {};
      const label = toolState(tool.status);
      const stateHtml = label ? `<span class="tool-state ${tool.status}">${label}</span>` : "";
      const output = tool.output ? `<pre class="tool-output">${escapeHtml(tool.output)}</pre>` : "";
      const toolName = tool.label || tool.name || t("tool");
      return `<div class="tool-row" data-seq="${message.seq}"><span class="tool-name" title="${escapeHtml(tool.name || t("tool"))}">${escapeHtml(toolName)}</span><span class="tool-sum">${escapeHtml(tool.summary || "")}</span>${stateHtml}</div>${output}`;
    })
    .join("");
  return `<details class="tools" data-key="tools-${escapeHtml(String(tools[0].seq))}"><summary><svg class="chev" viewBox="0 0 20 20"><path d="M7 5l6 5-6 5"/></svg>${escapeHtml(toolActivity(tools))}</summary><div class="tool-list">${rows}</div></details>`;
}

const USER_PREVIEW_CHARS = 2000;

function userBubbleText(message, expanded) {
  const raw = String(message.text || "");
  const images = Array.isArray(message.images) ? message.images : [];
  // A single leading marker is redundant. References within a comparison
  // stay in place and can open their corresponding image.
  const body = images.length === 1 ? raw.replace(/^\s*\[Image #1\]\s*/, "") : raw;
  // Your client adds reminders to your own words. Another agent could hide its words in one.
  const cleaned = (message.from ? body : body.replace(/<system-reminder>[\s\S]*?<\/system-reminder>/gi, ""))
    .replace(/\n{3,}/g, "\n\n")
    .trim();
  const markersOnly = images.length && !cleaned.replace(/\[Image #(\d+)\]/g,
    (marker, n) => n > 0 && n <= images.length ? "" : marker).trim();
  const text = markersOnly ? "" : cleaned || raw;
  const long = text.length > 700 || text.split("\n").length > 10;
  const view = long && !expanded ? text.slice(0, USER_PREVIEW_CHARS) : text;
  return { text, view, images, long };
}

function userImagesHtml(images) {
  if (!images.length) return "";
  const previews = images.map((src, index) =>
    `<button type="button" class="image-preview" aria-label="${escapeHtml(t("View image {index} of {total}", { index: index + 1, total: images.length }))}" aria-haspopup="dialog"><img src="${escapeHtml(src)}" alt="${escapeHtml(t("Image {index}", { index: index + 1 }))}" loading="lazy" decoding="async"></button>`);
  const groupLabel = t(images.length === 1 ? "{count} image" : "{count} images", { count: images.length });
  return `<div class="user-images" role="group" aria-label="${escapeHtml(groupLabel)}">${previews.join("")}</div>`;
}

function shellMessageHtml(message) {
  const output = message.output
    ? `<pre class="shell-command-out${message.failed ? " failed" : ""}">${escapeHtml(message.output)}</pre>`
    : "";
  return `<article class="turn user shell" data-seq="${message.seq}"><div class="shell-command"><div class="shell-command-line"><span class="shell-prompt" aria-hidden="true">!</span><code>${escapeHtml(message.text || "")}</code></div>${output}</div></article>`;
}

function userMetaHtml(message, peeked = false, peekTs = "") {
  const time = clock(peeked ? peekTs : message.ts);
  const read = peeked ? `<span class="read">${escapeHtml(t("Peeked"))}</span>` : "";
  if (!read && !time) return "";
  return `<div class="user-meta">${read}${time ? `<time>${escapeHtml(time)}</time>` : ""}</div>`;
}

function userBubbleHtml(message) {
  if (message.kind === "shell") return shellMessageHtml(message);
  const key = `user-${ui.selectedId}-${message.seq}`;
  const expandedHint = ui.expandedUsers.has(key);
  const { view, images, long } = userBubbleText(message, expandedHint);
  const expanded = long && expandedHint;
  const more = long
    ? `<button type="button" class="user-more" aria-expanded="${expanded}">${escapeHtml(expanded ? t("Show less") : t("Show more"))}</button>`
    : "";
  const sender = message.from ? senderHtml(message.from) : "";
  const bubble = view || sender
    ? `<div class="bubble${long ? " long" : ""}${expanded ? " expanded" : ""}" data-key="${escapeHtml(key)}" data-seq="${message.seq}">${sender}<div class="user-text">${userTextHtml(view, images.length)}</div>${more}</div>`
    : "";
  const content = `${userImagesHtml(images)}${bubble}`;
  if (sender) return `<article class="turn user letter" data-seq="${message.seq}">${content}</article>`;
  const meta = userMetaHtml(message);
  return `<article class="turn user" data-seq="${message.seq}"><div class="user-line">${meta}<div class="user-content">${content}</div></div></article>`;
}

function isOwnChatUser(turn) {
  return Boolean(turn?.user && !turn.user.from && turn.user.kind !== "shell");
}

function replyStartTs(turn) {
  const item = (turn?.items || []).find((item) => item.message?.role === "assistant" && item.message.ts);
  return item?.message.ts || turn?.time || "";
}

function replyLatestTs(turn) {
  const items = turn?.items || [];
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const ts = items[index]?.message?.ts;
    if (ts) return ts;
  }
  return turn?.time || "";
}

function syncPeekedMeta(turns) {
  const nodes = new Map();
  for (const node of chatInner.querySelectorAll(".turn.user:not(.letter):not(.pending)")) {
    nodes.set(node.dataset.seq, node);
  }
  turns.forEach((turn) => {
    if (!isOwnChatUser(turn)) return;
    const line = nodes.get(String(turn.user.seq))?.querySelector(".user-line");
    if (!line) return;
    const received = typeof turn.user.receivedAt === "string" ? turn.user.receivedAt : "";
    const html = userMetaHtml(turn.user, Boolean(received), received);
    const current = line.querySelector(".user-meta");
    if (!html) {
      if (current) current.remove();
    } else if (!current) {
      line.insertAdjacentHTML("afterbegin", html);
    } else if (current.outerHTML !== html) {
      current.outerHTML = html;
    }
  });
}

function itemHtml(message) {
  const seq = escapeHtml(String(message.seq ?? ""));
  if (message.kind === "interrupted") {
    return `<div class="stopped-note" data-seq="${seq}">${escapeHtml(t("You interrupted the agent"))}</div>`;
  }
  const text = richTextHtml(message.text || "", true);
  if (message.kind !== "compact") return `<div class="message-text" data-seq="${seq}">${text}</div>`;
  return `<details class="compacted" data-key="compact-${seq}"><summary><svg class="chev" viewBox="0 0 20 20" aria-hidden="true"><path d="M7 5l6 5-6 5"/></svg>${escapeHtml(t("Context compacted"))}</summary><div class="compacted-text">${text}</div></details>`;
}

function itemsHtml(messages) {
  const parts = [];
  let pending = [];
  const flush = () => {
    if (!pending.length) return;
    parts.push(toolDisclosure(pending));
    pending = [];
  };
  for (const message of messages) {
    if (message.kind === "tool") {
      pending.push(message);
    } else {
      flush();
      parts.push(itemHtml(message));
    }
  }
  flush();
  return parts.join("");
}

const CLOCK_ICON = '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" aria-hidden="true"><circle cx="8" cy="8" r="5.8"/><path d="M8 4.8v3.5l2.2 1.3"/></svg>';

function responseDuration(from, to) {
  if (!from || !to) return "";
  const start = new Date(from).getTime();
  const end = new Date(to).getTime();
  if (!Number.isFinite(start) || !Number.isFinite(end) || end < start) return "";
  const seconds = Math.max(1, Math.round((end - start) / 1000));
  if (seconds < 60) return t("Out of the cave in {seconds}s", { seconds });
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return t("Out of the cave in {minutes}m", { minutes });
  return t("Out of the cave in {hours}h", { hours: Math.round(minutes / 60) });
}

function durationPillHtml(duration) {
  return duration
    ? `<span class="response-duration">${CLOCK_ICON}${escapeHtml(duration)}</span>`
    : "";
}

function assistantArticleHtml(runtime, firstSeq, time, body, duration = "") {
  const name = agentName(runtime);
  return `<article class="turn assistant" data-runtime="${agentKind(runtime)}" data-seq="${firstSeq}"><div class="response-meta">${agentMark(runtime)}<span class="agent-name" aria-hidden="true">${escapeHtml(name)}</span><span class="sr-only">${escapeHtml(name)}</span>${time ? `<time>${escapeHtml(time)}</time>` : ""}${durationPillHtml(duration)}</div><div class="assistant-body">${body}</div></article>`;
}

function renderTurn(turn, runtime) {
  if (turn.gap) return gapHtml();
  const user = turn.user ? userBubbleHtml(turn.user) : "";
  const teammates = renderTeammates(turn.teammates || []);
  const body = itemsHtml((turn.items || []).map((item) => item.message));
  if (!body && !teammates) return user;
  const responseTs = replyStartTs(turn);
  const time = responseTs ? clock(responseTs) : "";
  const duration = responseDuration(turn.user?.ts, replyLatestTs(turn));
  const firstSeq = turn.items?.[0]?.message?.seq ?? "";
  const assistant = body ? assistantArticleHtml(runtime, firstSeq, time, body, duration) : "";
  return `${user}${teammates}${assistant}`;
}

function finishSessionLoading() {
  if (!mainEl.classList.contains("is-loading")) {
    clearTimeout(ui.loadingTimer);
    ui.loadingTimer = null;
    return;
  }
  const remaining = 250 - (Date.now() - ui.loadingStartedAt);
  if (remaining > 0) {
    clearTimeout(ui.loadingTimer);
    ui.loadingTimer = setTimeout(finishSessionLoading, remaining);
    return;
  }
  clearTimeout(ui.loadingTimer);
  ui.loadingTimer = null;
  ui.loadingStartedAt = 0;
  mainEl.classList.remove("is-loading");
  mainEl.removeAttribute("aria-busy");
}

// A cached conversation shows at once. If its fresh state is slow, the topbar
// line moves so the older messages do not look current.
function stopRefresh() {
  clearTimeout(ui.refreshTimer);
  ui.refreshTimer = null;
  ui.refreshKey = "";
  mainEl.classList.remove("is-refreshing");
  if (!mainEl.classList.contains("is-loading")) mainEl.removeAttribute("aria-busy");
}

function refreshSession(key) {
  stopRefresh();
  ui.refreshKey = key;
  ui.refreshTimer = setTimeout(() => {
    if (ui.refreshKey !== key || selectionKey() !== key) return;
    mainEl.classList.add("is-refreshing");
    mainEl.setAttribute("aria-busy", "true");
    ui.refreshTimer = setTimeout(() => {
      if (ui.refreshKey === key) stopRefresh();
    }, 6000);
  }, 180);
}

function finishRefresh(key) {
  if (!ui.refreshKey || (key && ui.refreshKey !== key)) return;
  stopRefresh();
}

// Stream updates replace message objects. Compare the actual fields when a
// reset or a tool update supplies a new object at an existing sequence.
function sameMessage(before, after) {
  return before === after || JSON.stringify(before) === JSON.stringify(after);
}

function turnMarker(index) {
  return `<!--t:${index}-->`;
}

function waitingTurnHtml(entry) {
  const bubble = entry.shown ? `<div class="bubble">${escapeHtml(entry.shown)}</div>` : "";
  const edit = ["failed", "unsure"].includes(entry.state)
    ? `<button class="plain" type="button" data-edit>${escapeHtml(t("Edit"))}</button><button class="plain" type="button" data-discard>${escapeHtml(t("Discard"))}</button>` : "";
  const note = outbox.noteOf(entry);
  const delivery = note ? `<p class="delivery" role="status">${escapeHtml(note)}${edit}</p>` : "";
  const content = `${userImagesHtml(entry.images)}${bubble}`;
  const meta = userMetaHtml(entry);
  return `<article class="turn user pending ${entry.state}" data-seq="pending" data-id="${entry.id}"><div class="user-line">${meta}<div class="user-content">${content}</div></div>${delivery}</article>`;
}

const waitingTurnsHtml = () => outbox.waiting(selectionKey()).map(waitingTurnHtml).join("");

function removeWaitingTurns() {
  for (const turn of chatInner.querySelectorAll(".turn.user.pending")) turn.remove();
}

function findTurnMarker(index) {
  for (const node of chatInner.childNodes) {
    if (node.nodeType === 8 && node.nodeValue === `t:${index}`) return node;
  }
  return null;
}

function finishChatUpdate(session, snapshot, turnCount) {
  ui.renderedSessionKey = sessionKey(session.id, session.host);
  ui.renderedMessages = snapshot;
  ui.renderedTurnCount = turnCount;
  applyCachedFileChecks();
  scheduleFileChecks();
  syncMessageRail();
  if (sameSelection(session)) finishSessionLoading();
  if (ui.anchorUser) {
    alignAnchoredUser();
    ui.scrollBottom = false;
  } else if (ui.earlierAnchor) {
    settleEarlierAnchor(ui.earlierAnchor);
    ui.scrollBottom = false;
  } else if (ui.scrollBottom) {
    chatEl.scrollTop = chatEl.scrollHeight;
    ui.scrollBottom = false;
  }
  updateMessageRail();
  updateJumpUser();
}

// Streaming appends one message at a time. Rebuild only the tail instead of the
// whole transcript, so layout stays small enough to hold 60 fps.
function replaceChatTail(startTurn, turns, runtime, openKeys, session, snapshot) {
  const start = findTurnMarker(startTurn);
  if (!start) return false;
  let node = start;
  while (node) {
    const next = node.nextSibling;
    node.remove();
    node = next;
  }
  const html = turns
    .slice(startTurn)
    .map((turn, offset) => turnMarker(startTurn + offset) + renderTurn(turn, runtime))
    .join("");
  chatInner.insertAdjacentHTML("beforeend", html + waitingTurnsHtml());
  syncPeekedMeta(turns);
  highlightCodeBlocks();
  for (const details of chatInner.querySelectorAll("details[data-key]")) {
    if (openKeys.has(details.dataset.key)) details.open = true;
  }
  finishChatUpdate(session, snapshot, turns.length);
  return true;
}

function appendItemsToBody(body, messages) {
  let run = [];
  const flush = () => {
    if (!run.length) return;
    const last = body.lastElementChild;
    if (last && last.classList.contains("tools")) {
      const firstSeq = last.querySelector(".tool-row")?.dataset.seq;
      const start = firstSeq
        ? ui.messages.findIndex((message) => String(message.seq) === firstSeq)
        : -1;
      const group = [];
      if (start >= 0) {
        for (let index = start; index < ui.messages.length; index += 1) {
          const message = ui.messages[index];
          if (message.kind !== "tool" || message.seq >= run[0].seq) break;
          group.push(message);
        }
      }
      if (group.length) {
        const wasOpen = last.open;
        const template = document.createElement("template");
        template.innerHTML = toolDisclosure(group.concat(run));
        const replacement = template.content.firstElementChild;
        if (!replacement) return;
        replacement.open = wasOpen;
        last.replaceWith(replacement);
        run = [];
        return;
      }
    }
    body.insertAdjacentHTML("beforeend", toolDisclosure(run));
    run = [];
  };
  for (const message of messages) {
    if (message.kind === "tool") {
      run.push(message);
      continue;
    }
    flush();
    body.insertAdjacentHTML("beforeend", itemHtml(message));
  }
  flush();
}

function appendChatItems(messages, runtime, turnCount, session, snapshot, turns = []) {
  if (messages.some(startsTurn)) return false;
  if (messages.some((message) => /<teammate-message\b/i.test(String(message.text || "")))) return false;
  const marker = findTurnMarker(turnCount - 1);
  if (!marker) return false;
  const responseTs = messages.find((message) => message.role === "assistant" && message.ts)?.ts || "";
  const latestTs = [...messages].reverse().find((message) => message.role === "assistant" && message.ts)?.ts || responseTs;
  const userTs = turns[turns.length - 1]?.user?.ts || "";
  const duration = responseDuration(userTs, latestTs);
  let assistant = null;
  for (let node = marker.nextSibling; node; node = node.nextSibling) {
    if (node.nodeType === 1 && node.classList.contains("assistant")) assistant = node;
  }
  if (assistant) {
    const body = assistant.querySelector(".assistant-body");
    if (!body) return false;
    const meta = assistant.querySelector(".response-meta");
    if (meta && responseTs) {
      const time = meta.querySelector("time");
      if (!time) meta.insertAdjacentHTML("beforeend", `<time>${escapeHtml(clock(responseTs))}</time>`);
      else if (!time.textContent) time.textContent = clock(responseTs);
    }
    if (meta && duration) {
      const pill = meta.querySelector(".response-duration");
      if (pill) pill.outerHTML = durationPillHtml(duration);
      else meta.insertAdjacentHTML("beforeend", durationPillHtml(duration));
    }
    appendItemsToBody(body, messages);
  } else {
    const firstSeq = messages[0]?.seq ?? "";
    const time = responseTs ? clock(responseTs) : "";
    const html = assistantArticleHtml(runtime, firstSeq, time, itemsHtml(messages), duration);
    const pending = chatInner.querySelector(".turn.user.pending");
    if (pending) pending.insertAdjacentHTML("beforebegin", html);
    else chatInner.insertAdjacentHTML("beforeend", html);
  }
  syncPeekedMeta(turns);
  highlightCodeBlocks();
  finishChatUpdate(session, snapshot, turnCount);
  return true;
}

function appendNewTurns(startTurn, turns, runtime, session, snapshot) {
  const html = turns
    .slice(startTurn)
    .map((turn, offset) => turnMarker(startTurn + offset) + renderTurn(turn, runtime))
    .join("");
  removeWaitingTurns();
  chatInner.insertAdjacentHTML("beforeend", html + waitingTurnsHtml());
  syncPeekedMeta(turns);
  highlightCodeBlocks();
  finishChatUpdate(session, snapshot, turns.length);
  return true;
}

function syncPendingTurn(session) {
  removeWaitingTurns();
  chatInner.insertAdjacentHTML("beforeend", waitingTurnsHtml());
  alignAnchoredUser();
  if (sameSelection(session)) finishSessionLoading();
  syncMessageRail();
  updateMessageRail();
  updateJumpUser();
  return true;
}

/** The shape of a conversation, while the first messages of a session are on their way. */
function showSkeleton() {
  if (ui.renderedSessionKey === null && chatInner.firstElementChild?.className === "skeleton") return;
  chatInner.innerHTML = `<div class="skeleton" aria-label="${escapeHtml(t("Loading the conversation"))}"><i></i><i></i><i></i><i></i></div>`;
  ui.chatStructure = "";
  ui.renderedSessionKey = null;
  ui.renderedMessages = [];
  ui.renderedTurnCount = 0;
  syncMessageRail();
  updateJumpUser();
}

function renderChat() {
  const session = state.selected;
  if (!session) {
    chatInner.innerHTML =
      `<div class="welcome"><h2>${escapeHtml(t("Choose a session"))}</h2><p>${escapeHtml(t("Start Claude Code, Codex or Pi in tmux on this computer or an SSH machine."))}</p><button class="btn welcome-sessions" type="button">${escapeHtml(t("Open sessions"))}</button></div>`;
    chatInner.firstElementChild.prepend(face("asleep"));
    ui.chatStructure = "";
    ui.railSignature = "";
    ui.renderedSessionKey = null;
    ui.renderedMessages = [];
    ui.renderedTurnCount = 0;
    msgRail.hidden = true;
    msgRail.classList.remove("visible");
    updateJumpUser();
    return;
  }
  if (!messagesReady(session.id)) {
    showSkeleton();
    return;
  }
  const sameSession = ui.renderedSessionKey === sessionKey(session.id, session.host);
  const forced = sameSession && !ui.chatStructure;
  const snapshot = ui.messages.slice();
  if (sameSession && !forced) updateTools(snapshot);
  const samePrefix = sameSession && snapshot.length >= ui.renderedMessages.length
    && ui.renderedMessages.every((message, index) => sameMessage(message, snapshot[index]));
  const structure = [
    session.id,
    hostOffline(session),
    outbox.waiting(selectionKey()).map((entry) => `${entry.id}:${entry.state}`).join(),
  ].join("|");
  if (structure === ui.chatStructure && samePrefix && snapshot.length === ui.renderedMessages.length) {
    if (sameSelection(session)) finishSessionLoading();
    if (ui.anchorUser) {
      alignAnchoredUser();
    } else if (ui.scrollBottom) {
      chatEl.scrollTop = chatEl.scrollHeight;
      ui.scrollBottom = false;
    }
    updateMessageRail();
    updateJumpUser();
    return;
  }
  ui.chatStructure = structure;
  const runtime = session.runtime;
  const openKeys = sameSession
    ? new Set([...chatInner.querySelectorAll("details[open][data-key]")].map((el) => el.dataset.key))
    : new Set();
  const turns = turnsAroundGap(ui.messages, ui.gapAfter, buildTurns);
  const appended = samePrefix && ui.renderedMessages.length > 0;
  if (!forced && appended && ui.renderedTurnCount > 0 && ui.renderedTurnCount <= turns.length) {
    const fresh = ui.messages.slice(ui.renderedMessages.length);
    if (!fresh.length) {
      syncPendingTurn(session);
      return;
    }
    const first = fresh[0];
    const teammateFirst = !first.from && /<teammate-message\b/i.test(String(first.text || ""));
    const userFirst = startsTurn(first) && !teammateFirst;
    if (!userFirst && !teammateFirst && appendChatItems(fresh, runtime, turns.length, session, snapshot, turns)) {
      return;
    }
    if (
      userFirst &&
      turns.length > ui.renderedTurnCount &&
      appendNewTurns(ui.renderedTurnCount, turns, runtime, session, snapshot)
    ) {
      return;
    }
    const startTurn = Math.max(0, ui.renderedTurnCount - 1);
    if (replaceChatTail(startTurn, turns, runtime, openKeys, session, snapshot)) {
      return;
    }
  }
  let html = turns.map((turn, index) => turnMarker(index) + renderTurn(turn, runtime)).join("");
  html += waitingTurnsHtml();
  if (!html && hostOffline(session)) {
    html = `<div class="welcome"><h2>${escapeHtml(t("{host} is offline", { host: session.host }))}</h2><p>${escapeHtml(t("No messages are cached for this session. They’ll load when the machine reconnects."))}</p></div>`;
  }
  chatInner.innerHTML = html || `<div class="welcome"><h2>${escapeHtml(t("No messages yet"))}</h2><p>${escapeHtml(t("Write to the agent below. Its reply will appear here."))}</p></div>`;
  syncPeekedMeta(turns);
  chatInner.querySelector(".welcome")?.prepend(face(hostOffline(session) ? "stuck" : "awake"));
  highlightCodeBlocks();
  syncMessageRail();
  for (const details of chatInner.querySelectorAll("details[data-key]")) {
    if (openKeys.has(details.dataset.key)) details.open = true;
  }
  ui.renderedSessionKey = sessionKey(session.id, session.host);
  ui.renderedMessages = snapshot;
  ui.renderedTurnCount = turns.length;
  applyCachedFileChecks();
  scheduleFileChecks();
  if (sameSelection(session)) finishSessionLoading();
  if (ui.anchorUser) {
    alignAnchoredUser();
    ui.scrollBottom = false;
  } else if (ui.earlierAnchor) {
    settleEarlierAnchor(ui.earlierAnchor);
    ui.scrollBottom = false;
  } else if (ui.scrollBottom) {
    chatEl.scrollTop = chatEl.scrollHeight;
    ui.scrollBottom = false;
  }
  updateMessageRail();
  updateJumpUser();
}

/** A tool that ends changes only its own group. To draw the whole conversation again is slow in a
    long one, and it drops your selection. Every other change stays for renderChat(). */
function updateTools(snapshot) {
  const changed = ui.renderedMessages.flatMap((message, index) => (sameMessage(message, snapshot[index]) ? [] : [index]));
  const isTool = (index) => snapshot[index]?.kind === "tool" && ui.renderedMessages[index].seq === snapshot[index].seq;
  if (!changed.length || !changed.every(isTool)) return;
  const groups = new Map();
  for (const row of chatInner.querySelectorAll(".tool-row[data-seq]")) groups.set(row.dataset.seq, row.closest("details.tools"));
  const stale = new Set(changed.map((index) => groups.get(String(snapshot[index].seq))));
  if (stale.has(undefined)) return;
  for (const group of stale) redrawTools(group, snapshot.filter((message) => groups.get(String(message.seq)) === group));
  ui.renderedMessages = snapshot.slice(0, ui.renderedMessages.length);
}

function redrawTools(group, tools) {
  const template = document.createElement("template");
  template.innerHTML = toolDisclosure(tools);
  const fresh = template.content.firstElementChild;
  fresh.open = group.open;
  const focused = group.contains(document.activeElement);
  group.replaceWith(fresh);
  if (focused) fresh.querySelector("summary").focus({ preventScroll: true });
}

/** The last message of yours. One from another agent must not move the text that you read. */
function lastUserTurn() {
  const turns = chatInner.querySelectorAll(".turn.user:not(.letter)");
  return turns.length ? turns[turns.length - 1] : null;
}

function alignTurnAtTop(turn) {
  const chatRect = chatEl.getBoundingClientRect();
  const turnRect = turn.getBoundingClientRect();
  const delta = turnRect.top - chatRect.top - 12;
  if (Math.abs(delta) > 1) chatEl.scrollTop = Math.max(0, chatEl.scrollTop + delta);
}

let jumpTurn = null;

function userTurnAbove() {
  const chatRect = chatEl.getBoundingClientRect();
  let above = null;
  for (const turn of chatInner.querySelectorAll(".turn.user")) {
    const rect = turn.getBoundingClientRect();
    if (rect.bottom <= chatRect.top + 1) {
      above = turn;
      continue;
    }
    if (rect.top < chatRect.bottom && rect.bottom > chatRect.top) return null;
    break;
  }
  return above;
}

function updateJumpUser() {
  const turn = state.selected ? userTurnAbove() : null;
  // A host switch or transcript reset can reuse the same session and sequence.
  // Only a turn still on the page can reuse its preview while scrolling.
  if (turn && turn === jumpTurn) return;
  jumpTurn = turn;
  if (!turn) {
    jumpUserBtn.hidden = true;
    return;
  }
  jumpUserBtn.hidden = false;
  const node = turn.querySelector(".user-text") || turn.querySelector(".bubble");
  const text = (node?.textContent || "").replace(/\s+/g, " ").trim();
  jumpUserText.textContent = text || turn.querySelector(".user-images")?.ariaLabel || t("Your message");
  const sender = turn.querySelector(".sender strong")?.textContent;
  $(".jump-user-label").textContent = sender || t("You");
  jumpUserBtn.title = jumpUserBtn.ariaLabel = sender
    ? t("Jump to the message from {sender}", { sender })
    : t("Jump to your message");
}

function jumpToUserTurn() {
  const turn = jumpTurn && document.contains(jumpTurn) ? jumpTurn : userTurnAbove();
  if (!turn) return;
  ui.anchorUser = false;
  ui.earlierAnchor = null;
  alignTurnAtTop(turn);
  turn.classList.add("jump-flash");
  setTimeout(() => turn.classList.remove("jump-flash"), 800);
  updateJumpUser();
}

function settleTurnAtTop(turn, keep) {
  const token = (ui.settleToken += 1);
  const alive = () => token === ui.settleToken && keep() && document.contains(turn);
  const align = () => {
    if (!alive()) return false;
    alignTurnAtTop(turn);
    return true;
  };
  align();
  requestAnimationFrame(align);
  setTimeout(align, 80);
  setTimeout(() => {
    if (align()) syncMessageRail();
  }, 220);
  setTimeout(align, 420);
}

function alignAnchoredUser() {
  if (!ui.anchorUser) return;
  const turn = lastUserTurn();
  if (!turn) return;
  settleTurnAtTop(turn, () => ui.anchorUser);
}

function railTurns() {
  return [...chatInner.querySelectorAll(".turn.user, .turn.assistant")];
}

function railSignature(turns) {
  return turns
    .map((turn) => `${turn.classList.contains("user") ? "u" : "a"}:${turn.dataset.seq || ""}`)
    .join("|");
}

function syncMessageRail() {
  const turns = railTurns();
  const signature = railSignature(turns);
  if (signature === ui.railSignature) {
    updateMessageRail();
    return;
  }
  ui.railSignature = signature;
  renderMessageRail(turns);
}

function railMarkers(turns, railHeight) {
  const count = turns.length;
  const yOf = (index) => ((index + 0.5) / count) * railHeight;
  const users = [];
  const assistants = [];
  turns.forEach((turn, index) => {
    (turn.classList.contains("user") ? users : assistants).push(index);
  });
  const maxUsers = Math.max(5, Math.floor(railHeight / 30));
  const userCount = Math.min(users.length, maxUsers);
  const step = userCount ? users.length / userCount : 0;
  const selected = [];
  for (let slot = 0; slot < userCount; slot += 1) {
    const index = users[Math.floor(slot * step)];
    selected.push({ index, y: yOf(index), user: true });
  }
  const maxTotal = Math.min(30, Math.max(12, Math.floor(railHeight / 20)));
  for (const index of assistants) {
    if (selected.length >= maxTotal) break;
    const y = yOf(index);
    if (selected.every((marker) => Math.abs(marker.y - y) >= 10)) {
      selected.push({ index, y, user: false });
    }
  }
  return selected.sort((a, b) => a.y - b.y);
}

function renderMessageRail(turns) {
  ui.railTurns = turns;
  ui.railTicks = [];
  msgRail.replaceChildren();
  if (turns.length < 2) {
    msgRail.hidden = true;
    msgRail.classList.remove("visible");
    return;
  }
  msgRail.hidden = false;
  const thumb = document.createElement("div");
  thumb.className = "msg-rail-thumb";
  msgRail.append(thumb);
  const railHeight = msgRail.clientHeight || 1;
  for (const { index, y, user } of railMarkers(turns, railHeight)) {
    const turn = turns[index];
    const isUser = user;
    const tick = document.createElement("span");
    tick.className = `msg-rail-tick ${isUser ? "user" : "assistant"}`;
    tick.style.top = `${y}px`;
    tick.dataset.y = String(y);
    tick.setAttribute("aria-hidden", "true");
    const label =
      (isUser
        ? turn.querySelector(".user-text")?.textContent || turn.querySelector(".user-images")?.ariaLabel
        : turn.querySelector(".prose:not(.compacted-text .prose)")?.textContent) ||
      (isUser ? t("Your message") : t("Agent message"));
    tick.title = label.replace(/\s+/g, " ").trim().slice(0, 120);
    msgRail.append(tick);
    ui.railTicks.push(tick);
  }
  updateMessageRail();
}

function updateMessageRail() {
  if (msgRail.hidden) return;
  const thumb = msgRail.querySelector(".msg-rail-thumb");
  const railHeight = msgRail.clientHeight || 1;
  const total = Math.max(1, chatEl.scrollHeight);
  if (thumb) {
    const height = Math.max(52, (chatEl.clientHeight / total) * railHeight);
    const top = (chatEl.scrollTop / total) * railHeight;
    thumb.style.height = `${Math.min(railHeight, height)}px`;
    thumb.style.top = `${Math.max(0, Math.min(railHeight - height, top))}px`;
  }
  if (!ui.railTicks.length) return;
  const scrollable = Math.max(1, chatEl.scrollHeight - chatEl.clientHeight);
  const fraction = Math.max(0, Math.min(1, chatEl.scrollTop / scrollable));
  const active = Math.min(
    ui.railTicks.length - 1,
    Math.max(0, Math.floor(fraction * ui.railTicks.length)),
  );
  const center = fraction * railHeight;
  ui.railTicks.forEach((tick, index) => {
    tick.classList.toggle("active", index === active);
  });
  waveRail(center);
}

function waveRail(centerY) {
  const railHeight = msgRail.clientHeight || 1;
  const radius = Math.max(90, Math.min(180, railHeight * 0.25));
  for (const tick of ui.railTicks) {
    const distance = Math.abs(Number(tick.dataset.y) - centerY);
    const rise = Math.max(0, 1 - distance / radius);
    const scale = 1 + 3 * Math.pow(rise, 1.5);
    tick.style.setProperty("--wave", scale.toFixed(3));
  }
}

function showMessageRail() {
  if (msgRail.hidden) return;
  msgRail.classList.add("visible");
  clearTimeout(ui.railHideTimer);
  ui.railHideTimer = setTimeout(() => {
    if (!ui.railHover && !ui.railDrag && !ui.userScroll) {
      msgRail.classList.remove("visible");
    }
  }, 1200);
}

function markUserScroll() {
  ui.userScroll = true;
  clearTimeout(ui.userScrollTimer);
  ui.userScrollTimer = setTimeout(() => {
    ui.userScroll = false;
  }, 700);
}

const SCROLL_KEYS = new Set(["PageUp", "PageDown", "Home", "End", "ArrowUp", "ArrowDown", " "]);

/** After a press on plain text the page itself has the keys, and the conversation scrolls. */
function scrollsChat({ key, target }) {
  if (!SCROLL_KEYS.has(key) || (key === " " && target.closest("button, summary, a"))) return false;
  return target === document.body || chatEl.contains(target);
}

function setRailFromPointer(event) {
  const rect = msgRail.getBoundingClientRect();
  const ratio = Math.min(1, Math.max(0, (event.clientY - rect.top) / Math.max(1, rect.height)));
  ui.anchorUser = false;
  ui.scrollBottom = false;
  chatEl.scrollTop = ratio * Math.max(0, chatEl.scrollHeight - chatEl.clientHeight);
  updateMessageRail();
}

function hostOffline(session) {
  return Boolean(session && groupOf(session) !== "Local" && Object.hasOwn(state.remoteErrors, session.host));
}

function offlineGroup(host, cached, expanded, withCave = false) {
  const notice = el("details", "host-offline");
  notice.dataset.host = host;
  notice.open = expanded;
  const heading = el("summary");
  if (withCave) {
    const art = el("span", "offline-cave");
    art.setAttribute("aria-hidden", "true");
    art.append(caveScene("asleep"));
    heading.append(art);
  }
  heading.append(el("strong", "", host), el("span", "offline-badge", t("Offline")));
  heading.title = t("Show connection details");
  const status = el("span", "offline-description", cached
    ? t("Showing saved sessions while it reconnects.")
    : t("Can’t reach this machine. Retrying automatically."));
  heading.append(status);
  const error = String(state.remoteErrors[host]);
  let reason = t("Check that the machine is awake and reachable over SSH.");
  if (/timed out|timeout/i.test(error)) {
    reason = t("SSH timed out. Check that the machine is awake and connected to the network.");
  } else if (/permission denied|authentication failed/i.test(error)) {
    reason = t("SSH access was denied. Check the account and key for this machine.");
  } else if (/resolve hostname|name or service not known/i.test(error)) {
    reason = t("The host name couldn’t be found. Check the SSH alias and network.");
  } else if (/host key verification failed|host identification has changed/i.test(error)) {
    reason = t("SSH couldn’t verify the machine’s identity. Confirm its host key before reconnecting.");
  } else if (/connection refused/i.test(error)) {
    reason = t("The machine refused the connection. Check that SSH is running.");
  }
  notice.append(heading, el("p", "", reason));
  return notice;
}

/* The light at an edge of the list. It grows over the first rows that scroll past the
   edge, and it turns yellow when one of the hidden sessions needs you. */
const LIGHT_GROWS_OVER = 56;

function showLight(light, hidden, asks) {
  light.style.opacity = Math.min(1, Math.max(0, hidden / LIGHT_GROWS_OVER));
  light.classList.toggle("resting", hidden < 1);
  light.classList.toggle("asks", asks);
}

function updateThreadScroll() {
  const view = threadsScroll.getBoundingClientRect();
  const middles = [...threadsEl.querySelectorAll(".thread:is(.asks, .holds)")].map((row) => {
    const box = row.getBoundingClientRect();
    return (box.top + box.bottom) / 2;
  });
  const below = threadsScroll.scrollHeight - threadsScroll.clientHeight - threadsScroll.scrollTop;
  showLight(lightAbove, threadsScroll.scrollTop, middles.some((middle) => middle < view.top));
  showLight(lightBelow, below, middles.some((middle) => middle > view.bottom));
}

let threadScrollFrame = 0;
function scheduleThreadScroll() {
  threadScrollFrame ||= requestAnimationFrame(() => {
    threadScrollFrame = 0;
    updateThreadScroll();
  });
}

// The light covers this much of a row at each end of the list.
const LIGHT_COVERS = 56;
const LIST_RESTS_IN = 2500;
const TIMES_EVERY = 30_000;
let focusedPlace = "";
let listMovedAt = -LIST_RESTS_IN;
let followTimer = 0;

/** Brings the open session back into sight, but never under a finger that still scrolls. */
function showFocusedRow(behavior = "smooth") {
  clearTimeout(followTimer);
  const row = threadsEl.querySelector('.thread[aria-current="true"]');
  if (!row) return;
  const wait = LIST_RESTS_IN - (performance.now() - listMovedAt);
  if (wait > 0) {
    followTimer = setTimeout(showFocusedRow, wait);
    return;
  }
  const view = threadsScroll.getBoundingClientRect();
  const box = row.getBoundingClientRect();
  const above = Math.min(0, box.top - view.top - LIGHT_COVERS);
  const below = Math.max(0, box.bottom - view.bottom + LIGHT_COVERS);
  const calm = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (above || below) threadsScroll.scrollBy({ top: above || below, behavior: calm ? "auto" : behavior });
}

/** A list that only changes a title must not scroll, so this looks at the place of the row. */
function followFocusedRow() {
  const rows = [...threadsEl.querySelectorAll(".thread")];
  const place = `${selectionKey()}\n${rows.findIndex((row) => row.ariaCurrent === "true")}`;
  if (place === focusedPlace) return;
  focusedPlace = place;
  showFocusedRow();
}

const asksYou = (session) => needsTerminalInput(session) && !hostOffline(session);
const waitsForYou = (session) => asksYou(session) || Boolean(session.held);
const placeOf = (session) => projectName(session.cwd) || session.profile || "session";

const taskWords = (count) => t(count === 1 ? "{count} task running" : "{count} tasks running", { count });
/** The agent reports its tasks at the end of a turn, so the number is only true between turns. */
const idleTasks = (session) => (dotState(session) === "working" || hostOffline(session) ? 0 : session?.tasks || 0);

function threadLine(session, offline) {
  const place = placeOf(session);
  if (offline) return place;
  const plain = dotState(session) === "ready" && !asksYou(session);
  const tasks = idleTasks(session);
  const signs = [plain ? "" : stateLabel(session), tasks ? taskWords(tasks) : ""].filter(Boolean);
  if (!signs.length) return place;
  const where = groupOf(session) === "Local" || !asksYou(session) ? place : t("{place}, on {host}", { place, host: session.host });
  const separator = currentLanguage() === "zh-TW" ? "，" : ", ";
  return t("{signs} in {where}", { signs: signs.join(separator), where });
}

function threadMark(session, offline) {
  const mark = el("span", agentClass(session.runtime));
  mark.setAttribute("aria-hidden", "true");
  mark.innerHTML = agentIcon(session.runtime);
  const dot = el("span", `dot ${offline ? "unknown" : dotState(session)}`);
  if (asksYou(session)) dot.title = t("Open the question or terminal");
  else if (dot.classList.contains("attention")) dot.title = t("Clear the unread status");
  if (!offline && idleTasks(session)) mark.append(el("i", "task-ring"));
  mark.append(dot);
  return { mark, dot };
}

const HELD_ICON = '<svg viewBox="0 0 20 20" aria-hidden="true"><path d="M3 5.5h14v9.5H3zM3.5 6l6.5 5 6.5-5"/></svg>';
const heldWords = (count) => t(count === 1
  ? "{count} message from another agent waits for you"
  : "{count} messages from another agent wait for you", { count });

function heldMark(count) {
  const mark = el("span", "thread-held", count > 1 ? String(count) : "");
  mark.setAttribute("aria-hidden", "true");
  mark.insertAdjacentHTML("afterbegin", HELD_ICON);
  return mark;
}

function threadRow(session, offline) {
  const button = el("button", "thread");
  button.type = "button";
  button.dataset.session = session.id;
  button.dataset.host = session.host || "";
  const title = session.title || t("(untitled)");
  const tasks = idleTasks(session);
  const description = [offline ? t("Saved session. Machine offline") : stateLabel(session), tasks && taskWords(tasks), session.held && heldWords(session.held.length)]
    .filter(Boolean).join(". ");
  button.classList.toggle("cached", offline);
  button.classList.toggle("asks", asksYou(session));
  button.classList.toggle("holds", Boolean(session.held));
  button.title = [title, description, offline ? "" : session.statusDetail].filter(Boolean).join(". ");
  button.setAttribute("aria-label", `${title}. ${agentName(session.runtime)}. ${description}.`);
  button.setAttribute("aria-current", String(sameSelection(session)));
  const { mark, dot } = threadMark(session, offline);
  // The row is one button, so the dot is a pointer shortcut inside it. A keyboard
  // clears the row when it opens the session.
  button.addEventListener("click", (event) => {
    acknowledgeSession(session.id, session.host);
    const clears = !asksYou(session) && dot.classList.contains("attention") && event.target === dot;
    if (!clears) selectSession(session.id, session.host);
  });
  const main = el("span", "thread-main");
  main.append(el("span", "thread-title", title), el("span", "thread-meta", threadLine(session, offline)));
  button.append(mark, main, el("span", "thread-time", relativeTime(session.updatedAt)));
  if (session.held) button.append(heldMark(session.held.length));
  return button;
}

function loadingRow() {
  const row = el("div", "thread-loading");
  row.append(el("span", "spinner"), el("span", "", t("Loading sessions")));
  return row;
}

const CAVE_ART = `
  <svg class="cave-back" viewBox="0 0 160 112" aria-hidden="true">
    <path fill="#4E6D48" stroke="#101D16" stroke-width="4" stroke-linejoin="round" d="M8 106C10 88 20 72 34 60C34 46 44 34 58 26C64 16 76 8 88 8C102 8 114 16 122 28C138 36 148 50 150 64C156 76 158 92 156 106Z"/>
    <path fill="#829C5C" d="M36 60C38 48 48 38 62 31C68 22 78 15 88 15C100 15 110 21 117 31C132 39 141 51 144 64C132 54 114 48 96 48C74 48 52 53 36 60Z"/>
    <path fill="#A3BA73" d="M58 26C64 16 76 8 88 8C102 8 114 16 122 28C110 21 101 18 90 18C78 18 67 21 58 26Z"/>
    <path fill="#19271A" stroke="#101D16" stroke-width="4" stroke-linejoin="round" d="M48 106C46 88 50 74 60 64C68 56 78 51 88 51C100 51 112 56 120 65C129 75 132 89 130 106Z"/>
    <path fill="#4E6D48" d="M36 74L44 70L49 78L42 82Z"/>
    <path fill="#A3BA73" d="M126 76L135 72L138 80L130 84Z"/>
    <path fill="#829C5C" d="M28 90L36 86L40 94L31 97Z"/>
  </svg>
  <div class="connecting-troll-clip"></div>
  <svg class="cave-front" viewBox="0 0 160 112" aria-hidden="true">
    <path fill="#19271A" stroke="#101D16" stroke-width="4" stroke-linejoin="round" d="M22 106C38 96 54 96 68 101C80 105 96 105 108 100C122 95 136 96 150 106Z"/>
    <path fill="#829C5C" d="M32 103C44 99 54 100 64 103C52 104 42 105 32 103Z"/>
    <path fill="#4E6D48" stroke="#101D16" stroke-width="3" stroke-linejoin="round" d="M118 103L126 99L133 104L130 108L121 108Z"/>
  </svg>`;

function caveScene(mood) {
  const cave = el("div", "connecting-cave");
  cave.innerHTML = CAVE_ART;
  cave.querySelector(".connecting-troll-clip").append(figure(mood));
  return cave;
}

/** The first connection has no session list yet. The troll peeks out of his cave while the state arrives. */
function connectingList() {
  const box = el("div", "threads-connecting");
  box.setAttribute("role", "status");
  box.setAttribute("aria-live", "polite");
  const art = el("div", "connecting-art");
  art.setAttribute("aria-hidden", "true");
  art.append(caveScene("awake"));
  const title = el("p", "connecting-title");
  const dots = el("span", "connecting-dots");
  dots.setAttribute("aria-hidden", "true");
  for (let i = 0; i < 3; i += 1) dots.append(el("i"));
  title.append(document.createTextNode(t("Connecting to sessions")), dots);
  const rows = el("div", "connecting-rows");
  rows.setAttribute("aria-hidden", "true");
  for (let i = 0; i < 3; i += 1) {
    const row = el("div", "connecting-row");
    const lines = el("span", "connecting-lines");
    lines.append(el("i"), el("i"));
    row.append(el("span", "connecting-mark"), lines);
    rows.append(row);
  }
  box.append(art, title, rows);
  return box;
}

function machineGroup(group, sessions, expanded, withCave = false) {
  const rows = sessions.filter((session) => groupOf(session) === group);
  if (Object.hasOwn(state.remoteErrors, group) && group !== "Local") {
    return [offlineGroup(group, rows.length, expanded.has(group), withCave), ...rows.map((session) => threadRow(session, true))];
  }
  const loading = group !== "Local" && (state.remoteLoading || []).includes(group);
  const label = group === "Local" ? t("Local") : group;
  if (rows.length) return [el("div", "group-label", label), ...rows.map((session) => threadRow(session, false))];
  return loading ? [el("div", "group-label", label), loadingRow()] : [];
}

let glideKey = "";
let glidePlace = "";

/** Puts the highlight behind the open session. It glides only when you open another one. */
function placeFocusGlide() {
  const row = threadsEl.querySelector('.thread[aria-current="true"]');
  focusGlide.classList.toggle("shown", Boolean(row));
  if (!row) return;
  const place = `translateY(${threadsEl.offsetTop + row.offsetTop}px) scaleY(${row.offsetHeight / 100})`;
  if (place === glidePlace) return;
  // An opened session can change its place at once, so a glide on its way keeps going.
  const travels = Boolean(glideKey) && (glideKey !== selectionKey() || focusGlide.getAnimations().length > 0);
  focusGlide.classList.toggle("moves", travels);
  glideKey = selectionKey();
  glidePlace = place;
  focusGlide.style.transform = place;
}

function showSelectedThread() {
  if (ui.selectedThreadId === selectionKey()) return;
  for (const button of threadsEl.querySelectorAll(".thread[data-session]")) {
    const rowKey = sessionKey(button.dataset.session, button.dataset.host);
    button.setAttribute("aria-current", String(rowKey === selectionKey()));
  }
  ui.selectedThreadId = selectionKey();
  placeFocusGlide();
  followFocusedRow();
}

/** On a phone the troll sits on the list. He sleeps while no agent needs you. */
function renderPorch() {
  const mood = state.sessions.some(waitsForYou) ? "awake" : "asleep";
  const troll = brandEl.querySelector(".peek");
  if (troll?.dataset.mood === mood) return;
  troll?.remove();
  brandEl.append(peek(mood));
}

/** What the keyboard is on: the row of a session, or the heading of an offline machine. */
function listPlace(node) {
  const row = node.closest("[data-host]");
  return row ? sessionKey(row.dataset.session || "", row.dataset.host) : "";
}

function focusListPlace(place) {
  const row = [...threadsEl.querySelectorAll("[data-host]")].find((one) => listPlace(one) === place);
  (row?.querySelector("summary") || row)?.focus({ preventScroll: true });
}

/** The time of a row goes on while nothing else in the list changes. */
function showThreadTimes() {
  const times = new Map(state.sessions.map((session) => [sessionKey(session.id, session.host), relativeTime(session.updatedAt)]));
  for (const row of threadsEl.querySelectorAll(".thread")) {
    const shown = row.querySelector(".thread-time");
    const time = times.get(listPlace(row)) ?? shown.textContent;
    if (shown.textContent !== time) shown.textContent = time;
  }
}

function renderThreads() {
  $("#menu-btn").classList.toggle("waiting", state.sessions.some((session) => waitsForYou(session) && !sameSelection(session)));
  const signature = JSON.stringify([
    ui.loaded,
    state.remoteErrors,
    state.remoteLoading,
    state.sessions.map((session) => [
      session.id,
      session.host,
      session.title,
      dotState(session),
      needsTerminalInput(session),
      session.held,
      session.tasks,
      session.statusDetail,
      session.runtime,
      session.profile,
      session.cwd,
    ]),
  ]);
  if (signature === ui.sessionsSignature) {
    showThreadTimes();
    showSelectedThread();
    return;
  }
  ui.sessionsSignature = signature;
  ui.selectedThreadId = selectionKey();
  renderPorch();

  const asking = state.sessions.filter(asksYou);
  const rest = state.sessions.filter((session) => !asksYou(session));
  const hosts = [
    ...rest.map(groupOf),
    ...(state.remoteLoading || []),
    ...Object.keys(state.remoteErrors),
  ];
  const remote = [...new Set(hosts)].filter((host) => host !== "Local").sort((a, b) => a.localeCompare(b));
  const expanded = new Set(Array.from(threadsEl.querySelectorAll(".host-offline[open]"), (item) => item.dataset.host));
  // One cave for the whole list, on the first offline machine, even when several are offline.
  const caveHost = remote.find((host) => Object.hasOwn(state.remoteErrors, host));
  const rows = [
    ...asking.map((session) => threadRow(session, false)),
    ...["Local", ...remote].flatMap((group) => machineGroup(group, rest, expanded, group === caveHost)),
  ];
  const shown = !ui.loaded ? [connectingList()] : rows.length ? rows : [el("p", "threads-empty", t("No tmux sessions."))];
  const focused = threadsEl.contains(document.activeElement) ? listPlace(document.activeElement) : "";
  threadsEl.replaceChildren(...shown);
  if (focused) focusListPlace(focused);
  placeFocusGlide();
  followFocusedRow();
  updateThreadScroll();
}

/** On a phone the plan usage is the end of the list, so the rows get the height. */
function placeUsage() {
  if (phoneLayout.matches) threadsScroll.append(usageEl);
  else $("#threads-wrap").after(usageEl);
  updateThreadScroll();
}

/** The agent is done, but its task is not. This line stands where "Working" was. */
function renderTaskLine(session) {
  const count = idleTasks(session);
  taskLine.hidden = !count || !workingIndicator.hidden;
  if (taskLine.hidden) return;
  const running = messagesReady(session.id) ? ui.messages.filter((message) => isRunningTask(message) && message.tool.kind === "shell") : [];
  const started = count === 1 && running.length === 1 ? relativeTime(Date.parse(running[0].ts)) : "";
  taskLine.querySelector("b").textContent = taskWords(count);
  taskLine.querySelector("span").textContent = started ? t(" for {time}", { time: started }) : "";
}

/** Escape stops the turn in Claude Code, Codex and Pi. In a prompt it would answer, and in an
    idle agent a second one opens the older messages, so Stop needs a turn that runs. */
function stoppable() {
  const row = state.sessions.find(sameSelection);
  const works = row && ui.confirmed && dotState(row) === "working" && !needsTerminalInput(row);
  return works && row.paneId && agentKind(row.runtime) && !hostOffline(row) ? row : null;
}

/** The agent needs a moment to stop. Until then a second Escape could reach it while idle. */
const STOPS_IN = 6000;
const stopping = { key: "", timer: 0 };

function renderStop() {
  const row = stoppable();
  if (!row && stopping.key === selectionKey()) stopping.key = "";
  const waits = stopping.key === selectionKey();
  stopBtn.hidden = !row;
  stopBtn.disabled = waits || terminalOffline;
  const label = waits ? t("Stopping") : t("Stop");
  if (stopBtn.textContent !== label) stopBtn.textContent = label;
}

async function stopAgent() {
  const row = stoppable();
  if (!row || stopBtn.disabled) return;
  const key = selectionKey();
  const free = () => {
    if (stopping.key === key) stopping.key = "";
    renderStop();
  };
  clearTimeout(stopping.timer);
  stopping.key = key;
  renderStop();
  try {
    if (await pressStop(row)) stopping.timer = setTimeout(free, STOPS_IN);
    else free();
  } catch (error) {
    free();
    const lost = !error.message || error instanceof TypeError || error instanceof DOMException;
    toast(lost ? t("The stop may not have arrived. Check the terminal.") : error.message, "negative");
  }
}

/** True when the terminal of this session got the key. */
async function pressStop(row) {
  // The news of a prompt can be late, so look at the terminal before the key.
  const prompt = await promptIn(row);
  const now = stoppable();
  const same = now && ["id", "host", "runtime", "paneId"].every((name) => now[name] === row[name]);
  if (!same) return false;
  if (prompt) {
    toast(t("The agent waits for an answer now, so nothing was stopped."), "negative");
    openScreen();
    return false;
  }
  const { response, reply } = await sessionRequest(row, "keys", { key: "Escape" }, 15000);
  if (!response.ok || reply?.ok !== true) throw new Error(reply?.error);
  return true;
}

/** The words of an open prompt in the terminal of a session, or nothing. */
async function promptIn(session) {
  const query = new URLSearchParams({ host: session.host, expectedPaneId: session.paneId });
  const response = await fetch(`/api/sessions/${encodeURIComponent(session.id)}/screen?${query}`, { cache: "no-store", signal: AbortSignal.timeout(15000) });
  const screen = await response.json();
  if (!response.ok) throw new Error(screen.error);
  return screen.prompt;
}

function renderHeader() {
  search.sync();
  const selected = state.selected;
  const listed = ui.selectedId
    ? state.sessions.find((item) => sameSelection(item))
    : null;
  const session = ui.selectedId
    ? sameSelection(selected)
      ? selected
      : listed
    : null;
  const unavailable = hostOffline(session);
  workingIndicator.hidden = unavailable || !(sameSelection(selected) && dotState(selected) === "working");
  renderTaskLine(listed);
  const screenButton = $("#screen-btn");
  const needsInput = !unavailable && sameSelection(session) && needsTerminalInput(session);
  toolsToggle.disabled = !session || unavailable;
  if (toolsToggle.disabled && toolsPopover.matches(":popover-open")) toolsPopover.hidePopover();
  headMark.hidden = !session;
  names.sync(session);
  if (!session) {
    titleEl.textContent = t("No session selected");
    metaEl.textContent = t("Claude Code, Codex and Pi sessions in tmux appear here.");
    hostEl.hidden = true;
    statusEl.className = "status-pill";
    statusEl.textContent = "";
    tasksBtn.disabled = true;
    $("#files-btn").disabled = true;
    $("#screen-btn").disabled = true;
    return;
  }

  titleEl.textContent = session.title || t("(untitled)");
  const runtime = session.runtime;
  const place = placeOf(session);
  const sep = currentLanguage() === "zh-TW" ? "，" : ", ";
  const profile = session.profile && session.profile !== place ? `${sep}${session.profile}` : "";
  const machine = groupOf(session) === "Local" ? "" : `${sep}${session.host}`;
  metaEl.textContent = t("{agent} in {place}{profile}{machine}", { agent: agentName(runtime), place, profile, machine });
  headMark.className = agentClass(runtime);
  if (headMark.dataset.runtime !== runtime) headMark.innerHTML = agentIcon(runtime);
  headMark.dataset.runtime = runtime;

  const dot = dotState(session);
  const showStatus = !unavailable && !needsInput && dot !== "working" && dot !== "ready";
  statusEl.className = showStatus ? `status-pill visible ${dot}` : "status-pill";
  statusEl.textContent = showStatus ? stateLabel(session) : "";
  statusEl.title = session.statusDetail ||
    (dot === "unknown" ? t("The app has no live status from the agent yet.") : "");

  hostEl.hidden = !unavailable;
  hostEl.textContent = unavailable ? t("{host} offline", { host: session.host }) : "";
  tasksBtn.disabled = unavailable;
  $("#files-btn").disabled = unavailable;
  screenButton.disabled = unavailable;
}

async function sessionRequest(session, action, body, timeoutMs) {
  const response = await fetch(`/api/sessions/${encodeURIComponent(session.id)}/${action}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    signal: AbortSignal.timeout(timeoutMs),
    body: JSON.stringify({ ...body, expectedHost: session.host, expectedPaneId: session.paneId }),
  });
  const reply = await response.json().catch(() => null);
  return { response, reply };
}

const names = sessionName({
  session: () => state.sessions.find(sameSelection),
  keyOf: (session) => sessionKey(session.id, session.host),
  // With an open prompt, the text would answer that prompt.
  canRename: (session) => Boolean(renameCommand(session?.runtime)) && !terminalOffline && !hostOffline(session) && !needsTerminalInput(session),
  command: (session) => renameCommand(session.runtime),
  report: (message) => toast(message, "negative"),
  show(session, title) {
    const same = (row) => row && sessionKey(row.id, row.host) === sessionKey(session.id, session.host);
    for (const row of [...state.sessions, state.selected].filter(same)) row.title = title;
    renderHeader();
    renderThreads();
  },
  async send(session, text) {
    try {
      const { response, reply } = await sessionRequest(session, "messages", { text, requestId: newRequestId() }, 30000);
      return response.ok && reply?.ok ? "" : reply?.error || t("The session was not renamed.");
    } catch {
      return t("The new name may not have arrived. Check the terminal.");
    }
  },
});

const question = questionPanel($("#question"), {
  agentName: (session) => agentName(session.runtime),
  offline: () => terminalOffline,
  newId: () => newRequestId(),
  openTerminal: () => showPanel({ view: "terminal" }, $("#screen-btn")),
  report: (message) => toast(message, "negative"),
  screenHtml: (text) => ansiHtml(trimScreen(text)),
  async readScreen(session, signal) {
    const query = new URLSearchParams({ host: session.host, expectedPaneId: session.paneId });
    const response = await fetch(`/api/sessions/${encodeURIComponent(session.id)}/screen?${query}`, { cache: "no-store", signal });
    const data = await response.json();
    if (!response.ok || typeof data.text !== "string") throw new Error(data.error || t("Could not read the terminal."));
    return trimScreen(data.text);
  },
  async sendKey(session, key) {
    const unconfirmed = t("Your keys may not have arrived. Check the terminal before you type again.");
    const { response, reply } = await sessionRequest(session, "keys", { key }, 15000).catch(() => {
      throw new Error(unconfirmed);
    });
    if (!response.ok || reply?.ok !== true) throw new Error(reply?.error || unconfirmed);
  },
  async sendAnswer(session, answer) {
    try {
      const { response, reply } = await sessionRequest(session, "answer", answer, 45000);
      if (response.ok && reply?.ok === true) return { ok: true };
      const uncertain = !reply?.error || ["unconfirmed", "in_progress"].includes(reply.code);
      return { ok: false, uncertain, message: reply?.error };
    } catch {
      return { ok: false, uncertain: true };
    }
  },
});

/** The server writes its reasons for the agent that asked. These are the ones that you can solve here. */
const HELD_PROBLEMS = {
  busy: () => t("This session works on something else. Try again when it is done."),
  waiting: () => t("This session waits for your answer first."),
  draft: () => t("This session has text in its input box, or it shows a menu. Look at its terminal first."),
  scan: () => t("The server could not look at this session. Try again."),
};

const held = heldPanel($("#held"), {
  agentName: (session) => agentName(session.runtime),
  offline: () => terminalOffline,
  report: (message) => toast(message, "negative"),
  // The turn of the sender ended when its message had to wait, and nothing wakes it up.
  sent: (sender) => toast(t("Sent. Now tell {sender} to read the answer.", { sender })),
  room: makeRoom,
  agentMark,
  clock,
  async load(session) {
    const query = new URLSearchParams({ host: session.host });
    const path = `/api/sessions/${encodeURIComponent(session.id)}/held?${query}`;
    const response = await fetch(path, { cache: "no-store", signal: AbortSignal.timeout(15000) }).catch(() => null);
    const data = await response?.json().catch(() => null);
    if (!response?.ok || !Array.isArray(data?.held)) throw new Error(data?.error || t("Could not read the message that waits."));
    return data.held;
  },
  async act({ id, host }, { task, receiverMode }, action) {
    const lost = t("The server did not answer. Look at the conversation before you try again.");
    try {
      const { response, reply } = await sessionRequest({ id, host }, "held", { task, receiverMode, action }, 45000);
      return response.ok ? "" : HELD_PROBLEMS[reply?.code]?.() || reply?.error || lost;
    } catch {
      return lost;
    }
  },
});

/** A message that waits stands above the message box. A question of the session comes first. */
function renderHeld() {
  // After a switch the last conversation stays for two frames, and so does its card.
  if (ui.renderedSessionKey && ui.renderedSessionKey !== selectionKey()) return;
  const row = state.sessions.find(sameSelection);
  held.update(needsTerminalInput(row) ? null : row);
}

const GLIDE = { duration: 260, easing: "cubic-bezier(0.32, 0.72, 0, 1)" };
let room = 0;
let glides = [];

/** Keeps the end of the conversation above the card. The text glides up with the card, but
    text that you read further up stays where it is. */
function makeRoom(height, atOnce = false) {
  if (height === room) return;
  room = height;
  toastWrap.style.setProperty("--card-room", `${height}px`);
  const follows = nearBottom() && !ui.anchorUser;
  const place = () => chatInner.getBoundingClientRect().top;
  const before = place();
  for (const glide of glides) glide.cancel();
  chatEl.style.paddingBottom = height ? `${height}px` : "";
  if (follows) chatEl.scrollTop = chatEl.scrollHeight;
  const moved = before - place();
  const still = atOnce || !moved || window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  glides = still ? [] : [...chatEl.children].map((part) => part.animate({ translate: [`0 ${moved}px`, "0 0"] }, GLIDE));
  glidesToEnd = follows && !still;
  if (still) return;
  glides[0].onfinish = () => {
    glidesToEnd = false;
    // Only now it is clear which message of yours is out of sight.
    updateJumpUser();
  };
}

function renderQuestion(session) {
  mainEl.classList.toggle("asks", Boolean(session));
  question.update(session);
}

/** A growing question panel covers no text: the conversation moves up with it. */
function followQuestion() {
  let height = 0;
  new ResizeObserver(([entry]) => {
    const grown = entry.contentRect.height - height;
    height = entry.contentRect.height;
    // The message box holds the question, but its troll stands above the box.
    const troll = $("#question .peek")?.offsetHeight || 0;
    toastWrap.style.setProperty("--question-room", `${troll}px`);
    if (grown > 0 && !ui.anchorUser) chatEl.scrollTop += grown;
  }).observe($("#question"));
}

function renderComposer() {
  const session = state.selected;
  const selected = sameSelection(session);
  const unavailable = selected && hostOffline(session);
  const prompt = selected && !unavailable && needsTerminalInput(session);
  // A remembered session can hold a question that has an answer by now.
  renderQuestion(prompt && ui.confirmed ? session : null);
  // A lost connection stops Send only. The draft stays open for writing.
  composerEl.disabled = !selected || unavailable || prompt;
  if (unavailable) composerEl.placeholder = t("{host} is offline. This session is read-only.", { host: session.host });
  else if (!session) composerEl.placeholder = t("Choose a session to write.");
  else if (prompt) composerEl.placeholder = t("{agent} needs you", { agent: agentName(session.runtime) });
  else composerEl.placeholder = t("Tell {agent} what to do", { agent: agentName(session.runtime) });
  // Opening the tray on a short phone screen shouldn't hide the last caption.
  const follow = attachmentTray.hidden && attachments.count() && nearBottom();
  attachments.render();
  if (follow) chatEl.scrollTop = chatEl.scrollHeight;
  sendBtn.disabled = composerEl.disabled || (!composerEl.value.trim() && !attachments.count())
    || attachments.busy() || terminalOffline || ui.sending.has(selectionKey());
  const hint = $("#composer-hint-text");
  if (hint) {
    hint.textContent = unavailable
      ? t("You can send messages when the machine reconnects.")
      : t("Enter to send. Shift+Enter for a new line.");
  }
  renderHeld();
  renderStop();
}

function captureEarlierAnchor() {
  const chatTop = chatEl.getBoundingClientRect().top;
  const visible = [...chatInner.querySelectorAll(".turn.user, .message-text")].filter(
    (node) => node.getBoundingClientRect().bottom > chatTop + 1,
  );
  const first = visible[0] || chatInner.querySelector(".turn");
  if (!first) return null;
  return {
    kind: first.classList.contains("user") ? "user" : first.classList.contains("message-text") ? "text" : "turn",
    seq: first.dataset.seq || "",
    top: first.getBoundingClientRect().top - chatTop,
  };
}

function earlierAnchorSelector(anchor) {
  const seq = CSS.escape(anchor.seq);
  if (anchor.kind === "user") return `.turn.user[data-seq="${seq}"]`;
  if (anchor.kind === "text") return `.message-text[data-seq="${seq}"]`;
  return `.turn[data-seq="${seq}"]`;
}

function settleEarlierAnchor(anchor, tries = 0) {
  // A new load or real user input replaces or clears the anchor. Stop at once,
  // because the next correction would undo the user's scroll.
  if (ui.earlierAnchor !== anchor) return;
  if (!anchor.seq) {
    ui.earlierAnchor = null;
    return;
  }
  const turn = chatInner.querySelector(earlierAnchorSelector(anchor));
  if (turn) {
    const chatTop = chatEl.getBoundingClientRect().top;
    const delta = turn.getBoundingClientRect().top - chatTop - anchor.top;
    if (Math.abs(delta) > 1) chatEl.scrollTop += delta;
  }
  if (tries > 0) {
    requestAnimationFrame(() => settleEarlierAnchor(anchor, tries - 1));
  } else {
    ui.earlierAnchor = null;
  }
}

// A session id can repeat on two machines. Every read carries the host the
// panel is showing so the server can refuse an ambiguous target.
function sessionHost(sessionId) {
  if (sessionId === ui.selectedId) return ui.selectedHost;
  return state.selected?.id === sessionId ? state.selected.host || "" : "";
}
function hostQuery(sessionId) {
  const host = sessionHost(sessionId);
  return host ? `host=${encodeURIComponent(host)}` : "";
}

function renderHistoryMore() {
  const show = Boolean(state.selected && !hostOffline(state.selected) && ui.hasEarlier);
  historyMore.hidden = !show;
  historyBtn.disabled = ui.earlierLoading;
  historyBtn.textContent = ui.earlierLoading ? t("Loading earlier messages") : t("Load earlier messages");
}

/** The messages on the page stay, so this says that they can be old. */
function renderTranscriptNotice() {
  const error = state.selected?.transcriptError || "";
  const words = error && t(error);
  const span = transcriptNotice.querySelector("span");
  if (transcriptNotice.hidden === !error && span.textContent === words) return;
  const stick = nearBottom();
  transcriptNotice.hidden = !error;
  span.textContent = words;
  if (stick && !ui.anchorUser) chatEl.scrollTop = chatEl.scrollHeight;
}

async function loadEarlier() {
  if (!ui.selectedId || !ui.hasEarlier || ui.earlierLoading) return;
  ui.anchorUser = false;
  const sessionId = ui.selectedId;
  const started = sessionKey(sessionId, ui.selectedHost);
  const before = ui.earliest;
  ui.earlierLoading = true;
  renderHistoryMore();
  try {
    const response = await fetch(
      `/api/sessions/${encodeURIComponent(sessionId)}/earlier?before=${encodeURIComponent(before)}&limit=50&${hostQuery(sessionId)}`,
      { cache: "no-store" },
    );
    const data = await response.json().catch(() => ({}));
    if (sessionKey(ui.selectedId, ui.selectedHost) !== started || ui.messagesSessionId !== started || ui.earliest !== before) return;
    if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
    const messages = Array.isArray(data.messages) ? data.messages : [];
    if (messages.length) {
      const known = new Set(ui.messages.map((message) => message.seq));
      const fresh = messages.filter((message) => !known.has(message.seq));
      if (fresh.length) {
        ui.earlierAnchor = captureEarlierAnchor();
        ui.messages = fresh.concat(ui.messages);
        ui.chatStructure = "";
      }
    }
    if (typeof data.earliestSeq === "number") ui.earliest = data.earliestSeq;
    ui.hasEarlier = Boolean(data.hasEarlier);
    ui.earlierFailed = false;
  } catch (error) {
    if (sessionKey(ui.selectedId, ui.selectedHost) !== started) return;
    ui.earlierFailed = true;
    toast(t(error.message || "Could not load earlier messages."), "negative");
  } finally {
    ui.earlierLoading = false;
    scheduleRender();
  }
}

const search = conversationSearch({
  ui, chat: chatEl, main: mainEl, menu: toolsPopover, selectionKey, hostQuery, messagesReady, nearBottom, captureEarlierAnchor, render, clock, agentName,
  session: () => state.sessions.find(sameSelection) || (sameSelection(state.selected) ? state.selected : null),
  offline: hostOffline,
});

let renderQueued = false;

function scheduleRender() {
  if (renderQueued) return;
  renderQueued = true;
  requestAnimationFrame(() => {
    renderQueued = false;
    render();
  });
}

function render() {
  renderThreads();
  renderHeader();
  renderHistoryMore();
  renderTranscriptNotice();
  renderChat();
  linkSenders();
  updateToolBadges();
  renderComposer();
  dockPanel();
  if (panelRoute && tabOf(panelRoute) === "files" && !fileIndex.hidden) renderFiles();
  if (panelRoute?.view === "tasks") renderTasks();
  if (!state.selected && drawerLayout.matches) {
    if (!ui.emptyMenuShown) {
      ui.emptyMenuShown = true;
      openMenu();
    }
  } else if (state.selected && ui.emptyMenuShown) {
    ui.emptyMenuShown = false;
    closeMenu();
  }
}

function pickSession() {
  const live = state.sessions.filter((session) => !hostOffline(session));
  const needs = live.find(needsTerminalInput);
  if (needs) return needs;
  const unread = live.find((session) => dotState(session) === "attention");
  if (unread) return unread;
  const busy = live.find((session) => dotState(session) === "working");
  if (busy) return busy;
  return live[0] || state.sessions[0] || null;
}

// One session id can exist on two machines, so transcript state keys on the pair.
function sessionKey(id, host) {
  return `${host || ""}\n${id}`;
}
function sameSelection(row) {
  return Boolean(row) && row.id === ui.selectedId && (row.host || "") === ui.selectedHost;
}
// Per-session console state keys on the host too. One id can exist on two machines.
function selectionKey() {
  return sessionKey(ui.selectedId, ui.selectedHost);
}
// Unsent text belongs to one host and session, and survives a reload or a browser restart.
const DRAFT_PREFIX = "rct.draft.";
const draftStorageKey = (key) => `${DRAFT_PREFIX}${encodeURIComponent(key)}`;

function storedDraft(key) {
  if (!key) return "";
  if (ui.drafts.has(key)) return ui.drafts.get(key);
  return storage.get(draftStorageKey(key)) || "";
}

function saveDraft(key, value) {
  if (!key) return;
  if (value) {
    ui.drafts.set(key, value);
    storage.set(draftStorageKey(key), value);
  } else {
    ui.drafts.delete(key);
    storage.remove(draftStorageKey(key));
  }
}

function loadComposerDraft() {
  const key = ui.selectedId ? selectionKey() : "";
  if (ui.draftKey === key) return;
  ui.draftKey = key;
  composerEl.value = key ? storedDraft(key) : "";
  if (key) {
    attachments.restore(key);
    void restoreUnsent(key);
  }
  resizeComposer();
}

// A sent message leaves the box, so a copy stays on the device until the server has it.
const restoredUnsent = new Set();
const unsentPrefix = (key) => `rct.unsent.${encodeURIComponent(key)}/`;

function keepUnsent(key, { requestId, text, shown, after, command, state: progress, reason, ts, attached }) {
  const copy = { requestId, text, shown, after, command, state: progress, reason, ts, parts: attached.length };
  storage.set(unsentPrefix(key) + requestId, JSON.stringify(copy));
}

function forgetUnsent(key, entry) {
  storage.remove(unsentPrefix(key) + entry.requestId);
  if (entry.attached.length) attachments.forget(entry.requestId);
}

/** Shows what the last page could not confirm. It is never sent again by itself. */
async function restoreUnsent(key) {
  if (restoredUnsent.has(key)) return;
  restoredUnsent.add(key);
  const copies = storage.keys().filter((name) => name.startsWith(unsentPrefix(key)))
    .map((name) => JSON.parse(storage.get(name)))
    .sort((one, other) => one.ts.localeCompare(other.ts));
  for (const copy of copies) {
    outbox.restore(key, copy, copy.parts ? await attachments.kept(key, copy.requestId) : []);
  }
  if (!copies.length || selectionKey() !== key) return;
  settleOutbox(key);
  refreshOutbox();
}

function persistComposerDraft() {
  if (ui.draftKey && ui.draftKey === selectionKey()) saveDraft(ui.draftKey, composerEl.value);
}
// True when the loaded transcript belongs to the selected session on its host.
function messagesReady(sessionId) {
  return Boolean(sessionId) && ui.messagesSessionId === sessionKey(sessionId, ui.selectedHost);
}
function rememberSelection() {
  if (ui.selectedId) {
    storage.set("rct.selected", ui.selectedId);
    storage.set("rct.selectedHost", ui.selectedHost);
  } else {
    storage.remove("rct.selected");
    storage.remove("rct.selectedHost");
  }
}

function applyMessages(selected) {
  const key = sessionKey(selected.id, selected.host);
  const fresh = key !== ui.messagesSessionId;
  if (fresh) ui.messagesSessionId = key;
  if (fresh || selected.reset) {
    ui.messages = [];
    ui.scrollBottom = true;
    ui.anchorUser = false;
    ui.earliest = typeof selected.earliestSeq === "number" ? selected.earliestSeq : 0;
    ui.hasEarlier = Boolean(selected.hasEarlier);
    ui.gapAfter = null;
    ui.liveFrom = ui.earliest;
    if (selected.nextSeq < ui.after) outbox.restart(key);
  }
  // A poll and the stream can overlap, and then both bring the same message.
  const known = new Set(ui.messages.map((message) => message.seq));
  for (const message of selected.messages || []) if (!known.has(message.seq)) ui.messages.push(message);
  for (const update of selected.toolUpdates || []) {
    const index = ui.messages.findIndex((message) => message.seq === update.seq);
    if (index >= 0) ui.messages[index] = update;
  }
  ui.after = typeof selected.nextSeq === "number" ? selected.nextSeq : ui.after;
  settleOutbox(key);
}

function settleOutbox(key) {
  const kept = ui.messagesSessionId === key ? ui : recent.get(key);
  if (!kept) return;
  // A search or an older page can load the same words from long ago.
  const live = kept.messages.filter((message) => message.seq >= kept.liveFrom);
  for (const entry of outbox.settle(key, live)) {
    attachments.release(entry.attached);
    forgetUnsent(key, entry);
  }
}

function apply(data) {
  const stick = nearBottom();
  ui.loaded = true;
  state.sessions = Array.isArray(data.sessions) ? data.sessions : [];
  names.settle(state.sessions, data.selected);
  clearCall();
  state.tmuxAvailable = data.tmuxAvailable !== false;
  const configError = data.configError || "";
  if (configErrorEl.textContent !== configError) {
    configErrorEl.textContent = configError;
    configErrorEl.hidden = !configError;
  }
  state.discoveryError = data.discoveryError || "";
  state.remoteErrors = data.remoteErrors || {};
  state.hosts = Array.isArray(data.hosts) ? data.hosts : [];
  if (panelRoute && hostOffline(state.sessions.find((s) => sameSelection(s)))) closePanel(false);
  if (terminalView) verifyTerminalTarget(terminalView);
  state.remoteLoading = Array.isArray(data.remoteLoading) ? data.remoteLoading : [];
  state.starters = Array.isArray(data.starters) ? data.starters : [];
  state.serverTime = data.serverTime || Date.now();

  if (!ui.selectedId) {
    const preferred = pickSession();
    if (preferred) {
      switchComposer(preferred.id, preferred.host);
      ui.after = 0;
      ui.since = 0;
      ui.scrollBottom = true;
      rememberSelection();
      startEvents();
    }
  }

  // A restored id has no host yet. The server answers only for one unambiguous row, so take its host.
  if (data.selected && ui.selectedId === data.selected.id && !ui.selectedHost) {
    ui.selectedHost = data.selected.host || "";
    rememberSelection();
  }
  if (data.selected && !sameSelection(data.selected)) {
    return;
  }

  let sessionChanged = false;
  if (data.selected && sameSelection(data.selected)) {
    sessionChanged = sessionKey(data.selected.id, data.selected.host) !== ui.messagesSessionId;
    state.selected = data.selected;
    ui.confirmed = true;
    applyMessages(data.selected);
    loadComposerDraft();
    finishRefresh(sessionKey(data.selected.id, data.selected.host));
  } else if (!data.selected && ui.selectedId) {
    const still = state.sessions.find(sameSelection);
    if (!still) {
      switchComposer(null);
      ui.after = 0;
      state.selected = null;
      ui.messages = [];
      ui.messagesSessionId = null;
      rememberSelection();
      closePanel(false);
      stopRefresh();
      startEvents();
    } else {
      stopRefresh();
    }
  } else if (!ui.selectedId) {
    state.selected = null;
    ui.messages = [];
    ui.messagesSessionId = null;
  }

  ui.since = state.serverTime;
  ui.scrollBottom = ui.scrollBottom || stick || Boolean(state.selected && state.selected.reset);
  if (ui.anchorUser) ui.scrollBottom = false;

  if (sessionChanged) {
    const sessionId = ui.selectedId;
    const now = Date.now();
    const paths = messageFilePaths(ui.messages)
      .filter((path) => {
        const cached = ui.fileChecks.get(`${selectionKey()}:${path}`);
        return !cached || now - cached.at >= FILE_CHECK_TTL_MS;
      })
      .slice(0, 300);
    const token = (ui.filePrefetchToken += 1);
    ui.filePrefetching = false;
    if (!hostOffline(state.selected) && paths.length && !fileChecksRest(selectionKey())) {
      ui.filePrefetching = true;
      ui.filePrefetchSession = sessionId;
      fetchFileExistence(sessionId, paths).finally(() => {
        if (token !== ui.filePrefetchToken) return;
        ui.filePrefetching = false;
        if (ui.selectedId === sessionId) scheduleRender();
      });
    }
  }
  if (ui.filePrefetching) return;
  scheduleRender();
}

async function fetchState() {
  const params = new URLSearchParams();
  if (ui.selectedId) params.set("session", ui.selectedId);
  if (ui.selectedHost) params.set("host", ui.selectedHost);
  params.set("after", String(ui.after));
  params.set("since", String(ui.since));
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 15000);
  try {
    const response = await fetch(`/api/state?${params.toString()}`, {
      cache: "no-store",
      signal: controller.signal,
    });
    if (!response.ok) throw httpError(response.status);
    return await response.json();
  } finally {
    clearTimeout(timer);
  }
}

function httpError(status) {
  const error = new Error(`HTTP ${status}`);
  error.status = status;
  return error;
}

/// A 401 means the session or device token is gone. Retrying cannot fix that, so the
/// console stops and asks the owner to open the panel again. `asked` is the value of
/// signIns when the request left: a late answer about an older session ends nothing.
function endSession(asked) {
  if (asked !== signIns) return;
  sessionEnded = true;
  clearTimeout(ui.pollTimer);
  stopEvents();
  if (phoneBridge()) authExpired();
  else unauthorized(SESSION_ENDED_MESSAGE);
}

/// The phone app holds a device token and can open a new session, so a 401 there
/// pauses the console and asks the app instead of replacing the page. The drafts,
/// attachments, selection and scroll stay because the DOM stays.
function phoneBridge() {
  return phoneView && window.PhoneBridge && typeof window.PhoneBridge.postMessage === "function"
    ? window.PhoneBridge
    : null;
}

/// Android gives the bridge to every frame, also to a file with its scripts on. The app
/// hands this page a key, and from then on it takes only messages that carry the key.
let phoneKey = "";

function sayToPhone(text) {
  phoneBridge()?.postMessage(phoneKey ? `${phoneKey}:${text}` : text);
}

function postToPhone(message) {
  sayToPhone(JSON.stringify(message));
}

/// The app draws the strip behind the status bar of the phone, so it needs this colour.
function tellBackground() {
  if (phoneBridge()) postToPhone({ type: "background", color: getComputedStyle(document.body).backgroundColor });
}

window.rcTrollSay = sayToPhone;
window.rcTrollSeal = (key) => {
  phoneKey = "";
  sayToPhone(`seal:${key}`);
  phoneKey = key;
  tellBackground();
};

let reauthPending = false;
/// Counts the sessions that the phone app opened in this page.
let signIns = 0;
/// True once boot bound the console. Before that, there is no DOM state to keep.
let booted = false;

function authExpired() {
  showReauth(true);
  // Several requests can fail at once. The app needs one request per episode.
  if (reauthPending) return;
  reauthPending = true;
  postToPhone({ type: "auth-expired" });
}

function showReauth(visible) {
  connection(connectionEl, "sign-in", visible);
}

/// The phone app calls this with the device token for this computer. The token
/// stays in this call: it is never stored or logged, and it never enters the URL.
window.rcTrollAuthenticate = async (token) => {
  let status = 0;
  try {
    const response = await fetch("/api/auth", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token: String(token || "") }),
    });
    status = response.status;
  } catch {
    status = 0;
  }
  // A later lost session is a new episode. The app guards against loops.
  reauthPending = false;
  if (status !== 200) {
    postToPhone({ type: "auth-failed", status });
    return false;
  }
  if (!booted) {
    // Boot stopped before the console was bound. The cookie is set now, and the
    // URL no longer holds a token, so a reload boots the console normally.
    postToPhone({ type: "auth-ok" });
    location.reload();
    return true;
  }
  signIns += 1;
  sessionEnded = false;
  showReauth(false);
  if (calledFor) selectSession(calledFor.id, calledFor.host);
  // Nothing pending is sent again. A send that failed with 401 kept its text.
  startEvents();
  postToPhone({ type: "auth-ok" });
  return true;
};

async function checkSession() {
  if (sessionEnded) return;
  const asked = signIns;
  try {
    const response = await fetch("/api/session", { cache: "no-store" });
    if (response.status === 401) endSession(asked);
  } catch {
    // Being offline is not an ended session. The poll loop keeps retrying.
  }
}

function nextDelay() {
  if (ui.failures) return Math.min(1000 * 2 ** ui.failures, 30000);
  if (ui.selectedId && !state.selected) return 250;
  if (outbox.waiting(selectionKey()).length) return 800;
  if (dotState(state.selected) === "working") return 1000;
  return 2500;
}

function schedule(delay) {
  clearTimeout(ui.pollTimer);
  if (document.hidden || sessionEnded) return;
  ui.pollTimer = setTimeout(poll, typeof delay === "number" ? delay : nextDelay());
}

async function poll() {
  if (ui.polling) return;
  ui.polling = true;
  const asked = signIns;
  try {
    const data = await fetchState();
    ui.failures = 0;
    setPollState(false);
    apply(data);
  } catch (error) {
    if (error.status === 401) {
      endSession(asked);
      return;
    }
    ui.failures = Math.min(ui.failures + 1, 5);
    setPollState(true);
  } finally {
    ui.polling = false;
    schedule();
  }
}

function stopEvents() {
  if (ui.events) {
    ui.events.close();
    ui.events = null;
  }
}

function startEvents() {
  stopEvents();
  if (sessionEnded) return;
  if (!("EventSource" in window)) {
    schedule(0);
    return;
  }
  const params = new URLSearchParams();
  if (ui.selectedId) params.set("session", ui.selectedId);
  if (ui.selectedHost) params.set("host", ui.selectedHost);
  params.set("after", String(ui.after));
  params.set("since", String(ui.since));
  const source = new EventSource(`/api/events?${params.toString()}`);
  ui.events = source;
  source.addEventListener("open", () => setPollState(false));
  source.addEventListener("state", (event) => {
    setPollState(false);
    try {
      apply(JSON.parse(event.data));
    } catch {
      /* ignore a malformed frame */
    }
  });
  source.addEventListener("error", () => {
    setPollState(true);
    void checkSession();
  });
}

function setPollState(offline) {
  offline ||= !navigator.onLine;
  const changed = terminalOffline !== offline;
  terminalOffline = offline;
  if (changed && offline) pauseTerminal();
  if (changed && !offline) void refreshScreen();
  connection(connectionEl, "server", offline);
  const label = offline ? t("Reconnecting") : t("Server connected");
  if (sideState.textContent !== label) sideState.replaceChildren(el("i"), document.createTextNode(label));
  sideState.classList.toggle("offline", offline);
  renderComposer();
}

function switchComposer(sessionId, host = "") {
  // Save the draft before the host changes, so it stays with its own session.
  persistComposerDraft();
  ui.selectedId = sessionId;
  ui.selectedHost = sessionId ? host || "" : "";
  hideSendError();
  loadComposerDraft();
}

// One clear per session is in flight at a time, and one receipt clears once.
const acknowledgements = new Map();
const acknowledging = new Set();

// Only a click, a focus on the message box or a phone notification clears. The page selects
// a session on its own when it loads, and a running task or an open prompt stays unread.
async function acknowledgeSession(id, host, { fromFocus = false } = {}) {
  // The row handler outlives later updates, so read what the list shows now.
  const session = state.sessions.find((item) => item.id === id && item.host === host);
  if (session?.status !== "needs_you" || hostOffline(session)) return;
  if (fromFocus && (dotState(session) !== "attention" || asksYou(session) || idleTasks(session) > 0)) return;
  const key = sessionKey(id, host);
  const receipt = JSON.stringify(session.receipt ?? null);
  if (acknowledging.has(key) || acknowledgements.get(key) === receipt) return;
  acknowledging.add(key);
  acknowledgements.set(key, receipt);
  try {
    const response = await fetch(`/api/sessions/${encodeURIComponent(id)}/acknowledge`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expectedHost: host, receipt: session.receipt }),
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
  } catch (error) {
    if (acknowledgements.get(key) === receipt) acknowledgements.delete(key);
    toast(t("Could not clear the status. {error}", { error: error.message }), "negative");
  } finally {
    acknowledging.delete(key);
  }
}

function selectSession(id, host = "") {
  if (!id) return;
  if (ui.selectedId === id && ui.selectedHost === host) {
    closeMenu();
    return;
  }
  rememberConversation();
  switchComposer(id, host);
  const known = recallConversation();
  ui.scrollBottom = true;
  ui.anchorUser = false;
  rememberSelection();
  const keepsPanel = (largeScreen.matches || splitActive()) && panelRoute && !hostOffline(state.selected);
  if (!keepsPanel) closePanel(false);
  closeMenu();
  clearTimeout(ui.loadingTimer);
  stopRefresh();
  if (!known) {
    ui.loadingStartedAt = Date.now();
    mainEl.classList.add("is-loading");
    mainEl.setAttribute("aria-busy", "true");
    ui.loadingTimer = setTimeout(finishSessionLoading, 5000);
  } else {
    refreshSession(selectionKey());
  }
  renderThreads();
  renderHeader();
  if (keepsPanel) carryPanel();
  renderComposer();
  startEvents();
  // The drawer starts to close first. Its slide then runs beside this work.
  requestAnimationFrame(() => requestAnimationFrame(() => {
    if (ui.selectedId !== id || ui.selectedHost !== host) return;
    render();
    chatInner.classList.add("arrives");
  }));
}

// Recent conversations stay in memory only, so nothing private is written to the device.
const RECENT_CONVERSATIONS = 12;
const recent = new Map();

function rememberConversation() {
  const selected = state.selected;
  if (!sameSelection(selected) || !messagesReady(selected.id)) return;
  const key = selectionKey();
  recent.delete(key);
  recent.set(key, { selected, messages: ui.messages, after: ui.after, since: ui.since, earliest: ui.earliest, hasEarlier: ui.hasEarlier, gapAfter: ui.gapAfter, liveFrom: ui.liveFrom });
  if (recent.size > RECENT_CONVERSATIONS) recent.delete(recent.keys().next().value);
}

/** Shows what is known about the session now. The server then sends only what changed. */
function recallConversation() {
  const key = selectionKey();
  const row = state.sessions.find(sameSelection);
  const kept = recent.get(key);
  // The server gives no profile with a conversation, so the line below the title has none.
  const known = { title: kept?.selected.title || row?.title, profile: "", transcriptError: null, reset: false };
  state.selected = row ? { ...kept?.selected, ...row, ...known } : null;
  ui.confirmed = false;
  ui.messages = kept?.messages || [];
  ui.messagesSessionId = kept ? key : null;
  ui.after = kept?.after || 0;
  ui.since = kept?.since || 0;
  ui.earliest = kept?.earliest || 0;
  ui.hasEarlier = Boolean(kept?.hasEarlier);
  ui.gapAfter = kept?.gapAfter ?? null;
  ui.liveFrom = kept?.liveFrom || 0;
  ui.earlierFailed = false;
  return Boolean(kept);
}

function refreshOutbox() {
  if (state.selected) renderChat();
  renderComposer();
}

/** Puts a message that was not sent back into the box, before anything written since. */
function editUnsent(id) {
  const key = selectionKey();
  const entry = outbox.take(key, id);
  if (!entry) return;
  composerEl.value = [entry.text, composerEl.value].filter(Boolean).join("\n");
  saveDraft(key, composerEl.value);
  attachments.putBack(key, entry.attached);
  forgetUnsent(key, entry);
  resizeComposer();
  refreshOutbox();
  composerEl.focus();
}

function discardUnsent(id) {
  const key = selectionKey();
  const entry = outbox.take(key, id);
  if (!entry) return;
  attachments.release(entry.attached);
  forgetUnsent(key, entry);
  refreshOutbox();
  composerEl.focus();
}

function resizeComposer() {
  composerEl.style.height = "auto";
  // A hidden box has no lines to count. The observer below comes back when it shows.
  if (!composerEl.offsetWidth) return;
  composerEl.style.height = `${Math.min(composerEl.scrollHeight, 160)}px`;
}

let composerWidth = 0;
new ResizeObserver(() => {
  if (composerEl.offsetWidth === composerWidth) return;
  composerWidth = composerEl.offsetWidth;
  resizeComposer();
}).observe(composerEl);

function showSendError(message) {
  sendError.textContent = message;
  sendError.hidden = false;
}

function hideSendError() {
  sendError.hidden = true;
  sendError.textContent = "";
}

function draftEdited() {
  hideSendError();
  persistComposerDraft();
}

function newRequestId() {
  if (crypto.randomUUID) return crypto.randomUUID();
  return [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/** Sends one message to a session and tracks it until the conversation shows it. */
async function deliverMessage(session, text, options = {}) {
  const {
    attached = [],
    shown = text.trim(),
    draftKey = sessionKey(session.id, session.host),
    command = false,
    // One id per click. The server remembers recent ids, so a replay of this request
    // cannot paste twice. A new click is a new request.
    requestId = newRequestId(),
  } = options;
  const payload = { text, expectedHost: session.host, expectedPaneId: session.paneId, requestId };
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 30000);
  ui.sending.add(draftKey);
  hideSendError();
  if (terminalView) terminalView.refusal = "";
  const images = attached.filter((item) => item.kind === "image").map((item) => item.url);
  const entry = outbox.post(draftKey, { requestId, text: text.trim(), shown, images, attached, after: ui.after, command });
  keepUnsent(draftKey, entry);
  ui.anchorUser = true;
  ui.scrollBottom = false;
  refreshOutbox();
  try {
    const count = attached.length;
    const action = count ? "attachments" : "messages";
    const response = await fetch(`/api/sessions/${encodeURIComponent(session.id)}/${action}`, {
      method: "POST",
      signal: controller.signal,
      headers: count ? { "X-RC-Troll-Attachments": "1" } : { "Content-Type": "application/json" },
      body: count ? attachments.body(payload, attached) : JSON.stringify(payload),
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok || data.ok !== true || (data.requestId != null && data.requestId !== entry.requestId)) {
      const error = new Error(data.error || (response.ok ? "" : `HTTP ${response.status}`));
      error.code = response.ok ? "unconfirmed" : data.code;
      throw error;
    }
    forgetUnsent(draftKey, entry);
    outbox.arrived(draftKey, entry, data.queued === true, refreshOutbox);
    // An echo can arrive before the HTTP response, even as the user switches hosts.
    settleOutbox(draftKey);
    if (!ui.events) schedule(250);
  } catch (error) {
    // Nothing retries on its own. An uncertain or partial delivery needs a look at the
    // terminal before anything else is sent.
    const unsure = controller.signal.aborted || error instanceof TypeError || ["unconfirmed", "draft_only"].includes(error.code);
    entry.state = unsure ? "unsure" : "failed";
    entry.reason = error.message;
    // The conversation can show the message before its request fails.
    if (outbox.waiting(draftKey).includes(entry)) keepUnsent(draftKey, entry);
    const here = selectionKey() === draftKey;
    if (!here) toast(t("A message to {session} was not confirmed. Open that session to see it.", { session: session.title || t("another session") }), "negative");
    else if (unsure || ["permission_prompt", "thread_unknown", "status_unavailable"].includes(error.code)) {
      openScreen();
      // On a phone the terminal covers the message, so the reason stands there too.
      if (terminalView) terminalView.refusal = outbox.noteOf(entry);
    }
  } finally {
    clearTimeout(timeout);
    ui.sending.delete(draftKey);
    refreshOutbox();
  }
}

async function sendMessage() {
  const text = composerEl.value;
  const session = state.selected;
  const count = attachments.count();
  if (hostOffline(session) || composerEl.disabled || (!text.trim() && !count)
      || attachments.busy() || !sameSelection(session) || sendBtn.disabled) return;
  const draftKey = sessionKey(session.id, session.host);
  const requestId = newRequestId();
  const attached = attachments.take(draftKey, requestId);
  const images = attached.filter((item) => item.kind === "image").map((item) => item.url);
  const pastes = count - images.length;
  const summary = pastes > 1 ? t("{count} text pastes", { count: pastes }) : pastes ? t("Pasted text") : "";
  composerEl.value = "";
  saveDraft(draftKey, "");
  resizeComposer();
  await deliverMessage(session, text, { attached, shown: text.trim() || summary, draftKey, requestId });
}

/* Dialogs */

let pendingRun = null;

function openRunCommand(button) {
  const session = state.selected;
  const command = button.dataset.command || "";
  if (!session || !command) return;
  if (hostOffline(session)) {
    toast(t("{host} is offline. This session is read-only.", { host: session.host }), "negative");
    return;
  }
  if (terminalOffline) {
    toast(t("The console is offline. Try again when the connection returns."), "negative");
    return;
  }
  if (ui.sending.has(selectionKey())) return;
  pendingRun = { session: { ...session }, command, key: selectionKey() };
  runCommandEl.textContent = command;
  runDialog.showModal();
}

function confirmRunCommand() {
  const run = pendingRun;
  pendingRun = null;
  runDialog.close();
  const session = state.selected;
  if (!run || !session || selectionKey() !== run.key || !sameSelection(run.session)) return;
  void deliverMessage(session, run.command, { command: true, shown: run.command });
}

function openDialog(name) {
  const dialog = dialogs[name];
  if (!dialog) return;
  dialogOpeners.set(name, document.activeElement);
  dialog.hidden = false;
  const focus = dialog.querySelector("button[data-close]");
  if (focus) focus.focus();
}

function closeDialog(name) {
  const dialog = dialogs[name];
  if (!dialog) return;
  dialog.hidden = true;
  const opener = dialogOpeners.get(name);
  if (opener?.isConnected) opener.focus({ preventScroll: true });
  dialogOpeners.delete(name);
  if (name === "connect") {
    ui.connectOpen = false;
    clearInterval(ui.connectTimer);
    ui.connectTimer = null;
  }
  if (name === "rotate") ui.rotateOpen = false;
}

function newSessionHosts() {
  const hosts = new Set([...(state.hosts || []), ...Object.keys(state.remoteErrors || {}), ...(state.remoteLoading || [])]);
  for (const session of state.sessions || []) hosts.add(groupOf(session));
  return ["Local", ...[...hosts].filter((host) => host && host !== "Local").sort((a, b) => a.localeCompare(b))];
}

function showNewSessionError(message) {
  newSessionErrorEl.textContent = message || "";
  newSessionErrorEl.hidden = !message;
}

const AGENT_SYMBOLS = { claude: "#i-claude", codex: "#i-openai", pi: "#i-pi" };
const SVG_NS = "http://www.w3.org/2000/svg";

function runtimeOf(value) {
  const option = [...newSessionRuntime.options].find((item) => item.value === value);
  return option?.dataset.runtime || value;
}

function svgIcon(symbol, className = "") {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("aria-hidden", "true");
  if (className) svg.setAttribute("class", className);
  const use = document.createElementNS(SVG_NS, "use");
  use.setAttribute("href", symbol);
  svg.append(use);
  return svg;
}

function checkIcon() {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("class", "select-check");
  svg.setAttribute("viewBox", "0 0 20 20");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(SVG_NS, "path");
  path.setAttribute("d", "M4 10l4 4 8-8");
  svg.append(path);
  return svg;
}

function syncAgentIcon() {
  const option = newSessionRuntime.selectedOptions[0];
  const runtime = option?.dataset.runtime || newSessionRuntime.value || "claude";
  const symbol = AGENT_SYMBOLS[runtime] || AGENT_SYMBOLS.claude;
  newSessionRuntimeIcon.dataset.agent = runtime;
  newSessionRuntimeIcon.querySelector("use")?.setAttribute("href", symbol);
  newSessionRuntimeValue.textContent = option ? option.textContent : "Claude Code";
}

function syncHostSelect() {
  const option = newSessionHost.selectedOptions[0];
  newSessionHostValue.textContent = option ? option.textContent : t("Local");
}

function fillSelectMenu(menu, select, symbolFor) {
  menu.replaceChildren(...[...select.options].map((option) => {
    const button = el("button");
    button.type = "button";
    button.setAttribute("role", "option");
    button.dataset.value = option.value;
    button.setAttribute("aria-selected", String(option.selected));
    const icon = el("span", "select-icon");
    icon.setAttribute("aria-hidden", "true");
    const agent = option.dataset.runtime || option.value;
    if (Object.hasOwn(AGENT_SYMBOLS, agent)) icon.dataset.agent = agent;
    icon.append(svgIcon(symbolFor(option.value)));
    button.append(icon, el("span", "select-value", option.textContent), checkIcon());
    return button;
  }));
}

function placeSelectMenu(menu, trigger) {
  const box = trigger.getBoundingClientRect();
  const width = Math.min(box.width, innerWidth - 16);
  const left = Math.max(8, Math.min(box.left, innerWidth - width - 8));
  const below = innerHeight - box.bottom - 12;
  const above = box.top - 12;
  menu.style.left = `${left}px`;
  menu.style.width = `${width}px`;
  if (below < 180 && above > below) {
    menu.style.top = "auto";
    menu.style.bottom = `${innerHeight - box.top + 6}px`;
    menu.style.maxHeight = `${Math.max(120, Math.min(300, above))}px`;
  } else {
    menu.style.bottom = "auto";
    menu.style.top = `${box.bottom + 6}px`;
    menu.style.maxHeight = `${Math.max(120, Math.min(300, below))}px`;
  }
}

function bindSelect(trigger, menu, select, symbolFor) {
  let closing = false;
  trigger.addEventListener("pointerdown", () => {
    if (menu.matches(":popover-open")) {
      closing = true;
      menu.hidePopover();
    }
  });
  trigger.addEventListener("click", () => {
    if (closing) {
      closing = false;
      return;
    }
    fillSelectMenu(menu, select, symbolFor);
    placeSelectMenu(menu, trigger);
    menu.showPopover();
    trigger.setAttribute("aria-expanded", "true");
    const selected = menu.querySelector('[aria-selected="true"]') || menu.querySelector("[role=option]");
    selected?.focus({ preventScroll: true });
  });
  menu.addEventListener("toggle", () => {
    trigger.setAttribute("aria-expanded", String(menu.matches(":popover-open")));
  });
  menu.addEventListener("click", (event) => {
    const item = event.target.closest("[data-value]");
    if (!item) return;
    select.value = item.dataset.value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
    menu.hidePopover();
    trigger.focus({ preventScroll: true });
  });
  menu.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      menu.hidePopover();
      trigger.focus({ preventScroll: true });
      return;
    }
    const items = [...menu.querySelectorAll("[role=option]")];
    if (!items.length) return;
    const at = items.indexOf(document.activeElement);
    let next;
    if (event.key === "Home") next = 0;
    else if (event.key === "End") next = items.length - 1;
    else if (event.key === "ArrowDown") next = (at + 1 + items.length) % items.length;
    else if (event.key === "ArrowUp") next = (at - 1 + items.length) % items.length;
    else return;
    event.preventDefault();
    items[next].focus({ preventScroll: true });
  });
}

function syncFolderField() {
  const value = newSessionFolder.value;
  folderPickText.textContent = value || t("Choose a folder");
  folderPickBtn.classList.toggle("empty", !value);
  folderPickBtn.setAttribute("aria-label", value ? t("Folder: {value}", { value }) : t("Choose a folder"));
}

function syncBrandMenu() {
  const coarse = window.matchMedia("(pointer: coarse)").matches;
  brandMenu.querySelector('[data-brand-action="new-session"]').hidden = !canStartSession();
  brandMenu.querySelector('[data-brand-action="connect"]').hidden = state.role !== "owner" || coarse;
}

function setFolderStatus(message, negative = false) {
  folderStatusEl.textContent = message || "";
  folderStatusEl.hidden = !message;
  folderStatusEl.classList.toggle("negative", Boolean(message) && negative);
}

function resetFolderPicker() {
  ui.folderRequest += 1;
  ui.folderOpen = false;
  ui.folderPath = "";
  ui.folderParent = null;
  folderUp.disabled = true;
  folderChoose.disabled = true;
  folderList.replaceChildren();
  folderPathEl.textContent = "";
  newSessionBrowse.setAttribute("aria-expanded", "false");
  setFolderStatus("");
}

function closeFolderPicker() {
  if (folderDialog.open) folderDialog.close();
  else resetFolderPicker();
}

function showFolderError(message) {
  folderList.replaceChildren();
  folderUp.disabled = true;
  folderChoose.disabled = true;
  setFolderStatus(message, true);
}

function focusFolderEntry() {
  const target = folderList.querySelector(".folder-item")
    || (folderUp.disabled ? null : folderUp)
    || (folderChoose.disabled ? null : folderChoose)
    || folderBack;
  target?.focus({ preventScroll: true });
}

async function loadFolders(host, path, allowFallback = true, restoreFocus = false) {
  const request = ++ui.folderRequest;
  ui.folderOpen = true;
  if (!folderDialog.open) folderDialog.showModal();
  folderMachine.textContent = host === "Local" ? t("On this Mac") : t("On {host}", { host });
  newSessionBrowse.setAttribute("aria-expanded", "true");
  folderList.replaceChildren();
  folderUp.disabled = true;
  folderChoose.disabled = true;
  folderPathEl.textContent = path || t("Home folder");
  setFolderStatus(t("Reading folders"));
  try {
    const params = new URLSearchParams({ host });
    if (path) params.set("path", path);
    const response = await fetch(`/api/folders?${params}`, { cache: "no-store" });
    const data = await response.json().catch(() => ({}));
    if (!response.ok && allowFallback && path && data.code === "cwd") {
      if (request !== ui.folderRequest) return;
      await loadFolders(host, "", false, restoreFocus);
      return;
    }
    if (!response.ok) {
      if (request !== ui.folderRequest) return;
      showFolderError(data.error || t("Could not read folders ({status}).", { status: response.status }));
      if (restoreFocus) focusFolderEntry();
      return;
    }
    if (request !== ui.folderRequest) return;
    ui.folderPath = typeof data.path === "string" ? data.path : "";
    ui.folderParent = typeof data.parent === "string" && data.parent ? data.parent : null;
    folderPathEl.textContent = ui.folderPath;
    folderUp.disabled = !ui.folderParent;
    folderChoose.disabled = !ui.folderPath;
    const folders = Array.isArray(data.folders)
      ? data.folders.filter((folder) => folder && typeof folder.name === "string" && typeof folder.path === "string")
      : [];
    folderList.replaceChildren(...folders.map((folder) => {
      const button = el("button", "folder-item");
      button.type = "button";
      button.append(el("span", "folder-name", folder.name));
      button.addEventListener("click", () => void loadFolders(host, folder.path, false, true));
      return button;
    }));
    folderList.scrollTop = 0;
    if (!folders.length) setFolderStatus(t("No subfolders. Choose this folder or go up."));
    else if (data.truncated) setFolderStatus(t("Showing the first {count} folders. Type the path to open another folder.", { count: folders.length }));
    else setFolderStatus("");
    if (restoreFocus) focusFolderEntry();
  } catch (error) {
    if (request !== ui.folderRequest) return;
    showFolderError(error?.message || t("The server did not answer. Try again."));
    if (restoreFocus) focusFolderEntry();
  }
}

function openFolderPicker() {
  if (folderDialog.open) return;
  void loadFolders(newSessionHost.value, newSessionFolder.value.trim(), true);
}

function chooseFolder() {
  if (!ui.folderPath) return;
  newSessionFolder.value = ui.folderPath;
  showNewSessionError("");
  syncFolderField();
  closeFolderPicker();
}

function canStartSession() {
  return state.role === "owner" || state.role === "device";
}

function starterAvailable(starter, host) {
  const hosts = Array.isArray(starter.hosts) ? starter.hosts.filter((name) => typeof name === "string" && name) : [];
  return hosts.length === 0 || hosts.includes(host);
}

function fillNewSessionRuntime(host, preferred) {
  const choices = [
    { value: "claude", runtime: "claude", label: t("Claude Code") },
    { value: "codex", runtime: "codex", label: t("Codex") },
    { value: "pi", runtime: "pi", label: t("Pi") },
    ...state.starters
      .filter((starter) => starter && typeof starter.name === "string" && Object.hasOwn(AGENT_SYMBOLS, starter.runtime) && starterAvailable(starter, host))
      .map((starter) => ({
        value: `starter:${starter.name}`,
        runtime: starter.runtime,
        label: starter.label || starter.name,
      })),
  ];
  newSessionRuntime.replaceChildren(...choices.map((choice) => {
    const option = el("option", "", choice.label);
    option.value = choice.value;
    option.dataset.runtime = choice.runtime;
    return option;
  }));
  const keep = choices.some((choice) => choice.value === preferred);
  newSessionRuntime.value = keep ? preferred : (["claude", "codex", "pi"].includes(preferred) ? preferred : "claude");
  syncAgentIcon();
}

function openNewSession() {
  if (!canStartSession()) return;
  ui.newSessionRequest += 1;
  const selected = state.selected;
  const hosts = newSessionHosts();
  newSessionHost.replaceChildren(...hosts.map((host) => {
    const option = el("option", "", host === "Local" ? t("Local") : host);
    option.value = host;
    return option;
  }));
  newSessionHost.value = selected?.host && hosts.includes(selected.host) ? selected.host : "Local";
  syncHostSelect();
  fillNewSessionRuntime(newSessionHost.value, selected?.runtime || "claude");
  newSessionFolder.value = selected?.host === newSessionHost.value && selected?.cwd ? selected.cwd : "";
  syncFolderField();
  newSessionPrompt.value = "";
  showNewSessionError("");
  if (folderDialog.open) folderDialog.close();
  resetFolderPicker();
  newSessionSubmit.disabled = false;
  newSessionSubmit.textContent = t("Start session");
  newSessionDialog.showModal();
  if (compactDialog.matches) newSessionClose.focus({ preventScroll: true });
  else newSessionFolder.focus();
}

async function submitNewSession() {
  if (newSessionSubmit.disabled) return;
  const host = newSessionHost.value;
  const choice = newSessionRuntime.value;
  const option = newSessionRuntime.selectedOptions[0];
  const runtime = option?.dataset.runtime || choice;
  const starter = choice.startsWith("starter:") ? choice.slice("starter:".length) : "";
  const cwd = newSessionFolder.value.trim();
  if (!cwd) {
    const touch = touchDialog.matches;
    showNewSessionError(touch ? t("Choose a folder.") : t("Enter the absolute path of a folder."));
    if (touch) folderPickBtn.focus();
    else newSessionFolder.focus();
    return;
  }
  if (ui.folderOpen) closeFolderPicker();
  const request = ui.newSessionRequest;
  newSessionSubmit.disabled = true;
  newSessionSubmit.textContent = t("Starting");
  showNewSessionError("");
  try {
    const response = await fetch("/api/sessions", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        host,
        runtime,
        ...(starter ? { starter } : {}),
        cwd,
        trust: true,
        prompt: newSessionPrompt.value,
      }),
    });
    if (request !== ui.newSessionRequest || !newSessionDialog.open) return;
    const data = await response.json().catch(() => ({}));
    if (!response.ok) {
      const message = data.error || t("Could not start the session (HTTP {status}).", { status: response.status });
      const detail = typeof data.detail === "string" ? data.detail.trim() : "";
      showNewSessionError(detail ? `${message}\n${detail}` : message);
      return;
    }
    const row = data.session;
    newSessionDialog.close();
    if (row?.id) {
      try {
        apply(await fetchState());
      } catch {
        /* the selection opens when the next state arrives */
      }
      selectSession(row.id, row.host || host);
      toast(t("{agent} session started.", { agent: starter ? option?.textContent || starter : agentName(runtime) }));
    }
  } catch (error) {
    if (request !== ui.newSessionRequest || !newSessionDialog.open) return;
    showNewSessionError(error.message || t("The server did not answer. Try again."));
  } finally {
    if (request === ui.newSessionRequest) {
      newSessionSubmit.disabled = false;
      newSessionSubmit.textContent = t("Start session");
    }
  }
}

const panelTabs = [...filePanel.querySelectorAll("[role=tab]")];
const panelBack = $("#panel-back");
const fileIndex = $("#file-index");
const filePreview = $("#file-preview");
const fileNone = $("#file-none");
const panelOverlay = window.matchMedia("(max-width: 1099px), (pointer: coarse) and (orientation: landscape) and (max-height: 520px)");
// An unfolded phone has room for two panes when the session list is out of the way.
const splitLayout = window.matchMedia("(min-width: 600px) and (pointer: coarse)");
const toolButtons = { tasks: tasksBtn, files: $("#files-btn"), terminal: $("#screen-btn") };
const toolViews = { tasks: tasksDialog, files: filesDialog, terminal: screenDialog };
let panelRoute = null;
let panelOpener = null;
let panelSplit = false;
let panelBorderControl = null;
let listPosition = 0;
let dismissingPanelHistory = false;
// True while nobody asked for the panel: a large screen opened it.
let panelCameItself = false;
// The file beside the list on a large screen. The Files tab returns to it.
let openedFile = null;
let loadedFilePath = "";
const PANEL_KEY = "rct.panel";
const PANEL_CLOSED = "closed";

const splitActive = () => app.classList.contains("panel-split");

/** Show the split option only on an unfolded touch screen whose session list is hidden.
    Leaving that condition returns to the cover panel. */
function syncPanelSplit() {
  const available = splitLayout.matches && listClosed() && Boolean(panelRoute);
  if (!available) panelSplit = false;
  const active = panelSplit && available;
  app.classList.toggle("panel-split", active);
  fileSplitBtn.hidden = !available;
  fileSplitBtn.setAttribute("aria-pressed", String(active));
  const label = active ? t("Use full panel") : t("Split with chat");
  fileSplitBtn.setAttribute("aria-label", label);
  fileSplitBtn.title = label;
  setPanelModality();
  panelBorderControl?.sync();
}

function setPanelModality() {
  const modal = Boolean(panelRoute) && ((!splitActive() && panelOverlay.matches) || app.classList.contains("file-max"));
  filePanel.setAttribute("role", modal ? "dialog" : "complementary");
  if (modal) filePanel.setAttribute("aria-modal", "true");
  else filePanel.removeAttribute("aria-modal");
  mainEl.inert = modal;
  $("#sidebar").inert = modal;
}

// A docked panel changes line wrapping. Hold the visible message in place through that reflow.
function holdPlace(change) {
  const docked = !panelOverlay.matches || splitActive();
  const bottom = docked && nearBottom();
  const anchor = docked && !bottom ? captureEarlierAnchor() : null;
  change();
  if (bottom) chatEl.scrollTop = chatEl.scrollHeight;
  if (anchor?.seq) {
    const turn = chatInner.querySelector(earlierAnchorSelector(anchor));
    if (turn) chatEl.scrollTop += turn.getBoundingClientRect().top - chatEl.getBoundingClientRect().top - anchor.top;
  }
}

function setPanelVisible(visible) {
  holdPlace(() => {
    filePanel.hidden = fileBackdrop.hidden = !visible;
    app.classList.toggle("file-open", visible);
    setPanelModality();
  });
}

function cyclePanelFocus(event) {
  if (event.key !== "Tab" || filePanel.getAttribute("aria-modal") !== "true" || ui.connectOpen) return;
  const controls = [...filePanel.querySelectorAll("button:not(:disabled), [tabindex='0']")]
    .filter((node) => node.tabIndex >= 0 && node.getClientRects().length);
  const active = controls.indexOf(document.activeElement);
  const next = active < 0 && event.shiftKey ? controls.length - 1 : active + (event.shiftKey ? -1 : 1);
  event.preventDefault();
  controls[(next + controls.length) % controls.length].focus();
}

function writePanelHistory() {
  // On a large screen the panel is a part of the page, not a step that Back can undo.
  if (dismissingPanelHistory || largeScreen.matches) return;
  const method = history.state?.rctPanel ? "replaceState" : "pushState";
  history[method]({ ...history.state, rctPanel: panelRoute }, "");
}

const tabOf = (route) => (route.view === "preview" ? "files" : route.view);

/** Moves the old view out and the new one in, in the order of the tabs. */
function moveViews(previous, route) {
  const place = (at) => panelTabs.findIndex((node) => node.dataset.view === tabOf(at));
  $(".panel-tabs").style.setProperty("--tab", place(route));
  if (!previous) return;
  const steps = place(route) - place(previous);
  if (steps) {
    panelMotion.leaveView(toolViews[tabOf(previous)], Math.sign(steps));
    panelMotion.enterView(toolViews[tabOf(route)], Math.sign(steps));
  } else if (previous.view !== route.view && !largeScreen.matches) {
    panelMotion.enterView(filesDialog, route.view === "preview" ? 1 : -1);
  }
}

/** A large screen shows the list beside the file. Elsewhere one takes the place of the other. */
function layOutFiles() {
  const reading = panelRoute.view === "preview";
  const beside = largeScreen.matches;
  fileMeta.hidden = !reading;
  fileCopyPath.hidden = !reading;
  const { from } = panelRoute;
  panelBack.hidden = !from && (beside || !panelRoute.fromList);
  panelBack.title = from ? t("Back to {name}", { name: from.path.split("/").pop() }) : t("Back to files");
  panelBack.setAttribute("aria-label", panelBack.title);
  if (tabOf(panelRoute) !== "files") return;
  filePreview.hidden = !reading;
  fileIndex.hidden = reading && !beside;
  fileNone.hidden = reading || !beside;
  if (!reading) reader.clear();
}

function rememberPanel(value) {
  if (largeScreen.matches) storage.set(PANEL_KEY, value);
}

/** Opens the panel on a large screen, unless a person closed it there. */
function dockPanel() {
  const saved = storage.get(PANEL_KEY);
  if (!largeScreen.matches || panelRoute || !state.selected || saved === PANEL_CLOSED) return;
  showPanel({ view: Object.hasOwn(toolViews, saved || "") ? saved : "files" }, null, { quiet: true });
}

/** The panel stays open when the session changes, and shows the same tab of the next one. */
function carryPanel() {
  const view = tabOf(panelRoute);
  if (view === "terminal") stopTerminal();
  panelRoute = panelOpener = openedFile = null;
  listPosition = fileIndex.scrollTop = 0;
  showPanel({ view }, null, { quiet: true });
}

function onScreenSize() {
  if (panelRoute) {
    layOutFiles();
    if (!fileIndex.hidden) renderFiles();
  }
  syncPanelSplit();
  dockPanel();
}

function onPanelOverlay() {
  // Over the conversation, a panel that nobody asked for is only in the way.
  if (panelOverlay.matches && panelCameItself) hidePanel(false);
  else syncPanelSplit();
}

/** `quiet` is for a panel that the page opens itself: it does not move or take the focus. */
function showPanel(route, trigger, { fromHistory = false, quiet = false } = {}) {
  if (!ui.selectedId || hostOffline(state.sessions.find((s) => sameSelection(s)))) return;
  const previous = panelRoute;
  const tab = tabOf(route);
  if (trigger instanceof HTMLElement && !filePanel.contains(trigger)) panelOpener = trigger;
  if (!previous && !panelOpener) panelOpener = toolButtons[tab];
  if (previous?.view === "terminal" && tab !== "terminal") stopTerminal();
  if (previous?.view === "files") listPosition = fileIndex.scrollTop;
  panelRoute = { ...route, sessionId: ui.selectedId, host: ui.selectedHost };
  panelCameItself = quiet;
  syncPanelSplit();
  if (route.view === "preview") openedFile = panelRoute;
  if (!quiet) rememberPanel(tab);
  if (!fromHistory) writePanelHistory();
  closeMenu();
  if (!previous) {
    setPanelVisible(true);
    if (!quiet) panelMotion.openPanel(filePanel, fileBackdrop);
  }
  moveViews(previous, route);
  ui.fileRequest++;
  const preview = route.view === "preview";
  filesDialog.hidden = tab !== "files";
  tasksDialog.hidden = tab !== "tasks";
  screenDialog.hidden = tab !== "terminal";
  layOutFiles();
  const currentTab = panelTabs.find((node) => node.dataset.view === tab);
  for (const node of panelTabs) {
    const active = node === currentTab;
    node.setAttribute("aria-selected", String(active));
    node.tabIndex = active ? 0 : -1;
  }
  fileTitle.textContent = preview ? route.path : titleEl.textContent;
  if (tab === "files" && !fileIndex.hidden) renderFiles();
  if (tab === "tasks") renderTasks();
  if (tab === "terminal" && previous?.view !== "terminal") startTerminal();
  if (preview) readPanelFile(route.path, route.line, route.scroll);
  if (quiet || (largeScreen.matches && route.fromList)) return;
  if (previous?.fromList && route.view === "files") {
    fileIndex.scrollTop = listPosition;
    const row = filesList.querySelector(`.file-row[data-path="${CSS.escape(previous.path)}"]`);
    (row || currentTab).focus({ preventScroll: true });
  } else {
    (preview ? fileTitle : currentTab).focus({ preventScroll: true });
  }
}

function openScreen(event) {
  showPanel({ view: "terminal" }, event?.currentTarget || document.activeElement);
}

function openTasks(event) {
  showPanel({ view: "tasks" }, event?.currentTarget || tasksBtn);
}

function openFiles(event) {
  showTab("files", event?.currentTarget || toolButtons.files);
}

function showTab(view, trigger) {
  const back = view === "files" && largeScreen.matches && openedFile;
  showPanel(back ? { ...openedFile, fromList: false } : { view }, trigger);
}

function openFile(path, line = 0, trigger = document.activeElement) {
  const target = splitFilePath(path);
  showPanel({ view: "preview", path: target.path, line: line || target.line,
    fromList: filesList.contains(trigger) }, trigger);
}

/** A link in a file. Back returns to that file, at the place where you left it. */
function openFileFromFile(link) {
  const target = splitFilePath(link.dataset.path);
  // The link was in the preview, so the file opens as a preview again, not at a line.
  const from = { ...panelRoute, line: 0, scroll: filePreview.scrollTop };
  showPanel({ view: "preview", path: target.path, line: Number(link.dataset.line) || target.line,
    fromList: from.fromList, from }, null);
}

function hidePanel(restoreFocus = true) {
  if (!panelRoute) return;
  if (panelRoute.view === "terminal") stopTerminal();
  panelMotion.closePanel(filePanel, fileBackdrop, toolViews[tabOf(panelRoute)]);
  panelRoute = openedFile = null;
  ui.fileRequest++;
  screenDialog.hidden = tasksDialog.hidden = filesDialog.hidden = true;
  setFileMax(false);
  setPanelVisible(false);
  syncPanelSplit();
  if (restoreFocus) {
    let opener = panelOpener;
    if (!opener?.isConnected && opener?.dataset.path) {
      const turn = opener.closest(".turn")?.dataset.seq;
      const scope = turn ? chatInner.querySelector(`.turn[data-seq="${CSS.escape(turn)}"]`) : chatInner;
      opener = scope?.querySelector(`.file-link[data-path="${CSS.escape(opener.dataset.path)}"]`);
    }
    (opener?.isConnected ? opener : toolButtons.files).focus({ preventScroll: true });
  }
  panelOpener = null;
  listPosition = fileIndex.scrollTop = 0;
}

function closePanel(restoreFocus = true) {
  if (!panelRoute) return;
  hidePanel(restoreFocus);
  if (history.state?.rctPanel && !dismissingPanelHistory) {
    dismissingPanelHistory = true;
    history.back();
  }
}

/** A person closes the panel. A large screen then leaves it closed. */
function dismissPanel() {
  rememberPanel(PANEL_CLOSED);
  closePanel();
}

function backWithinPanel() {
  if (panelRoute?.from) showPanel(panelRoute.from);
  else if (panelRoute?.fromList && !largeScreen.matches) showPanel({ view: "files" });
  else dismissPanel();
}

function escapePanel() {
  if (!largeScreen.matches) backWithinPanel();
  // Beside the conversation the panel covers nothing, so Escape has only the full size to undo.
  else if (app.classList.contains("file-max")) toggleFileMax();
}

function dismissOverlay() {
  if (ui.rotateOpen) closeDialog("rotate");
  else if (ui.connectOpen) closeDialog("connect");
  else if (ui.sidebarOpen) closeMenu();
  else return false;
  return true;
}

/** One step back for the phone app: what is on top, then the panel, then the conversation.
    False on the list of sessions, where Back leaves the app. */
function goBack() {
  const dialog = document.querySelector("dialog[open]");
  if (dialog) dialog.close();
  else if (ui.rotateOpen || ui.connectOpen) dismissOverlay();
  else if (document.activeElement?.id === "title-field") document.activeElement.blur();
  else if (panelRoute) backWithinPanel();
  else if (drawerLayout.matches && !ui.sidebarOpen) openMenu();
  else return false;
  return true;
}
window.rcTrollBack = goBack;

/** The session that a tapped notification names. It waits here until the page can show it. */
let calledFor = null;

function answerCall() {
  selectSession(calledFor.id, calledFor.host);
  // The page slept behind the notification. Only a fresh list knows what there is to clear.
  startEvents();
}

/** The phone app calls this when a person taps a notification. */
window.rcTrollOpen = (id, host) => {
  calledFor = { id: String(id), host: String(host) };
  if (booted && !sessionEnded) answerCall();
};

/** The phone app gives back a reply from a notification that did not arrive. True when the
    message box of that session has it, so the phone can delete its copy. */
window.rcTrollDraft = (id, host, text) => {
  const listed = state.sessions.some((session) => session.id === id && (session.host || "") === host);
  if (!booted || sessionEnded || !listed) return false;
  const key = sessionKey(id, host);
  const draft = ui.draftKey === key ? composerEl.value : storedDraft(key);
  // The phone asks again when it stopped before it deleted its copy.
  const has = draft === text || draft.endsWith(`\n${text}`);
  const joined = has ? draft : [draft, text].filter(Boolean).join("\n");
  // A full storage keeps nothing, and then the copy on the phone is the only one.
  storage.set(draftStorageKey(key), joined);
  if (storage.get(draftStorageKey(key)) !== joined) return false;
  saveDraft(key, joined);
  if (ui.draftKey === key) {
    composerEl.value = joined;
    resizeComposer();
    renderComposer();
  }
  return true;
};

/** A tap on a notification reads the session, as a tap on its row does. */
function clearCall() {
  if (!calledFor) return;
  const { id, host } = calledFor;
  calledFor = null;
  void acknowledgeSession(id, host);
}

function onPanelPop(event) {
  if (dismissingPanelHistory) {
    dismissingPanelHistory = false;
    if (panelRoute) writePanelHistory();
    return;
  }
  if (largeScreen.matches) return;
  if (panelRoute && dismissOverlay()) {
    writePanelHistory();
    return;
  }
  const route = event.state?.rctPanel;
  if (route && route.sessionId === ui.selectedId && (route.host || "") === ui.selectedHost) showPanel(route, null, { fromHistory: true });
  else if (panelRoute?.from) showPanel(panelRoute.from);
  else if (panelRoute?.fromList) showPanel({ view: "files" });
  else hidePanel();
}

let terminalOffline = !navigator.onLine;
let terminalView = null;
const terminalWrites = new Set();
/** One session id can exist on two machines, and each has its own terminal. */
const terminalKey = ({ target }) => sessionKey(target.id, target.host);
const keyboard = terminalKeyboard({
  canWrite: () => canTypeIn(terminalView),
  send: queueTerminalInput,
});

const TERMINAL_FONT_KEY = "rct.terminal.font";
const TERMINAL_WRAP_KEY = "rct.terminal.wrap";
const TERMINAL_FONT_MIN = 10;
const TERMINAL_FONT_MAX = 18;

function readTerminalSetting(key) {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function writeTerminalSetting(key, value) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Private browsing can refuse storage. The setting still applies for this visit.
  }
}

function terminalFontSize() {
  const saved = Number.parseInt(readTerminalSetting(TERMINAL_FONT_KEY) || "", 10);
  if (!Number.isFinite(saved)) return 12;
  return Math.min(TERMINAL_FONT_MAX, Math.max(TERMINAL_FONT_MIN, saved));
}

function screenAtBottom() {
  return screenText.scrollHeight - screenText.scrollTop - screenText.clientHeight < 4;
}

function updateScreenLatest() {
  if (!screenLatest) return;
  const overflows = screenText.scrollHeight > screenText.clientHeight + 1;
  screenLatest.hidden = !terminalView || !overflows || screenAtBottom();
}

function applyTerminalPrefs() {
  const saved = readTerminalSetting(TERMINAL_WRAP_KEY);
  const wrapped = saved === null
    ? window.matchMedia("(max-width: 599px), (pointer: coarse)").matches
    : saved === "1";
  screenText.classList.toggle("wrap", wrapped);
  screenWrapBtn?.setAttribute("aria-pressed", String(wrapped));
  const size = terminalFontSize();
  screenText.style.setProperty("--screen-font", `${size}px`);
  if (screenFontDown) screenFontDown.disabled = size <= TERMINAL_FONT_MIN;
  if (screenFontUp) screenFontUp.disabled = size >= TERMINAL_FONT_MAX;
  updateScreenLatest();
}

function toggleTerminalWrap() {
  const wrapped = !screenText.classList.contains("wrap");
  screenText.classList.toggle("wrap", wrapped);
  screenWrapBtn?.setAttribute("aria-pressed", String(wrapped));
  screenText.scrollLeft = 0;
  writeTerminalSetting(TERMINAL_WRAP_KEY, wrapped ? "1" : "0");
  updateScreenLatest();
}

function changeTerminalFont(delta) {
  const previous = terminalFontSize();
  const size = Math.min(TERMINAL_FONT_MAX, Math.max(TERMINAL_FONT_MIN, previous + delta));
  if (size === previous) return;
  const follow = screenAtBottom();
  const before = parseFloat(getComputedStyle(screenText).lineHeight) || 19.2;
  const line = Math.floor(screenText.scrollTop / before);
  writeTerminalSetting(TERMINAL_FONT_KEY, String(size));
  screenText.style.setProperty("--screen-font", `${size}px`);
  if (screenFontDown) screenFontDown.disabled = size <= TERMINAL_FONT_MIN;
  if (screenFontUp) screenFontUp.disabled = size >= TERMINAL_FONT_MAX;
  const after = parseFloat(getComputedStyle(screenText).lineHeight) || before;
  screenText.scrollTop = follow ? screenText.scrollHeight : line * after;
  updateScreenLatest();
}

function copyTerminalScreen() {
  const text = screenText.textContent || "";
  void copyFrom($("#screen-copy"), text.trim() && text);
}

function startTerminal() {
  stopTerminal();
  if (!ui.selectedId) return;
  const target = state.sessions.find((session) => sameSelection(session));
  if (!target) {
    screenText.textContent = t("This session is no longer available.");
    screenWarning.hidden = screenKeys.hidden = true;
    return;
  }
  terminalView = { target, text: null, prompt: "", timer: null, read: null, ready: false,
    queue: [], flush: null, sending: false, notice: "", refusal: "" };
  screenText.textContent = t("Reading the terminal");
  screenWarning.hidden = true;
  screenKeys.hidden = true;
  void refreshScreen();
}

function pauseTerminal() {
  if (!terminalView) return;
  clearTimeout(terminalView.timer);
  terminalView.read?.abort();
  terminalView.read = null;
  terminalView.prompt = "";
  discardTerminalInput(terminalView);
  screenKeys.hidden = true;
  if (screenLatest) screenLatest.hidden = true;
}

function stopTerminal() {
  pauseTerminal();
  terminalView = null;
}

function terminalVisible(view) {
  return view && view === terminalView && view.target.id === ui.selectedId
    && (view.target.host || "") === ui.selectedHost && !document.hidden;
}

function canTypeIn(view) {
  return terminalVisible(view) && view.ready && !terminalOffline && verifyTerminalTarget(view);
}

function verifyTerminalTarget(view, capturedPane = view.target.paneId) {
  const current = state.sessions.find((session) => terminalKey({ target: session }) === terminalKey(view));
  if (current && !hostOffline(current) && current.paneId === view.target.paneId &&
      capturedPane === view.target.paneId) return true;
  stopTerminal();
  screenText.textContent = t("This terminal moved. Open Terminal again to read it.");
  screenWarning.hidden = true;
  return false;
}

function terminalReadingOffset(previousLines, scrollTop) {
  // A tmux capture has a rolling history. Keep the visible lines anchored as old lines drop out.
  const style = getComputedStyle(screenText);
  const height = parseFloat(style.lineHeight);
  if (!Number.isFinite(height) || height <= 0) return scrollTop;
  const first = Math.max(0, Math.floor((scrollTop - parseFloat(style.paddingTop)) / height));
  const anchor = previousLines.slice(first, first + 3);
  if (!anchor.length) return scrollTop;
  const lines = screenText.textContent.split("\n");
  const matches = lines.flatMap((_, index) =>
    anchor.every((line, offset) => lines[index + offset] === line) ? [index] : [],
  );
  return matches.length === 1 ? scrollTop + (matches[0] - first) * height : scrollTop;
}

/** A pane that is not full ends in empty rows. They push a short prompt out of a small view. */
const trimScreen = (text) => text.replace(/(?:\s|\x1b\[[0-9;]*m)+$/, "");

/** One line over the terminal: a problem with your keys, an open prompt, or why a message was not sent. */
function showScreenWarning(view) {
  const prompt = view.prompt && t("A prompt is open. Read it before choosing a key.");
  const words = view.notice || prompt || view.refusal;
  screenWarning.querySelector("span").textContent = words;
  screenWarning.hidden = !words;
}

function showTerminal(view, data) {
  const follow = view.text === null || screenText.scrollHeight - screenText.scrollTop - screenText.clientHeight < 2;
  const { scrollTop, scrollLeft } = screenText;
  view.prompt = data.prompt || "";
  view.ready = !terminalOffline && !terminalWrites.has(terminalKey(view));
  keyboard.setReady(view.ready);
  showScreenWarning(view);
  screenKeys.hidden = false;
  for (const button of screenKeys.querySelectorAll("button")) {
    button.classList.toggle("is-empty", button.hasAttribute("data-prompt-key") && !view.prompt);
    button.disabled = !view.ready;
  }
  if (view.text !== data.text) {
    const previousLines = follow ? null : screenText.textContent.split("\n");
    view.text = data.text;
    screenText.innerHTML = ansiHtml(trimScreen(view.text) || t("(empty)"));
    screenText.scrollLeft = scrollLeft;
    screenText.scrollTop = follow ? screenText.scrollHeight : terminalReadingOffset(previousLines, scrollTop);
  }
  updateScreenLatest();
}

async function refreshScreen() {
  const view = terminalView;
  if (!terminalVisible(view) || terminalOffline || view.read || terminalWrites.has(terminalKey(view))) return;
  clearTimeout(view.timer);
  const controller = new AbortController();
  view.read = controller;
  const timeout = setTimeout(() => controller.abort(), 15000);
  try {
    const pane = `expectedPaneId=${encodeURIComponent(view.target.paneId || "")}`;
    const response = await fetch(`/api/sessions/${encodeURIComponent(view.target.id)}/screen?${hostQuery(view.target.id)}&${pane}`, {
      cache: "no-store",
      signal: controller.signal,
    });
    const data = await response.json();
    if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
    if (typeof data.text !== "string") throw new Error(t("Could not read the terminal."));
    if (!terminalVisible(view) || view.read !== controller || !verifyTerminalTarget(view, data.paneId)) return;
    if ((data.id !== undefined && data.id !== view.target.id) ||
        (data.host !== undefined && data.host !== view.target.host)) {
      stopTerminal();
      screenText.textContent = t("The open session changed. Open Terminal again to read it.");
      return;
    }
    showTerminal(view, data);
  } catch (error) {
    if (terminalVisible(view) && view.read === controller) {
      view.prompt = "";
      discardTerminalInput(view);
      screenKeys.hidden = true;
      screenWarning.querySelector("span").textContent = error.message || t("Could not read the terminal.");
      screenWarning.hidden = false;
      if (view.text === null) screenText.textContent = "";
    }
  } finally {
    clearTimeout(timeout);
    if (view.read === controller) {
      view.read = null;
      if (terminalVisible(view)) view.timer = setTimeout(refreshScreen, 1500);
    }
  }
}

function discardTerminalInput(view) {
  const uncertain = view.sending;
  clearTimeout(view.flush);
  view.flush = null;
  view.queue.length = 0;
  view.ready = false;
  keyboard.setReady(false);
  if (uncertain) view.notice = t("Your keys may not have arrived. Check the terminal before you type again.");
}

// Only adjacent text can share a request. Paste and named keys retain their boundaries.
function queueTerminalInput(input) {
  const view = terminalView;
  if (!canTypeIn(view)) return;
  if (view.notice || view.refusal) {
    view.notice = view.refusal = "";
    showScreenWarning(view);
  }
  const last = view.queue.at(-1);
  if (input.kind === "text" && last?.kind === "text" && last.text.length + input.text.length <= 2048) {
    last.text += input.text;
  } else {
    if (view.queue.length >= 256) {
      discardTerminalInput(view);
      view.notice = t("Some keys were too fast for the connection. Check the terminal before you go on.");
      showScreenWarning(view);
      screenKeys.hidden = true;
      void refreshScreen();
      return;
    }
    view.queue.push(input);
  }
  if (view.sending || view.flush !== null) return;
  // Allow fast consecutive keystrokes to share one remote ownership check.
  view.flush = setTimeout(() => {
    view.flush = null;
    void flushTerminalInput(view);
  }, input.kind === "text" ? 40 : 0);
}

async function flushTerminalInput(view) {
  if (!canTypeIn(view) || terminalWrites.has(terminalKey(view)) || !view.queue.length) return;
  clearTimeout(view.timer);
  view.read?.abort();
  view.read = null;
  const input = view.queue.shift();
  const controller = new AbortController();
  view.sending = true;
  terminalWrites.add(terminalKey(view));
  const timeout = setTimeout(() => controller.abort(), 15000);
  try {
    const action = input.key ? "keys" : "input";
    const response = await fetch(`/api/sessions/${encodeURIComponent(view.target.id)}/${action}`, {
      method: "POST", signal: controller.signal, headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ ...input, expectedHost: view.target.host, expectedPaneId: view.target.paneId }),
    });
    const reply = await response.json().catch(() => null);
    if (!response.ok || reply?.ok !== true) {
      throw new Error(reply?.error || t("Your keys may not have arrived. Check the terminal before you type again."));
    }
  } catch (error) {
    if (view === terminalView) {
      discardTerminalInput(view);
      view.notice = controller.signal.aborted || error instanceof TypeError
        ? t("Your keys may not have arrived. Check the terminal before you type again.") : error.message;
      showScreenWarning(view);
      screenKeys.hidden = true;
    }
  } finally {
    view.sending = false;
    terminalWrites.delete(terminalKey(view));
    clearTimeout(timeout);
    if (canTypeIn(view) && view.queue.length) void flushTerminalInput(view);
    else if (terminalView && terminalKey(terminalView) === terminalKey(view)) void refreshScreen();
  }
}

function actionButton(label, variant = "") {
  const button = el("button", `btn ${variant}`.trim(), label);
  button.type = "button";
  return button;
}

function section(label) {
  const node = el("div", "connect-section");
  node.appendChild(el("span", "section-label", label));
  return node;
}

// Labels for the server's device states. Only an open admitted stream is "connected".
const DEVICE_STATE_LABELS = {
  connected: "Connected",
  paired: "Paired, not connected",
  seen: "Seen, not paired",
  revoked: "Revoked",
};

function deviceRow(device) {
  const row = el("div", "device");
  const dot = el("span", `device-dot${device.state === "connected" ? " active" : ""}`);
  dot.setAttribute("aria-hidden", "true");
  row.appendChild(dot);
  const id = String(device.id || "");
  row.appendChild(el("span", "device-key", id ? `${id.slice(0, 12)}…` : t("unknown")));
  const seen = device.seen < 60
    ? t("{seconds}s", { seconds: device.seen })
    : t("{minutes}m", { minutes: Math.round(device.seen / 60) });
  const label = t(DEVICE_STATE_LABELS[device.state] || "Unknown");
  const lastSeen = device.state === "connected" || !device.seen ? "" : t(", last seen {seen} ago", { seen });
  const state = `${label}${lastSeen}`;
  row.appendChild(el("span", "device-meta", state));
  row.title = [device.via, device.port ? t("port {port}", { port: device.port }) : "", id, state]
    .filter(Boolean)
    .join(" / ");
  if (device.enrolled) {
    const revoke = actionButton(t("Revoke"), "btn-danger");
    revoke.addEventListener("click", () => {
      if (!window.confirm(t("Revoke this device? It loses access until it pairs again with a new code."))) return;
      connectAction("revoke", revoke, { peer: id });
    });
    row.appendChild(revoke);
  }
  return row;
}

function renderConnectDevices(devices) {
  const host = $("#connect-devices");
  if (!host) return;
  const rows = Array.isArray(devices) ? devices : [];
  const connected = rows.filter((device) => device.state === "connected").length;
  const summary = el("p", "device-summary");
  summary.id = "connect-device-summary";
  summary.textContent = rows.length
    ? t("{connected} connected, {listed} listed", { connected, listed: rows.length })
    : t("No device is paired yet.");
  const list = el("div", "device-list");
  for (const device of rows) list.appendChild(deviceRow(device));
  host.replaceChildren(summary, ...(rows.length ? [list] : []));
}

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const field = el("textarea");
    field.value = text;
    field.setAttribute("readonly", "");
    field.style.position = "fixed";
    field.style.opacity = "0";
    document.body.appendChild(field);
    field.select();
    const copied = document.execCommand("copy");
    field.remove();
    return copied;
  }
}

/** A button says its own result, in its own place, and then takes its name back. */
function answerOn(button, words) {
  // A button with a picture keeps it. Only its words change.
  const label = button.querySelector("span") || button;
  button.dataset.name ||= label.textContent;
  label.textContent = words;
  clearTimeout(button.answerTimer);
  button.answerTimer = setTimeout(() => { label.textContent = button.dataset.name; }, 1500);
}

async function copyFrom(button, text) {
  if (!text) answerOn(button, t("Nothing to copy"));
  else answerOn(button, (await copyText(text)) ? t("Copied") : t("Could not copy"));
}

async function connectAction(action, button, payload = {}) {
  const label = button?.textContent;
  if (button) {
    button.disabled = true;
    button.textContent = t("action.working", null, "Working");
  }
  ui.connectRevision++;
  try {
    const response = await fetch(`/api/connect/${action}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error((data.error && t(data.error)) || `HTTP ${response.status}`);
    state.connect = data;
    renderConnect();
    if (action !== "stop" && !data.running) throw new Error(t(data.error || "Remote access did not start."));
  } catch (error) {
    toast(error.message || t("The connection action failed."), "negative");
  } finally {
    if (button) {
      button.disabled = false;
      button.textContent = label;
    }
  }
}

function connectQr(previous, endpoint, identity, description) {
  const wrap = el("div", "qr-wrap");
  const card = el("div", "qr-card");
  const image = previous?.dataset.identity === identity ? previous : document.createElement("img");
  if (image !== previous) {
    image.src = `${endpoint}?t=${Date.now()}`;
    image.alt = description;
    image.dataset.identity = identity;
  }
  card.appendChild(image);
  wrap.appendChild(card);
  return wrap;
}

/** The pipe died and the server tries again by itself, until the owner turns it off. */
function renderRestartingConnect() {
  const actions = el("div", "actions");
  connectBody.appendChild(el("p", "dialog-note", t("Starting remote access again.")));
  const stop = actionButton(t("Turn off remote access"));
  stop.addEventListener("click", () => connectAction("stop", stop));
  actions.appendChild(stop);
  connectBody.appendChild(actions);
}

function renderStoppedConnect() {
  const actions = el("div", "actions");
  connectBody.appendChild(el("p", "dialog-note", t("Remote access is off.")));
  const start = actionButton(t("Turn on remote access"), "btn-primary");
  start.addEventListener("click", () => connectAction("start", start));
  actions.appendChild(start);
  connectBody.appendChild(actions);
}

/// The time left on a live code, from the server's own expiry.
function pairCountdownText(expires) {
  const remaining = Math.ceil((expires - Date.now()) / 1000);
  if (remaining <= 0) return t("The code expired. Make a new code to pair again.");
  const minutes = Math.floor(remaining / 60);
  const seconds = String(remaining % 60).padStart(2, "0");
  return t("Expires in {minutes}:{seconds}", { minutes, seconds });
}

function tickPairCountdown() {
  for (const node of document.querySelectorAll(".pair-countdown")) {
    node.textContent = pairCountdownText(Number(node.dataset.expires));
  }
}

/// The enrollment QR exists only while a code is live. An expired code never
/// leaves its image on the page.
function pairingPanel(data, previousQr) {
  const wrap = el("div", "pairing");
  const actions = el("div", "actions");
  if (data.pairState === "live" && data.pairUri) {
    wrap.appendChild(el("p", "dialog-note", t("Scan this code with the phone. The code works once.")));
    wrap.appendChild(connectQr(previousQr, "/api/connect/qr.svg", data.pairUri, t("Pair a new phone")));
    const countdown = el("p", "dialog-note pair-countdown", pairCountdownText(data.pairExpires));
    countdown.dataset.expires = String(data.pairExpires);
    wrap.appendChild(countdown);
    const replace = actionButton(t("Make a new code"));
    replace.addEventListener("click", () => connectAction("pair", replace));
    actions.appendChild(replace);
  } else {
    const minutes = Math.round((data.pairTtlSeconds || 0) / 60);
    const text = data.pairState === "expired"
      ? t("The pairing code expired. Pair New Device makes a new one.")
      : t("No pairing code is live. Pair New Device makes a code that works once and expires after {minutes} minutes.", { minutes });
    wrap.appendChild(el("p", "dialog-note", text));
    const pair = actionButton(t("Pair New Device"), "btn-primary");
    pair.addEventListener("click", () => connectAction("pair", pair));
    actions.appendChild(pair);
  }
  wrap.appendChild(actions);
  return wrap;
}

function renderConnect() {
  if (!ui.connectOpen) return;
  const data = state.connect;
  // A new code must refresh the QR image even when the endpoint ticket has not changed.
  const view = JSON.stringify([
    data?.enabled,
    data?.running,
    data?.restarting,
    data?.error,
    data?.address,
    data?.pairUri,
    data?.pairState,
    // The "Revoke all devices" button depends on this flag. Device rows refresh on their own.
    (data?.devices || []).some((device) => device.enrolled),
  ]);
  if (ui.connectView === view) return;
  ui.connectView = view;
  const previousQr = connectBody.querySelector(".qr-card img");
  connectBody.replaceChildren();
  if (!data) {
    connectBody.appendChild(el("p", "dialog-note", t("Reading the connection")));
    return;
  }

  if (data.error) connectBody.appendChild(el("div", "error-box", t(data.error)));

  if (!data.enabled) {
    connectBody.appendChild(
      el("p", "dialog-note", t("The --no-connect flag disables remote access for this run.")),
    );
    return;
  }

  if (!data.running) {
    if (data.restarting) renderRestartingConnect();
    else renderStoppedConnect();
    return;
  }

  connectBody.appendChild(el("p", "dialog-note", t("Remote access is on. Pair a phone with a new code.")));
  connectBody.appendChild(pairingPanel(data, previousQr));
  const devices = el("div", "connect-devices");
  devices.id = "connect-devices";
  connectBody.appendChild(devices);
  renderConnectDevices(data.devices);

  const actions = el("div", "actions");
  const rotate = actionButton(t("Rotate address"), "btn-danger");
  rotate.addEventListener("click", () => {
    ui.rotateOpen = true;
    openDialog("rotate");
  });
  const stop = actionButton(t("Turn off remote access"));
  stop.addEventListener("click", () => connectAction("stop", stop));
  actions.append(rotate, stop);
  if ((data.devices || []).some((device) => device.enrolled)) {
    const revoke = actionButton(t("Revoke all devices"), "btn-danger");
    revoke.addEventListener("click", () => {
      if (!window.confirm(t("Revoke every device? All of them lose access until each pairs again with a new code."))) return;
      connectAction("revoke", revoke, {});
    });
    actions.appendChild(revoke);
  }
  connectBody.appendChild(actions);
}

async function refreshConnect() {
  if (!ui.connectOpen) return;
  const revision = ++ui.connectRevision;
  try {
    const response = await fetch("/api/connect/status", { cache: "no-store" });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const data = await response.json();
    if (revision !== ui.connectRevision || !ui.connectOpen) return;
    state.connect = data;
    renderConnect();
    renderConnectDevices(data.devices);
  } catch {
    if (!state.connect && ui.connectOpen) {
      connectBody.textContent = t("Could not read remote access status.");
    }
  }
}

function startConnectPolling() {
  clearInterval(ui.connectTimer);
  ui.connectTimer = setInterval(() => {
    if (!ui.connectOpen) {
      clearInterval(ui.connectTimer);
      ui.connectTimer = null;
      return;
    }
    tickPairCountdown();
    refreshConnect();
  }, 2000);
}

async function openConnect() {
  closeMenu();
  ui.connectOpen = true;
  ui.connectView = "";
  state.connect = null;
  openDialog("connect");
  connectBody.innerHTML = `<p class="dialog-note">${escapeHtml(t("Reading the connection"))}</p>`;
  await refreshConnect();
  startConnectPolling();
}

const HIGHLIGHT_LANGUAGES = {
  md: "markdown",
  markdown: "markdown",
  js: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  jsx: "javascript",
  ts: "typescript",
  tsx: "typescript",
  json: "json",
  jsonl: "json",
  py: "python",
  sh: "bash",
  bash: "bash",
  toml: "ini",
  ini: "ini",
  conf: "ini",
  cfg: "ini",
  yaml: "yaml",
  yml: "yaml",
  html: "xml",
  htm: "xml",
  xml: "xml",
  css: "css",
  go: "go",
  rs: "rust",
  c: "c",
  h: "c",
  java: "java",
  rb: "ruby",
  php: "php",
  sql: "sql",
  svg: "xml",
};
const MAX_HIGHLIGHT_CHARS = 200_000;

function highlightFile(text, path) {
  const source = String(text ?? "");
  fileText.className = "";
  fileText.textContent = source;
  const extension = String(path || "").split(".").pop().toLowerCase();
  const language = HIGHLIGHT_LANGUAGES[extension];
  if (!language || !window.hljs || source.length > MAX_HIGHLIGHT_CHARS) return;
  try {
    const result = window.hljs.highlight(source, { language, ignoreIllegals: true });
    fileText.innerHTML = result.value;
    fileText.classList.add("hljs");
  } catch {
    fileText.textContent = source;
  }
}

const FILE_CHECK_TTL_MS = 60_000;

/** A machine that did not answer gets no new question for a while. The others still do. */
const fileChecksRest = (key) => Date.now() - (ui.fileCheckFailures.get(key) ?? 0) < FILE_CHECK_TTL_MS;

function unlinkFile(link) {
  const code = link.querySelector("code");
  if (code) link.replaceWith(code);
  else link.replaceWith(document.createTextNode(link.textContent || ""));
}

function unpendFileLinks() {
  chatInner.querySelectorAll(".file-link.pending").forEach((link) => {
    link.classList.remove("pending");
    link.removeAttribute("tabindex");
  });
}

function applyFileCheck(link, exists) {
  if (exists) {
    link.classList.remove("pending");
    link.removeAttribute("tabindex");
    link.dataset.checked = "1";
    return;
  }
  unlinkFile(link);
}

function applyCachedFileChecks() {
  if (!ui.selectedId) return;
  const now = Date.now();
  for (const link of chatInner.querySelectorAll(".file-link[data-path]")) {
    const cached = ui.fileChecks.get(`${selectionKey()}:${link.dataset.path}`);
    if (cached && now - cached.at < FILE_CHECK_TTL_MS) {
      applyFileCheck(link, cached.exists);
    }
  }
}

function scheduleFileChecks() {
  clearTimeout(ui.fileCheckTimer);
  if (!hostOffline(state.selected)) ui.fileCheckTimer = setTimeout(verifyFileLinks, 0);
}

function extractFilePaths(text, bare = false) {
  const found = [];
  if (bare) {
    for (const token of String(text || "").split(/(\s+)/)) {
      const match = PATH_EDGE.exec(token);
      if (match && isFilePath(match[2])) found.push(splitFilePath(match[2]).path);
    }
    return found;
  }
  for (const [, code, bang, label, enclosed, barePath, bold] of text.matchAll(INLINE_MARKDOWN)) {
    if (code && isFilePath(code)) found.push(splitFilePath(code).path);
    if (bold) found.push(...extractFilePaths(bold));
    if (label || bang) {
      const file = namedLinkFile(enclosed ?? barePath);
      if (file) found.push(file.path);
    }
  }
  return found;
}

function messageFilePaths(messages) {
  const paths = new Set();
  for (const message of messages) {
    if (message.kind === "tool") continue;
    const text = String(message.text || "");
    const fromUser = message.role === "user" && !/<teammate-message\b/i.test(text);
    if (!fromUser && message.role !== "assistant") continue;
    const source = fromUser ? userBubbleText(message, false).view : text;
    for (const path of extractFilePaths(source, fromUser)) {
      paths.delete(path);
      paths.add(path);
    }
  }
  return [...paths].reverse();
}

// The paths the Files panel can show, relative to the session folder.
function sessionFilePaths() {
  const root = state.selected?.cwd?.replace(/\/?$/, "/");
  return [...new Set(messageFilePaths(ui.messages).map((path) =>
    root && path.startsWith(root) ? path.slice(root.length) : path,
  ))];
}

async function fetchFileExistence(sessionId, paths, host = sessionHost(sessionId)) {
  const key = sessionKey(sessionId, host);
  if (fileChecksRest(key) || !paths.length) return null;
  try {
    const response = await fetch(
      `/api/sessions/${encodeURIComponent(sessionId)}/files/exist`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ paths, host }),
      },
    );
    if (!response.ok) {
      ui.fileCheckFailures.set(key, Date.now());
      return null;
    }
    const data = await response.json();
    const files = data.files || {};
    const stamp = Date.now();
    ui.fileCheckFailures.delete(key);
    for (const path of paths) {
      ui.fileChecks.set(`${key}:${path}`, {
        exists: Boolean(files[path]),
        at: stamp,
      });
    }
    return files;
  } catch {
    ui.fileCheckFailures.set(key, Date.now());
    return null;
  }
}

async function verifyFileLinks() {
  if (hostOffline(state.selected)) return;
  if (!chatInner.querySelector(".file-link")) return;
  if (fileChecksRest(selectionKey())) {
    unpendFileLinks();
    return;
  }
  if (!ui.selectedId || ui.fileCheckInFlight) return;
  const sessionId = ui.selectedId;
  const startedKey = selectionKey();
  const pending = new Map();
  const now = Date.now();
  for (const link of chatInner.querySelectorAll(".file-link[data-path]")) {
    const path = link.dataset.path;
    const cached = ui.fileChecks.get(`${startedKey}:${path}`);
    if (cached && now - cached.at < FILE_CHECK_TTL_MS) {
      applyFileCheck(link, cached.exists);
    } else if (!pending.has(path)) {
      pending.set(path, [link]);
    } else {
      pending.get(path).push(link);
    }
  }
  if (!pending.size) return;
  const paths = [...pending.keys()].slice(0, 300);
  ui.fileCheckInFlight = true;
  try {
    const files = await fetchFileExistence(sessionId, paths);
    if (!files) {
      unpendFileLinks();
      return;
    }
    if (selectionKey() !== startedKey) return;
    for (const [path, links] of pending) {
      const exists = Boolean(files[path]);
      for (const link of links) {
        if (document.contains(link)) applyFileCheck(link, exists);
      }
    }
  } finally {
    ui.fileCheckInFlight = false;
    if (chatInner.querySelector(".file-link.pending")) scheduleFileChecks();
  }
}

async function fetchFile(path) {
  const response = await fetch(
    `/api/sessions/${encodeURIComponent(ui.selectedId)}/file?path=${encodeURIComponent(path)}&${hostQuery(ui.selectedId)}`,
  );
  return { response, data: await response.json().catch(() => ({})) };
}

/// A link in a file starts at the folder of that file. A path in code often starts at the
/// folder of the session, so the second place to look is the path as it stands.
async function linkFilesIn(root, file) {
  highlightCodeBlocks(root);
  const request = ui.fileRequest;
  const links = [...root.querySelectorAll(".file-link[data-path]")].slice(0, 150);
  const places = links.map(({ dataset }) => [besideFile(file, dataset.path), dataset.path]);
  const found = await fetchFileExistence(ui.selectedId, [...new Set(places.flat())]);
  if (request !== ui.fileRequest) return;
  links.forEach((link, index) => {
    const place = found ? places[index].find((path) => found[path]) : places[index][0];
    if (place) link.dataset.path = place;
    applyFileCheck(link, Boolean(place));
  });
}

const reader = fileView({
  markdown: richTextHtml,
  linkFiles: linkFilesIn,
  // An app without the key cannot tell a message of this page from one of the file.
  mayRunScripts: () => !window.PhoneBridge || Boolean(phoneKey),
  pageUrl: (path, scripts) =>
    `/api/sessions/${encodeURIComponent(ui.selectedId)}/page?path=${encodeURIComponent(path)}&${hostQuery(ui.selectedId)}${scripts ? "&scripts=1" : ""}`,
  showRaw(text, path, line) {
    highlightFile(text || t("(empty)"), path);
    scrollFileToLine(line);
  },
  showPicture(url, name) {
    fileImageEl.src = url;
    fileImageEl.alt = name;
  },
  async readPicture(path) {
    const { response, data } = await fetchFile(path);
    if (!response.ok || data.kind !== "image") throw new Error(data.error || t("not a picture"));
    return data.dataUrl;
  },
});

async function readPanelFile(target, targetLine, scroll = 0) {
  const request = ui.fileRequest;
  const asked = signIns;
  loadedFilePath = target;
  fileTitle.textContent = targetLine ? `${target}:${targetLine}` : target;
  fileMeta.textContent = t("Reading");
  filePreview.scrollTop = filePreview.scrollLeft = 0;
  fileText.className = "";
  fileText.textContent = "";
  fileImageEl.removeAttribute("src");
  fileImageEl.alt = "";
  reader.start(target, targetLine);
  try {
    const { response, data } = await fetchFile(target);
    if (request !== ui.fileRequest) return;
    if (response.status === 401) {
      endSession(asked);
      return;
    }
    if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
    if (typeof data.path === "string" && data.path) loadedFilePath = data.path;
    fileTitle.textContent = `${data.relative || data.path}${targetLine ? `:${targetLine}` : ""}`;
    const text = reader.show(data);
    if (text === null) {
      fileText.parentElement.hidden = true;
      fileImage.hidden = false;
      fileImageEl.src = data.dataUrl;
      fileImageEl.alt = data.relative || data.path;
      fileMeta.textContent = `${data.path} / ${formatBytes(data.size)} / ${t("image")}`;
    } else {
      fileMeta.textContent = t("{path} / {count} lines", { path: `${data.path}${targetLine ? `:${targetLine}` : ""}`, count: Math.max(1, String(text || "").split("\n").length) });
      if (reader.handles()) {
        if (scroll) filePreview.scrollTop = scroll;
        return;
      }
      highlightFile(text || t("(empty)"), data.path || target);
      scrollFileToLine(targetLine);
    }
  } catch (error) {
    if (request !== ui.fileRequest) return;
    reader.clear();
    fileMeta.textContent = target;
    fileText.className = "file-error";
    fileText.textContent = fileErrorText(error);
  }
}

/// A failed fetch means the server did not answer. Its own messages pass through unchanged.
function fileErrorText(error) {
  if (error instanceof TypeError) {
    return t("The server did not answer. Open the file again when the connection returns.");
  }
  return error.message || t("Could not read the file.");
}

function textNodeAt(root, offset) {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let remaining = offset;
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const length = node.nodeValue.length;
    if (remaining < length) return { node, offset: remaining };
    remaining -= length;
  }
  return null;
}

function scrollFileToLine(line) {
  if (!line || line < 1) return;
  const body = fileText.closest(".file-body");
  if (!body) return;
  const text = fileText.textContent || "";
  let offset = 0;
  for (let row = 1; row < line; row++) {
    const next = text.indexOf("\n", offset);
    if (next < 0) {
      offset = text.length;
      break;
    }
    offset = next + 1;
  }
  const point = textNodeAt(fileText, offset);
  if (!point) return;
  const range = document.createRange();
  // One character, because a range without one has no place at the start of a line.
  range.setStart(point.node, point.offset);
  range.setEnd(point.node, point.offset + 1);
  const rect = range.getBoundingClientRect();
  const bodyRect = body.getBoundingClientRect();
  body.scrollTop = Math.max(0, body.scrollTop + rect.top - bodyRect.top - 40);
}

function setFileMax(max) {
  app.classList.toggle("file-max", max);
  fileMaxBtn.setAttribute("aria-pressed", String(max));
  const label = max ? t("Restore panel") : t("Enlarge panel");
  setPanelModality();
  fileMaxBtn.setAttribute("aria-label", label);
  fileMaxBtn.title = label;
}

function toggleFileMax() {
  panelMotion.resizePanel(filePanel, () => setFileMax(!app.classList.contains("file-max")));
  fileMaxBtn.focus();
}

let fileListSignature = "";
let checkingListSession = null;

function renderFiles() {
  const sessionId = ui.selectedId;
  if (!sessionId || !messagesReady(sessionId)) {
    filesList.replaceChildren(el("p", "files-empty", t("No files in this session.")));
    fileListSignature = "";
    return;
  }
  const paths = sessionFilePaths();
  const known = paths.filter((path) => ui.fileChecks.get(`${selectionKey()}:${path}`)?.exists);
  const now = Date.now();
  const unchecked = paths.filter((path) => {
    const checked = ui.fileChecks.get(`${selectionKey()}:${path}`);
    return !checked || now - checked.at >= FILE_CHECK_TTL_MS;
  });
  let empty = t("No files in this session.");
  if (unchecked.length) empty = fileChecksRest(selectionKey()) ? t("Could not verify session files.") : t("Checking files");
  const signature = JSON.stringify([sessionId, known, known.length ? "" : empty]);
  if (signature !== fileListSignature) {
    const focusedPath = filesList.contains(document.activeElement) ? document.activeElement.dataset.path : null;
    const rows = known.map((path) => {
      const slash = path.lastIndexOf("/");
      const row = el("button", "file-row");
      row.type = "button";
      row.title = row.dataset.path = path;
      row.appendChild(el("span", "file-row-name", path.slice(slash + 1)));
      if (slash >= 0) row.appendChild(el("span", "file-row-dir", path.slice(0, slash) || "/"));
      row.addEventListener("click", () => openFile(path, 0, row));
      return row;
    });
    filesList.replaceChildren(...(rows.length ? rows : [el("p", "files-empty", empty)]));
    rows.find((row) => row.dataset.path === focusedPath)?.focus({ preventScroll: true });
    fileListSignature = signature;
  }
  for (const row of filesList.querySelectorAll(".file-row")) {
    row.setAttribute("aria-current", String(panelRoute?.view === "preview" && row.dataset.path === panelRoute.path));
  }
  const listKey = selectionKey();
  if (!unchecked.length || fileChecksRest(listKey) || checkingListSession === listKey) return;
  checkingListSession = listKey;
  fetchFileExistence(sessionId, unchecked.slice(0, 300)).finally(() => {
    if (checkingListSession !== listKey) return;
    checkingListSession = null;
    if (selectionKey() === listKey && !filesList.closest("[hidden]")) renderFiles();
  });
}


function isRunningTask(message) {
  if (message.kind !== "tool" || message.tool?.status !== "running") return false;
  const tool = message.tool;
  return (tool.kind === "shell" && tool.background) || tool.kind === "agent" || tool.kind === "schedule";
}

let taskListSignature = "";

const BADGE_LIMIT = 99;
let badgeFileKey = "";
let badgeFiles = [];
let badgeFilesSession = null;
let badgeFilesHost = "";
// One in-flight badge check per session. A check for one session must not stop
// the check for another session, or the second session waits for the next render.
const badgeCheckInFlight = new Set();

function paintBadge(badge, count) {
  badge.hidden = count < 1;
  if (badge.hidden) return;
  const text = count > BADGE_LIMIT ? `${BADGE_LIMIT}+` : String(count);
  if (badge.textContent !== text) badge.textContent = text;
}

// The badge shows the files the panel lists, so it checks existence the same
// way. Checks run in the background and the cache serves both views.
function checkBadgeFiles(sessionId, host, paths) {
  const key = sessionKey(sessionId, host);
  if (badgeCheckInFlight.has(key) || fileChecksRest(key) || !paths.length) return;
  const now = Date.now();
  const unchecked = paths.filter((path) => {
    const checked = ui.fileChecks.get(`${key}:${path}`);
    return !checked || now - checked.at >= FILE_CHECK_TTL_MS;
  });
  if (!unchecked.length) return;
  badgeCheckInFlight.add(key);
  fetchFileExistence(sessionId, unchecked.slice(0, 300), host).then(() => {
    badgeCheckInFlight.delete(key);
    if (selectionKey() === key) scheduleRender();
  });
}

// The counts show without opening a panel. On a phone the two buttons are
// hidden and the tools popover is the only path, so it carries the same counts.
function updateToolBadges() {
  const live = Boolean(ui.selectedId && messagesReady(ui.selectedId));
  let running = 0;
  let textLength = 0;
  if (live) {
    for (const message of ui.messages) {
      if (isRunningTask(message)) running += 1;
      if (message.kind !== "tool") textLength += String(message.text || "").length;
    }
  }
  let files = 0;
  if (live) {
    const key = `${ui.messagesSessionId}:${ui.messages.length}:${textLength}`;
    if (key !== badgeFileKey) {
      badgeFileKey = key;
      badgeFilesSession = ui.selectedId;
      badgeFilesHost = ui.selectedHost;
      badgeFiles = sessionFilePaths();
    }
    files = badgeFiles.filter((path) =>
      ui.fileChecks.get(`${sessionKey(badgeFilesSession, badgeFilesHost)}:${path}`)?.exists).length;
    checkBadgeFiles(badgeFilesSession, badgeFilesHost, badgeFiles);
  } else {
    badgeFileKey = "";
    badgeFiles = [];
    badgeFilesSession = null;
  }
  const enabled = !tasksBtn.disabled;
  const taskCount = enabled ? running : 0;
  const fileCount = enabled ? files : 0;
  paintBadge(tasksBadge, taskCount);
  paintBadge(filesBadge, fileCount);
  tasksBtn.title = taskCount ? t("Tasks: {count} running", { count: taskCount }) : t("Tasks");
  tasksBtn.setAttribute("aria-label", tasksBtn.title);
  filesBtn.title = fileCount ? t("Files: {count} in this session", { count: fileCount }) : t("Files");
  filesBtn.setAttribute("aria-label", filesBtn.title);
  const setEntry = (button, text) => {
    const label = button.querySelector("span") || button;
    label.textContent = text;
  };
  setEntry(taskEntry, taskCount ? t("Tasks ({count})", { count: taskCount }) : t("Tasks"));
  setEntry(fileEntry, fileCount ? t("Files ({count})", { count: fileCount }) : t("Files"));
}

function renderTasks() {
  const tools = messagesReady(ui.selectedId) ? ui.messages.filter(isRunningTask).reverse() : [];
  const signature = JSON.stringify([ui.selectedId, tools.map(({ seq, ts, tool }) => {
    const key = `${selectionKey()}:${tool.taskId}`;
    return [seq, ts, tool, relativeTime(Date.parse(ts)), ui.taskOpen.has(key)];
  })]);
  if (signature === taskListSignature) return;
  taskListSignature = signature;
  const focus = tasksList.contains(document.activeElement) ? document.activeElement.dataset.task : null;
  if (!tools.length) {
    tasksList.replaceChildren(el("p", "task-empty", t("No running tasks in this session.")));
    return;
  }
  const section = el("section", "task-section");
  const head = el("div", "task-section-head");
  head.append(el("h3", "", t("Running")), el("span", "task-count", String(tools.length)));
  section.appendChild(head);
  for (const message of tools) {
    section.appendChild(message.tool.kind === "shell" ? shellTaskRow(message) : toolTaskRow(message));
  }
  tasksList.replaceChildren(section);
  if (focus) tasksList.querySelector(`[data-task="${CSS.escape(focus)}"]`)?.focus({ preventScroll: true });
}

function shellTaskRow(message) {
  const tool = message.tool;
  const row = el("div", "task-item");
  const key = `${selectionKey()}:${tool.taskId}`;
  const canExpand = Boolean(tool.taskId && tool.outputPath);
  const main = canExpand ? el("button", "task-main") : el("div", "task-main static");
  main.appendChild(el("span", "task-label", tool.label || t("Shell")));
  main.appendChild(el("span", "task-summary", tool.summary || ""));
  main.appendChild(el("span", "task-state", relativeTime(Date.parse(message.ts)) || toolState(tool.status)));
  if (canExpand) {
    main.type = "button";
    main.dataset.task = key;
    main.setAttribute("aria-expanded", String(ui.taskOpen.has(key)));
    const arrow = el("span", "task-arrow", ui.taskOpen.has(key) ? "▾" : "▸");
    arrow.setAttribute("aria-hidden", "true");
    main.appendChild(arrow);
    main.addEventListener("click", () => toggleTaskOutput(message));
  }
  row.appendChild(main);
  if (canExpand && ui.taskOpen.has(key)) row.append(...taskDetail(tool, key));
  const meta = taskMeta([tool.taskId, message.ts ? t("started {time}", { time: clock(message.ts) }) : ""]);
  if (meta) row.appendChild(meta);
  return row;
}

/** What the task runs, and what it wrote. */
function taskDetail(tool, key) {
  const command = tool.command || tool.summary || "";
  const copy = el("button", "", t("Copy"));
  copy.type = "button";
  copy.setAttribute("aria-label", t("Copy the command"));
  copy.addEventListener("click", () => copyFrom(copy, command));
  const runs = el("div", "task-part");
  runs.append(el("span", "", t("Runs")), copy);
  const writes = el("div", "task-part");
  writes.append(el("span", "", t("Output")), el("small", "", t("Newest lines, live")));
  const output = el("pre", "task-output");
  output.dataset.output = key;
  output.tabIndex = 0;
  output.textContent = taskOutputText(key);
  // The newest line is the last one, and a row has no height before it is on the page.
  requestAnimationFrame(() => { output.scrollTop = output.scrollHeight; });
  return [runs, el("pre", "task-command", command), writes, output];
}

function taskOutputText(key) {
  const output = ui.taskOutputs.get(key);
  if (!output) return t("Loading");
  if (!output.text) return t("No output yet.");
  return (output.truncated ? t("Earlier output is hidden.\n") : "") + output.text;
}

/** New output goes into the open row. A person who reads older lines keeps their place. */
function paintTaskOutput(key) {
  const output = tasksList.querySelector(`[data-output="${CSS.escape(key)}"]`);
  const text = taskOutputText(key);
  if (!output || output.textContent === text) return;
  const follows = output.scrollHeight - output.scrollTop - output.clientHeight < 24;
  output.textContent = text;
  if (follows) output.scrollTop = output.scrollHeight;
}

function toolTaskRow(message) {
  const tool = message.tool;
  const row = el("div", "task-item");
  const main = el("div", "task-main static");
  const summary =
    tool.kind === "schedule" && tool.cron
      ? `${tool.cron}${tool.recurring === false ? t(" (once)") : ""}`
      : tool.summary || "";
  main.appendChild(el("span", "task-label", tool.label || tool.name || t("Task")));
  main.appendChild(el("span", "task-summary", summary));
  const state = toolState(tool.status);
  if (state) main.appendChild(el("span", `task-state ${tool.status || ""}`, state));
  row.appendChild(main);
  if (tool.kind === "schedule" && tool.prompt) {
    row.appendChild(el("p", "task-prompt", String(tool.prompt).slice(0, 400)));
  }
  const bits = [tool.subagent_type, tool.delaySeconds ? t("in {seconds}s", { seconds: tool.delaySeconds }) : "", message.ts ? clock(message.ts) : ""];
  const meta = taskMeta(bits);
  if (meta) row.appendChild(meta);
  return row;
}

function taskMeta(bits) {
  const text = bits.filter(Boolean).join(" / ");
  return text ? el("div", "task-meta", text) : null;
}

function toggleTaskOutput(message) {
  const taskId = message.tool?.taskId;
  if (!taskId || !ui.selectedId) return;
  const key = `${selectionKey()}:${taskId}`;
  if (ui.taskOpen.delete(key)) {
    renderTasks();
    return;
  }
  ui.taskOpen.add(key);
  renderTasks();
  followTaskOutput(key, ui.selectedId, taskId);
}

const TASK_OUTPUT_PAUSE_MS = 3000;

/** Reads the output until the row closes. The next read waits for the last one, so a slow machine gets one at a time. */
async function followTaskOutput(key, sessionId, taskId) {
  if (ui.taskLoading.has(key)) return;
  ui.taskLoading.add(key);
  try {
    const shown = () => panelRoute?.view === "tasks" && tasksList.querySelector(`[data-output="${CSS.escape(key)}"]`);
    while (ui.taskOpen.has(key) && shown()) {
      if (!document.hidden) {
        const output = await readTaskOutput(sessionId, taskId);
        if (!ui.taskOpen.has(key)) return;
        ui.taskOutputs.set(key, output);
        paintTaskOutput(key);
      }
      await new Promise((resolve) => setTimeout(resolve, TASK_OUTPUT_PAUSE_MS));
    }
  } finally {
    ui.taskLoading.delete(key);
    // A row that left the page starts closed the next time, so it never shows old output as live.
    ui.taskOpen.delete(key);
    ui.taskOutputs.delete(key);
  }
}

async function readTaskOutput(sessionId, taskId) {
  try {
    const response = await fetch(
      `/api/sessions/${encodeURIComponent(sessionId)}/tasks/${encodeURIComponent(taskId)}/output?${hostQuery(sessionId)}`,
    );
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
    return { text: String(data.text || ""), truncated: Boolean(data.truncated) };
  } catch (error) {
    return { text: error.message || t("Could not read the output."), truncated: false };
  }
}

let toastTimer = null;
/** Only for an error that has no other place on the page. */
function toast(message, variant = "info") {
  clearTimeout(toastTimer);
  toastEl.textContent = t(message);
  toastEl.className = `toast ${variant === "info" ? "" : variant}`.trim();
  toastWrap.dataset.state = "shown";
  toastTimer = setTimeout(() => { toastWrap.dataset.state = ""; }, 5000);
}

/** A note stands over the conversation and above the message box, also when they change their size
    while it shows. The conversation slides when the list goes, and these numbers name its end. */
function placeToast() {
  const { offsetLeft, offsetWidth } = mainEl;
  const sizes = { middle: offsetLeft + offsetWidth / 2, wide: offsetWidth, below: composerWrap.offsetHeight };
  for (const [name, size] of Object.entries(sizes)) toastWrap.style.setProperty(`--${name}`, `${size}px`);
}

/* Theme and menu */

function applyTheme() {
  const stored = storage.get("rct-theme");
  if (stored === "light" || stored === "dark") document.documentElement.dataset.theme = stored;
}

function themeChoice() {
  const stored = storage.get("rct-theme");
  return stored === "light" || stored === "dark" ? stored : "system";
}

function setTheme(choice) {
  if (choice === "system") {
    delete document.documentElement.dataset.theme;
    storage.remove("rct-theme");
  } else {
    document.documentElement.dataset.theme = choice;
    storage.set("rct-theme", choice);
  }
  tellBackground();
  renderSettings();
}

function renderSettings() {
  for (const button of settingsDialog.querySelectorAll("[data-theme-choice]")) {
    button.setAttribute("aria-pressed", String(button.dataset.themeChoice === themeChoice()));
  }
  for (const button of settingsDialog.querySelectorAll("[data-language-choice]")) {
    button.setAttribute("aria-pressed", String(button.dataset.languageChoice === languagePreference()));
  }
}

/** Apply a new language to the static page and to every part of the console that is already drawn. */
function setLanguage(choice) {
  setLanguagePreference(choice);
  // Static nodes already changed. Force the rendered parts to draw again in the new language.
  ui.sessionsSignature = "";
  ui.chatStructure = "";
  ui.renderedMessages = [];
  renderSettings();
  renderQuestion(null);
  render();
  held.redraw();
  renderHeld();
  sideState.replaceChildren(
    el("i"),
    document.createTextNode(terminalOffline ? t("Reconnecting") : t("Server connected")),
  );
  labelMenuButton();
  syncPanelSplit();
  document.dispatchEvent(new Event("rc-language"));
  if (ui.connectOpen) {
    ui.connectView = "";
    renderConnect();
  }
  if (typeof showShamanPanel === "function" && !settingsDialog.querySelector("#shaman")?.hidden) {
    showShamanPanel();
  }
}

let showShamanPanel = null;

chatInner.addEventListener("animationend", (event) => {
  if (event.animationName === "session-arrives") chatInner.classList.remove("arrives");
});

function bindSettings() {
  const showShaman = shamanSettings(settingsDialog, state);
  showShamanPanel = showShaman;
  for (const button of document.querySelectorAll(".settings-btn")) {
    button.addEventListener("click", () => {
      renderSettings();
      settingsDialog.showModal();
      showShaman();
    });
  }
  settingsDialog.addEventListener("click", (event) => {
    const choice = event.target.closest("[data-theme-choice]");
    const language = event.target.closest("[data-language-choice]");
    if (language) setLanguage(language.dataset.languageChoice);
    else if (choice) setTheme(choice.dataset.themeChoice);
    else if (event.target === settingsDialog || event.target.id === "settings-done") settingsDialog.close();
  });
}

const listClosed = () => app.classList.contains("list-closed");

/** The button opens the drawer on a phone, and hides or shows the list beside a conversation. */
function labelMenuButton() {
  const label = drawerLayout.matches ? t("Open sessions") : listClosed() ? t("Show sessions") : t("Hide sessions");
  const button = $("#menu-btn");
  button.title = button.ariaLabel = label;
  button.setAttribute("aria-expanded", String(drawerLayout.matches ? ui.sidebarOpen : !listClosed()));
}

function closeList(closed) {
  if (closed === listClosed()) return;
  const main = $(".main");
  const before = main.getBoundingClientRect().left;
  // The split view belongs to the hidden-list layout. Close the panel from its split place
  // before the list returns, so it slides out to the right instead of across the chat.
  const closingPanel = !closed && panelSplit && panelRoute;
  if (closingPanel) {
    panelSplit = false;
    hidePanel(false);
  }
  app.classList.add("list-moves");
  app.classList.toggle("list-closed", closed);
  storage.set("rct.list", closed ? "closed" : "open");
  labelMenuButton();
  if (!closingPanel) syncPanelSplit();
  const moved = before - main.getBoundingClientRect().left;
  if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  main.animate({ translate: [`${moved}px 0`, "0 0"] }, { duration: 240, easing: "cubic-bezier(0.32, 0.72, 0, 1)" });
}

function openMenu() {
  if (!drawerLayout.matches) {
    closeList(false);
    return;
  }
  $("#menu-btn").setAttribute("aria-expanded", "true");
  ui.sidebarOpen = true;
  listMovedAt = -LIST_RESTS_IN;
  showFocusedRow("auto");
  app.classList.add("menu-open");
  backdrop.classList.add("visible");
}

function closeMenu() {
  if (drawerLayout.matches) $("#menu-btn").setAttribute("aria-expanded", "false");
  ui.sidebarOpen = false;
  app.classList.remove("menu-open");
  backdrop.classList.remove("visible");
}

/* Bindings */

function bind() {
  if (phoneBridge()) {
    sideState.classList.add("phone-action");
    sideState.setAttribute("role", "button");
    sideState.setAttribute("aria-live", "polite");
    sideState.setAttribute("aria-haspopup", "dialog");
    sideState.tabIndex = 0;
    const openPhoneConnection = () => sayToPhone("connection");
    sideState.addEventListener("click", openPhoneConnection);
    sideState.addEventListener("keydown", (event) => {
      if (event.key !== "Enter" && event.key !== " ") return;
      event.preventDefault();
      openPhoneConnection();
    });
  }
  const remembered = storage.get("rct.selected");
  if (launchSelection.session) {
    ui.selectedId = launchSelection.session;
    ui.selectedHost = launchSelection.host;
    rememberSelection();
  } else if (remembered) {
    ui.selectedId = remembered;
    ui.selectedHost = storage.get("rct.selectedHost") || "";
  }

  threadsScroll.addEventListener("scroll", scheduleThreadScroll, { passive: true });
  for (const name of ["pointerdown", "touchmove", "wheel"]) {
    threadsScroll.addEventListener(name, () => { listMovedAt = performance.now(); }, { passive: true });
  }
  new ResizeObserver(scheduleThreadScroll).observe(threadsScroll);
  new ResizeObserver(placeFocusGlide).observe(threadsEl);
  setInterval(showThreadTimes, TIMES_EVERY);
  phoneLayout.addEventListener("change", placeUsage);
  placeUsage();
  followQuestion();
  // The box is as wide as the conversation, and its padding holds the safe area of a phone.
  new ResizeObserver(placeToast).observe(composerWrap, { box: "border-box" });
  bindSettings();
  composerEl.addEventListener("input", () => {
    draftEdited();
    resizeComposer();
    renderComposer();
  });
  composerEl.addEventListener("focusin", () => {
    const session = state.sessions.find(sameSelection);
    if (session) void acknowledgeSession(session.id, session.host, { fromFocus: true });
  });
  window.addEventListener("pagehide", persistComposerDraft);
  composerEl.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !isComposing(event)) {
      event.preventDefault();
      sendMessage();
    }
  });
  chatInner.addEventListener("click", (event) => {
    const sessionsButton = event.target.closest(".welcome-sessions");
    if (sessionsButton) {
      openMenu();
      return;
    }
    const run = event.target.closest(".run-command");
    if (run) {
      openRunCommand(run);
      return;
    }
    const link = event.target.closest(".file-link");
    if (link) {
      openFile(link.dataset.path, Number(link.dataset.line) || 0, link);
      return;
    }
    const edit = event.target.closest("[data-edit]");
    if (edit) {
      editUnsent(edit.closest(".turn").dataset.id);
      return;
    }
    const discard = event.target.closest("[data-discard]");
    if (discard) {
      discardUnsent(discard.closest(".turn").dataset.id);
      return;
    }
    const copy = event.target.closest(".code-copy");
    if (copy) {
      void copyFrom(copy, copy.closest(".code-block")?.querySelector("code")?.textContent);
      return;
    }
    const sender = event.target.closest(".sender");
    if (sender) {
      const session = sessionBehind(sender);
      if (session) selectSession(session.id, session.host);
      return;
    }
    const more = event.target.closest(".user-more");
    if (!more) return;
    const bubble = more.closest(".bubble");
    const key = bubble.dataset.key;
    const expanded = bubble.classList.toggle("expanded");
    if (expanded) ui.expandedUsers.add(key);
    else ui.expandedUsers.delete(key);
    more.textContent = expanded ? t("Show less") : t("Show more");
    more.setAttribute("aria-expanded", String(expanded));
    const message = ui.messages.find((item) => String(item.seq) === bubble.dataset.seq);
    const textEl = bubble.querySelector(".user-text");
    if (message && textEl) {
      const { view, images } = userBubbleText(message, expanded);
      textEl.innerHTML = userTextHtml(view, images.length);
      applyCachedFileChecks();
      scheduleFileChecks();
    } else {
      ui.chatStructure = "";
      scheduleRender();
    }
  });
  $("#file-prose").addEventListener("click", (event) => {
    const link = event.target.closest(".file-link:not(.pending)");
    if (link) openFileFromFile(link);
    const copy = event.target.closest(".code-copy");
    if (copy) void copyFrom(copy, copy.closest(".code-block")?.querySelector("code")?.textContent);
  });
  sendBtn.addEventListener("click", sendMessage);
  historyBtn.addEventListener("click", loadEarlier);
  jumpUserBtn.addEventListener("click", jumpToUserTurn);
  chatEl.addEventListener("scroll", () => {
    if (chatEl.scrollTop < 120 && ui.userScroll && !ui.railDrag && !ui.earlierFailed) loadEarlier();
    if (!ui.railFrame) {
      ui.railFrame = requestAnimationFrame(() => {
        ui.railFrame = 0;
        if (ui.userScroll) {
          markUserScroll();
          showMessageRail();
        }
        updateMessageRail();
        updateJumpUser();
      });
    }
  }, { passive: true });
  chatEl.addEventListener("wheel", () => {
    ui.anchorUser = false;
    ui.earlierAnchor = null;
    markUserScroll();
    showMessageRail();
  }, { passive: true });
  chatEl.addEventListener("touchstart", () => {
    ui.anchorUser = false;
    ui.earlierAnchor = null;
    markUserScroll();
  }, { passive: true });
  chatEl.addEventListener("pointerdown", () => {
    ui.anchorUser = false;
    ui.earlierAnchor = null;
    markUserScroll();
  });
  document.addEventListener("keydown", (event) => {
    if (!scrollsChat(event)) return;
    ui.anchorUser = false;
    ui.earlierAnchor = null;
    markUserScroll();
  });
  msgRail.addEventListener("click", (event) => {
    if (!ui.railDragMoved) return;
    ui.railDragMoved = false;
    event.stopImmediatePropagation();
    event.preventDefault();
  }, true);
  msgRail.addEventListener("pointerdown", (event) => {
    if (event.pointerType === "mouse" && event.button !== 0) return;
    ui.earlierAnchor = null;
    ui.railDrag = { id: event.pointerId, startY: event.clientY, moved: false };
    setRailFromPointer(event);
    markUserScroll();
    showMessageRail();
  });
  msgRail.addEventListener("pointermove", (event) => {
    if (ui.railDrag && event.pointerId === ui.railDrag.id) {
      if (!ui.railDrag.moved && Math.abs(event.clientY - ui.railDrag.startY) > 3) {
        ui.railDrag.moved = true;
        ui.railDragMoved = true;
        msgRail.setPointerCapture(event.pointerId);
        msgRail.classList.add("dragging");
      }
      if (ui.railDrag.moved) {
        setRailFromPointer(event);
        showMessageRail();
        event.preventDefault();
        return;
      }
    }
    if (event.pointerType === "touch") return;
    const rect = msgRail.getBoundingClientRect();
    waveRail(event.clientY - rect.top);
  });
  const endRailDrag = (event) => {
    if (!ui.railDrag || event.pointerId !== ui.railDrag.id) return;
    const moved = ui.railDrag.moved;
    ui.railDrag = null;
    msgRail.classList.remove("dragging");
    if (msgRail.hasPointerCapture(event.pointerId)) {
      msgRail.releasePointerCapture(event.pointerId);
    }
    showMessageRail();
    if (moved) setTimeout(() => { ui.railDragMoved = false; }, 80);
  };
  msgRail.addEventListener("pointerup", endRailDrag);
  msgRail.addEventListener("pointercancel", endRailDrag);
  msgRail.addEventListener("pointerenter", (event) => {
    if (event.pointerType === "mouse" || event.pointerType === "pen") {
      ui.railHover = true;
      showMessageRail();
    }
  });
  msgRail.addEventListener("pointerleave", (event) => {
    if (event.pointerType === "mouse" || event.pointerType === "pen") {
      ui.railHover = false;
      updateMessageRail();
      showMessageRail();
    }
  });
  window.addEventListener("resize", () => {
    ui.railSignature = "";
    syncMessageRail();
    updateJumpUser();
  });
  app.classList.toggle("list-closed", storage.get("rct.list") === "closed");
  labelMenuButton();
  $("#menu-btn").addEventListener("click", () => {
    if (drawerLayout.matches) openMenu();
    else closeList(!listClosed());
  });
  backdrop.addEventListener("click", closeMenu);
  fileClose.addEventListener("click", dismissPanel);
  fileBackdrop.addEventListener("click", () => closePanel());
  panelBack.addEventListener("click", backWithinPanel);
  panelOverlay.addEventListener("change", onPanelOverlay);
  largeScreen.addEventListener("change", onScreenSize);
  splitLayout.addEventListener("change", syncPanelSplit);
  panelBorderControl = panelBorder({ app, panel: filePanel, grip: $("#panel-border"), storage, holdPlace });
  fileSplitBtn.addEventListener("click", () => {
    if (app.classList.contains("file-max")) setFileMax(false);
    panelSplit = !panelSplit;
    syncPanelSplit();
    fileSplitBtn.focus();
  });
  window.addEventListener("popstate", onPanelPop);
  keepSelectionInside({ chat: chatInner, panel: filePanel, readers: [filePreview, screenText, tasksList] });
  document.addEventListener("keydown", cyclePanelFocus);
  panelTabs.forEach((tab, index) => {
    tab.addEventListener("click", () => showTab(tab.dataset.view, tab));
    tab.addEventListener("keydown", (event) => {
      const target = { ArrowRight: index + 1, ArrowLeft: index - 1, Home: 0, End: panelTabs.length - 1 }[event.key];
      if (target === undefined) return;
      event.preventDefault();
      panelTabs[(target + panelTabs.length) % panelTabs.length].click();
    });
  });
  drawerLayout.addEventListener("change", () => {
    if (!drawerLayout.matches) closeMenu();
    labelMenuButton();
  });
  toolsPopover.addEventListener("beforetoggle", (event) => {
    if (event.newState === "open") {
      toolsPopover.style.top = toolsToggle.getBoundingClientRect().bottom + "px";
    }
  });
  toolsPopover.addEventListener("click", (event) => {
    const button = event.target.closest("[data-tool]");
    if (!button) return;
    toolsPopover.hidePopover();
    showPanel({ view: button.dataset.tool }, toolsToggle);
  });
  window.addEventListener("resize", () => {
    if (toolsPopover.matches(":popover-open")) toolsPopover.hidePopover();
  });
  $("#screen-btn").addEventListener("click", openScreen);
  $("#files-btn").addEventListener("click", openFiles);
  tasksBtn.addEventListener("click", openTasks);
  taskLine.addEventListener("click", openTasks);
  stopBtn.addEventListener("click", () => void stopAgent());
  fileMaxBtn.addEventListener("click", toggleFileMax);
  fileCopyPath.addEventListener("click", async () => {
    const path = loadedFilePath || panelRoute?.path || "";
    if (!path) return;
    const copied = await copyText(path);
    toast(copied ? t("Copied") : t("Could not copy"), copied ? "info" : "negative");
  });
  screenRefresh?.addEventListener("click", refreshScreen);
  screenWrapBtn?.addEventListener("click", toggleTerminalWrap);
  screenFontDown?.addEventListener("click", () => changeTerminalFont(-1));
  screenFontUp?.addEventListener("click", () => changeTerminalFont(1));
  screenCopy?.addEventListener("click", copyTerminalScreen);
  screenLatest?.addEventListener("click", () => {
    screenText.scrollTop = screenText.scrollHeight;
    updateScreenLatest();
  });
  screenText.addEventListener("scroll", updateScreenLatest, { passive: true });
  window.addEventListener("resize", () => {
    if (readTerminalSetting(TERMINAL_WRAP_KEY) === null) applyTerminalPrefs();
  });
  applyTerminalPrefs();
  $("#connect-btn").addEventListener("click", openConnect);
  rotateCancel.addEventListener("click", () => closeDialog("rotate"));
  rotateConfirm.addEventListener("click", () => {
    closeDialog("rotate");
    connectAction("rotate", rotateConfirm);
  });
  runClose.addEventListener("click", () => runDialog.close());
  runCancel.addEventListener("click", () => runDialog.close());
  runConfirm.addEventListener("click", confirmRunCommand);
  runDialog.addEventListener("close", () => {
    pendingRun = null;
  });
  newSessionBtn.addEventListener("click", openNewSession);
  newSessionMobileBtn.addEventListener("click", openNewSession);
  newSessionClose.addEventListener("click", () => newSessionDialog.close());
  newSessionCancel.addEventListener("click", () => newSessionDialog.close());
  newSessionSubmit.addEventListener("click", () => void submitNewSession());
  newSessionBrowse.addEventListener("click", openFolderPicker);
  folderPickBtn.addEventListener("click", openFolderPicker);
  brandMenuBtn.addEventListener("click", syncBrandMenu);
  brandMenu.addEventListener("toggle", () => {
    brandMenuBtn.setAttribute("aria-expanded", String(brandMenu.matches(":popover-open")));
  });
  brandMenu.addEventListener("click", (event) => {
    const item = event.target.closest("[data-brand-action]");
    if (!item) return;
    const action = item.dataset.brandAction;
    brandMenu.hidePopover();
    if (action === "new-session") newSessionBtn.click();
    else if (action === "connect") $("#connect-btn").click();
    else if (action === "settings") $(".brand-actions .settings-btn")?.click();
  });
  folderClose.addEventListener("click", () => folderDialog.close());
  folderUp.addEventListener("click", () => {
    if (ui.folderOpen && ui.folderParent) void loadFolders(newSessionHost.value, ui.folderParent, false, true);
  });
  folderBack.addEventListener("click", () => folderDialog.close());
  folderChoose.addEventListener("click", chooseFolder);
  folderDialog.addEventListener("close", () => resetFolderPicker());
  newSessionFolder.addEventListener("input", () => {
    syncFolderField();
  });
  newSessionRuntime.addEventListener("change", syncAgentIcon);
  bindSelect(newSessionHostTrigger, newSessionHostMenu, newSessionHost, () => "#i-machine");
  bindSelect(newSessionRuntimeTrigger, newSessionRuntimeMenu, newSessionRuntime, (value) => AGENT_SYMBOLS[runtimeOf(value)] || AGENT_SYMBOLS.claude);
  newSessionFolder.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || isComposing(event)) return;
    event.preventDefault();
    void submitNewSession();
  });
  newSessionHost.addEventListener("change", () => {
    syncHostSelect();
    fillNewSessionRuntime(newSessionHost.value, newSessionRuntime.value);
    closeFolderPicker();
    newSessionFolder.value = "";
    syncFolderField();
    showNewSessionError("");
  });
  newSessionDialog.addEventListener("cancel", (event) => {
    if (folderDialog.open) {
      event.preventDefault();
      folderDialog.close();
    }
  });
  newSessionDialog.addEventListener("close", () => {
    ui.newSessionRequest += 1;
    if (folderDialog.open) folderDialog.close();
    resetFolderPicker();
    newSessionSubmit.disabled = false;
    newSessionSubmit.textContent = t("Start session");
    showNewSessionError("");
  });
  document.querySelectorAll("[data-close]").forEach((node) => {
    node.addEventListener("click", () => closeDialog(node.getAttribute("data-close")));
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !document.querySelector("dialog[open]") && !dismissOverlay() && panelRoute) escapePanel();
  });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) pauseTerminal();
    else if (terminalOffline && navigator.onLine) startEvents();
    else void refreshScreen();
    // In the background the app watches with a small stream of its own. This one would
    // spend the battery on a page that nobody sees.
    if (phoneView && !sessionEnded) {
      if (document.hidden) stopEvents();
      else if (!ui.events) startEvents();
    }
    if (ui.events) return;
    if (document.hidden) clearTimeout(ui.pollTimer);
    else schedule(0);
  });
  window.addEventListener("offline", () => setPollState(true));
  window.addEventListener("online", () => {
    if (document.hidden) return;
    // Network emulation and mobile handoffs can leave an EventSource open but silent.
    // Establish a fresh stream, then use its open event to verify the screen again.
    startEvents();
  });
  window.addEventListener("beforeunload", stopEvents);
}

// The app opens this page with the token in the fragment. A fragment never
// reaches the server or a referrer, and it is removed before the first paint.
const SESSION_ENDED_MESSAGE =
  "This session has ended. Its access was revoked or it expired. Open the panel from the app to continue.";
let sessionEnded = false;

function unauthorized(message) {
  const box = document.createElement("main");
  box.style.cssText =
    "max-width:34rem;margin:18vh auto;padding:0 1.5rem;font:16px/1.5 system-ui,sans-serif;color:#222";
  const title = document.createElement("h1");
  title.textContent = t("Open the panel from the app");
  title.style.cssText = "font-size:1.35rem;margin:0 0 .75rem";
  const body = document.createElement("p");
  body.textContent = t(message);
  body.style.cssText = "margin:0;color:#555";
  box.append(title, body);
  document.body.replaceChildren(box);
}

function takeLaunchHash() {
  let token = "";
  let session = "";
  let host = "";
  try {
    const params = new URLSearchParams(location.hash.replace(/^#/, ""));
    token = params.get("token") || "";
    session = params.get("session") || "";
    host = params.get("host") || "";
  } catch {
    token = "";
  }
  if (token) history.replaceState(null, "", location.pathname + location.search);
  return { token, session, host };
}

async function login(token) {
  const response = await fetch("/api/auth", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ token }),
  });
  if (!response.ok) {
    const error = new Error(t("The pairing link has expired."));
    error.status = response.status;
    error.refused = true;
    throw error;
  }
}

async function followLaunchLink() {
  // A refused or ended page has no console left to update. A reload keeps the
  // launch link in the URL, so boot reads it.
  if (!booted || sessionEnded) {
    location.reload();
    return;
  }
  const launch = takeLaunchHash();
  if (!launch.token && !launch.session) return;
  try {
    if (launch.token) await login(launch.token);
  } catch (error) {
    toast(error.message || t("This page is not authorized."), "negative");
    return;
  }
  if (launch.session) selectSession(launch.session, launch.host);
}

async function authenticate() {
  const launch = takeLaunchHash();
  launchSelection.session = launch.session;
  launchSelection.host = launch.host;
  if (launch.token) await login(launch.token);
  const response = await fetch("/api/session", { cache: "no-store" });
  if (!response.ok) {
    const error = new Error(
      response.status === 401
        ? t("This browser has no owner or device session. Open the panel from the menu bar app.")
        : t("The server did not accept this session."),
    );
    error.status = response.status;
    throw error;
  }
  const data = await response.json();
  state.role = typeof data.role === "string" ? data.role : "";
}

async function boot() {
  try {
    await authenticate();
  } catch (error) {
    if (phoneBridge()) {
      // Keep the page and let the app renew. Only a token that POST /api/auth
      // refused is auth-failed; a page with no session at all is auth-missing.
      sessionEnded = true;
      showReauth(true);
      reauthPending = true;
      postToPhone(error.refused ? { type: "auth-failed", status: error.status || 0 } : { type: "auth-missing" });
      return;
    }
    unauthorized(error.message || t("This page is not authorized."));
    return;
  }
  if (state.role !== "owner") {
    const connect = document.querySelector("#connect-btn");
    if (connect) {
      connect.hidden = true;
      connect.disabled = true;
    }
  }
  const canStart = canStartSession();
  newSessionBtn.hidden = !canStart;
  newSessionMobileBtn.hidden = !canStart;
  bind();
  startCushions();
  render();
  booted = true;
  startUsage();
  if (calledFor) answerCall();
  else if ("EventSource" in window) startEvents();
  else schedule(0);
}

applyTheme();
tellBackground();
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", tellBackground);
// Boot can stop before bind(), and a later launch link must still work then.
window.addEventListener("hashchange", () => { void followLaunchLink(); });
void boot();
