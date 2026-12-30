// One small note at the top of the conversation says that the connection is lost. Short
// gaps are normal on a phone, so it waits before it says so.
import { t } from "./i18n.js";
const QUIET_FOR = 2000;
const BACK_FOR = 1600;
const lost = new Set();
let timer = 0;

function show(note, state) {
  note.textContent = { lost: t("Reconnecting"), back: t("Back online") }[state] || note.textContent;
  note.dataset.state = state;
}

/** `reason` names what is lost, because the server and the sign-in can fail apart. */
export function connection(note, reason, isLost) {
  const before = lost.size > 0;
  lost[isLost ? "add" : "delete"](reason);
  const now = lost.size > 0;
  if (before === now) return;
  clearTimeout(timer);
  const shown = note.dataset.state === "lost";
  if (now) {
    timer = setTimeout(() => show(note, "lost"), QUIET_FOR);
  } else if (shown) {
    show(note, "back");
    timer = setTimeout(() => show(note, ""), BACK_FOR);
  }
}

// The note is already on the page. Draw its words again after a language change.
document.addEventListener("rc-language", () => {
  for (const note of document.querySelectorAll("#connection")) {
    if (note.dataset.state === "lost") note.textContent = t("Reconnecting");
    else if (note.dataset.state === "back") note.textContent = t("Back online");
  }
});
