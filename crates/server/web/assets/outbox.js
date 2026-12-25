// The messages that this page sent and the conversation does not show yet, for each session.
// A message says how far it got, right below its own text.
const WAITS_FOR = 45000;
const lists = new Map();

const NOTES = {
  sending: "Sending",
  sent: "Sent",
  queued: "Queued",
  late: "Sent, but not in the conversation yet",
  unsure: "This may already be sent. Check the terminal before you send it again.",
};

export const waiting = (key) => lists.get(key) || [];

export function noteOf(message) {
  return message.state === "failed" ? `Not sent. ${message.reason}` : NOTES[message.state];
}

/** `message` holds the text, what the bubble shows, the images and the attached items. */
export function post(key, message) {
  const entry = { ...message, id: `out-${crypto.getRandomValues(new Uint32Array(1))[0]}`, state: "sending", reason: "" };
  lists.set(key, [...waiting(key), entry]);
  return entry;
}

export function take(key, id) {
  const entry = waiting(key).find((message) => message.id === id);
  const rest = waiting(key).filter((message) => message !== entry);
  if (rest.length) lists.set(key, rest);
  else lists.delete(key);
  if (entry) clearTimeout(entry.timer);
  return entry;
}

/** The server has the message. `changed` runs when the conversation stays silent about it. */
export function arrived(key, entry, queued, changed) {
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

/** Takes out each message that the conversation now shows, and gives them back. */
export function settle(key, messages) {
  const used = new Set();
  const shows = (entry) => messages.find((message) => {
    if (message.role !== "user" || message.from || message.seq < entry.after || used.has(message.seq)) return false;
    if (entry.attached.length) return pictures(message) >= entry.images.length;
    return typed(message) === words(entry.text);
  });
  const settled = [];
  for (const entry of waiting(key)) {
    const match = entry.state !== "failed" && shows(entry);
    if (!match) continue;
    used.add(match.seq);
    settled.push(take(key, entry.id));
  }
  return settled;
}

/** The conversation started over, so its old positions mean nothing. */
export function restart(key) {
  for (const entry of waiting(key)) entry.after = 0;
}
