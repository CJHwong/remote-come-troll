// Browser text composition belongs to the focused textarea. Named keys use tmux spellings.
// The focus of the field is the only switch: with it, each key goes to the terminal.
// The field takes Tab as well, so the page leaves it out of the Tab order (tabindex -1).
// Without that, a walk through the page would send Tab and Shift+Tab to an agent.
const names = {
  Enter: "Enter", Escape: "Escape", Tab: "Tab", Backspace: "BSpace",
  Delete: "DC", Insert: "IC", Home: "Home", End: "End",
  PageUp: "PageUp", PageDown: "PageDown", ArrowLeft: "Left",
  ArrowUp: "Up", ArrowDown: "Down", ArrowRight: "Right",
};

function modified(key, ctrl, alt, shift) {
  if (key === "Tab" && shift && !alt && !ctrl) return "BTab";
  return (ctrl ? "C-" : "") + (alt ? "M-" : "") + (shift ? "S-" : "") + key;
}

function chordKey(value) {
  if (value === " ") return "Space";
  if (value.length !== 1) return "";
  if (/^[a-z0-9]$/i.test(value) || "[]\\^_?@".includes(value)) return value.toLowerCase();
  return "";
}

export function terminalKeyboard({ canWrite, send }) {
  const input = document.querySelector("#terminal-input");
  const control = document.querySelector("#terminal-ctrl");
  const screen = document.querySelector("#screen-text");
  const keys = document.querySelector("#screen-keys");

  let armed = false;
  let ctrl = false;
  let composing = false;
  let commitTimer = null;
  let echo = null;

  function latch(on) {
    ctrl = on;
    control.setAttribute("aria-pressed", String(on));
  }

  function reset() {
    armed = false;
    composing = false;
    clearTimeout(commitTimer);
    echo = null;
    input.value = "";
    latch(false);
  }

  function disarm() {
    reset();
    if (input === document.activeElement) input.blur();
  }

  function arm() {
    if (canWrite()) input.focus({ preventScroll: true });
  }

  function text(value) {
    if (!armed || !value || !canWrite()) return;
    if (ctrl) {
      latch(false);
      const key = chordKey(value);
      if (key) send({ key: modified(key, true, false, false) });
      return;
    }
    send({ kind: "text", text: value });
  }

  function commit(value) {
    clearTimeout(commitTimer);
    echo = value;
    input.value = "";
    if (value) text(value);
  }

  function keydown(event) {
    if (!armed || !canWrite() || event.defaultPrevented || event.isComposing || composing || event.keyCode === 229) return;
    if (event.metaKey || event.getModifierState("AltGraph") || ["Dead", "Process"].includes(event.key)) return;
    // Browsers deliver paste as one clipboard event, possibly containing multiple lines.
    if ((event.ctrlKey && event.key.toLowerCase() === "v" && !event.altKey) ||
        (event.shiftKey && event.key === "Insert")) return;
    const named = Object.hasOwn(names, event.key) ? names[event.key] : /^F([1-9]|1[0-2])$/.test(event.key) ? event.key : "";
    const chord = (event.ctrlKey || event.altKey || ctrl) && chordKey(event.key);
    if (!named && !chord) return;
    event.preventDefault();
    event.stopPropagation();
    echo = null;
    const base = named || chord;
    send({ key: modified(base, event.ctrlKey || ctrl, event.altKey, event.shiftKey) });
    latch(false);
  }

  function paste(event) {
    if (!armed || !canWrite()) return;
    const value = event.clipboardData?.getData("text/plain");
    if (!value) return;
    event.preventDefault();
    echo = null;
    latch(false);
    send({kind: "paste", text: value});
  }

  input.addEventListener("focus", () => {
    if (canWrite()) armed = true;
    else input.blur();
  });
  // Another window also takes the focus. It comes back by itself, so do not call blur here.
  input.addEventListener("blur", reset);
  input.addEventListener("compositionstart", () => {
    composing = true;
    clearTimeout(commitTimer);
    echo = null;
  });
  input.addEventListener("compositionend", event => {
    if (!armed) return;
    composing = false;
    // Commit before any following Enter. Ignore a trailing browser input for the same commit.
    commit(event.data);
    commitTimer = setTimeout(() => { echo = null; }, 0);
  });
  input.addEventListener("beforeinput", event => {
    if (!armed || event.isComposing || composing || !canWrite()) return;
    if (event.inputType === "insertLineBreak" || event.inputType === "insertParagraph" ||
        event.inputType === "deleteContentBackward" || event.inputType === "deleteContentForward") {
      if (!event.cancelable) return;
      event.preventDefault();
      const key = { deleteContentBackward: "BSpace", deleteContentForward: "DC" }[event.inputType] || "Enter";
      send({key: modified(key, ctrl, false, false)});
      latch(false);
    }
  });
  input.addEventListener("input", event => {
    if (!armed || composing || event.isComposing) return;
    const value = input.value;
    input.value = "";
    clearTimeout(commitTimer);
    if (echo && (value === echo || event.data === echo)) {
      echo = null;
      return;
    }
    echo = null;
    if (event.inputType === "deleteContentBackward" || event.inputType === "deleteContentForward") {
      send({key: event.inputType === "deleteContentBackward" ? "BSpace" : "DC"});
    } else if (event.inputType === "insertLineBreak" || event.inputType === "insertParagraph") {
      send({key:"Enter"});
    } else if (event.inputType === "insertFromPaste") {
      if (value) send({kind:"paste",text:value});
    } else {
      text(value);
    }
  });

  input.addEventListener("keydown", keydown);
  input.addEventListener("paste", paste);
  screen.addEventListener("click", event => {
    if (event.detail === 1 && matchMedia("(pointer: fine)").matches && !window.getSelection()?.toString()) arm();
  });
  screen.addEventListener("keydown", event => {
    if (event.key !== "Enter" || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return;
    // This Enter opens the field. It must not reach the terminal.
    event.preventDefault();
    arm();
  });
  // The field keeps the focus, and a phone its keyboard, while you use the buttons.
  for (const type of ["pointerdown", "mousedown"]) keys.addEventListener(type, event => {
    if (armed && event.target.closest("button")) event.preventDefault();
  });
  control.addEventListener("click", () => {
    if (!canWrite()) return;
    if (!armed) arm();
    latch(!ctrl);
  });
  keys.addEventListener("click", event => {
    const key = event.target.closest("[data-key]")?.dataset.key;
    if (!key || !canWrite()) return;
    send({key: modified(key,ctrl,false,false)});
    latch(false);
  });
  return {
    disarm,
    setReady(ready) {
      if (!ready) disarm();
      input.disabled = !ready;
    },
  };
}
