// The messages that this page sent and the conversation does not show yet, for each session.
// A message says how far it got, right below its own text.
import { t } from "./i18n.js";
const WAITS_FOR = 45000;
const lists = new Map();
// A transcript snapshot can repeat the same echo across many updates.
const consumed = new Map();

const NOTES = {
  sending: "Sending",
  queued: "Queued",
  late: "Sent, but not in the conversation yet",
  unsure: "This may already be sent. Check the terminal before you send it again.",
};

export const waiting = (key) => lists.get(key) || [];

export function noteOf(message) {
  if (message.state === "failed") return t("Not sent. {reason}", { reason: message.reason });
  const note = NOTES[message.state];
  return note ? t(note) : "";
}

const newId = () => `out-${crypto.getRandomValues(new Uint32Array(1))[0]}`;

/** `message` holds the text, what the bubble shows, the images and the attached items. */
export function post(key, message) {
  const entry = { ...message, id: newId(), state: "sending", reason: "", ts: new Date().toISOString() };
  lists.set(key, [...waiting(key), entry]);
  return entry;
}

/** A message that an earlier page sent. If that page closed first, nobody knows what came of it. */
export function restore(key, saved, attached) {
  const images = attached.filter((item) => item.kind === "image").map((item) => item.url);
  const state = saved.state === "failed" ? "failed" : "unsure";
  lists.set(key, [...waiting(key), { ...saved, state, attached, images, id: newId() }]);
}

export function take(key, id) {
  const entry = waiting(key).find((message) => message.id === id);
  const rest = waiting(key).filter((message) => message !== entry);
  if (rest.length) lists.set(key, rest);
  else {
    lists.delete(key);
    consumed.delete(key);
  }
  if (entry) clearTimeout(entry.timer);
  return entry;
}

/** The server has the message. `changed` runs when the conversation stays silent about it. */
export function arrived(key, entry, queued, changed) {
  if (!waiting(key).includes(entry)) return;
  entry.state = queued ? "queued" : "sent";
  if (queued) return;
  entry.timer = setTimeout(() => {
    // The conversation may never show a command, so there is nothing to wait for.
    if (/^[/!]/.test(entry.text)) take(key, entry.id);
    else entry.state = "late";
    changed();
  }, WAITS_FOR);
}

/** The server takes out marks that turn the text, Claude Code each character that nobody sees,
 *  and Pi writes a tab as four spaces. So only the words of a message count. */
const words = (text) => String(text || "").replace(/\p{Default_Ignorable_Code_Point}/gu, "").replace(/\s+/g, " ").trim();

/** A shell command (`!ls`) shows without its mark. */
const typed = ({ kind, text }) => words(kind === "shell" ? `!${text}` : text);

/** Pi takes a picture only as a file, so the conversation has nothing but its mark. */
const pictures = ({ images, text }) => images?.length || String(text || "").split(/\[Image #\d+\]/).length - 1;

// Terminal transcripts usually have no request id. Compare the complete
// ordered paste and caption. A picture count alone cannot identify a send.
function echoes(entry, message) {
  if (message.requestId != null) return message.requestId === entry.requestId;
  if (entry.state === "sending") return false;
  if (entry.command && !message.images?.length) {
    const command = words(entry.text).replace(/^!\s*/, "");
    if (message.kind === "shell") return typed(message).replace(/^!\s*/, "") === command;
    // Codex wraps the command and its result in one user message.
    if (words(message.text).includes(words(`<command> ${entry.text.replace(/^!\s+/, "")} </command>`))) {
      return true;
    }
  }
  if (!entry.attached.length) return !message.images?.length && typed(message) === words(entry.text);
  if (pictures(message) !== entry.images.length) return false;
  if (entry.images.length && entry.state === "unsure") return false;
  const pastes = entry.attached.filter((part) => part.kind === "paste").map((part) => part.text);
  const text = entry.images.length ? typed(message).replace(/\[Image #\d+\]/g, " ") : typed(message);
  return words(text) === words([...pastes, entry.text].join("\n"));
}

/** Takes out each message that the conversation now shows, and gives them back. */
export function settle(key, messages) {
  const used = consumed.get(key) || new Set();
  // nextSeq is the last visible sequence. The row at that position predates this send.
  const shows = (entry) => messages.find((message) => {
    if (message.role !== "user" || ["compact", "interrupted"].includes(message.kind) || message.from || !Number.isSafeInteger(message.seq)
        || message.seq <= entry.after || used.has(message.seq)) return false;
    return echoes(entry, message);
  });
  const settled = [];
  for (const entry of waiting(key)) {
    const match = entry.state !== "failed" && shows(entry);
    if (!match) continue;
    used.add(match.seq);
    settled.push(take(key, entry.id));
  }
  if (used.size && lists.has(key)) consumed.set(key, used);
  return settled;
}

/** The conversation started over, so its old positions mean nothing. */
export function restart(key) {
  consumed.delete(key);
  for (const entry of waiting(key)) entry.after = 0;
}
