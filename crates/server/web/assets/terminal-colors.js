// Terminal text with its colors, as HTML. The numbers are the "select graphic
// rendition" codes that tmux writes. The 16 named colors follow the page theme, as they
// follow the theme of any terminal. All other colors are fixed, so they stay exact.
const LEVELS = [0, 95, 135, 175, 215, 255];
const FLAGS = {
  1: "ansi-bold", 2: "ansi-dim", 3: "ansi-italic", 4: "ansi-underline", 7: "inverse", 9: "ansi-strike",
};
const OFF = {
  22: ["ansi-bold", "ansi-dim"], 23: ["ansi-italic"], 24: ["ansi-underline"], 27: ["inverse"], 29: ["ansi-strike"],
};
const WIDE = /[\u1100-\u115f\u2e80-\u303e\u3041-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe6f\uff01-\uff60\uffe0-\uffe6]+/g;
const ESCAPES = { "&": "&amp;", "<": "&lt;", ">": "&gt;" };

// A terminal draws a picture over these cells. The page has only the marks, so it leaves room.
const PICTURE = /\u{10eeee}\p{M}*/gu;

/** The text in cells: a character that takes two of them gets the width of two. */
function cellsHtml(text) {
  return text
    .replace(PICTURE, " ")
    .replace(/[&<>]/g, (char) => ESCAPES[char])
    .replace(WIDE, '<span class="wide">$&</span>')
    .replace(/\p{Emoji_Presentation}/gu, '<span class="emoji">$&</span>');
}

const isByte = (value) => Number.isInteger(value) && value >= 0 && value <= 255;
const hex = (...bytes) => bytes.map((byte) => byte.toString(16).padStart(2, "0")).join("");

/** A color of the 256: a named one as its number, any other one as six hex digits. */
function indexed(number) {
  if (!isByte(number)) return "";
  if (number < 16) return String(number);
  if (number >= 232) return hex(...Array(3).fill(8 + (number - 232) * 10));
  const cube = number - 16;
  return hex(LEVELS[Math.floor(cube / 36)], LEVELS[Math.floor(cube / 6) % 6], LEVELS[cube % 6]);
}

/** Reads the color after a 38, 48 or 58, and says how many numbers it took. */
function extended(codes, at) {
  if (codes[at + 1] === 5) return { color: indexed(codes[at + 2]), taken: 2 };
  if (codes[at + 1] !== 2) return { color: "", taken: 0 };
  const bytes = codes.slice(at + 2, at + 5);
  return { color: bytes.length === 3 && bytes.every(isByte) ? hex(...bytes) : "", taken: 4 };
}

// The page forbids style attributes, so each exact color gets one rule on first use.
const sheet = new CSSStyleSheet();
document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
const known = new Set();

function colorClass(kind, color) {
  const name = `ansi-${kind}-${color}`;
  if (color.length === 6 && !known.has(name)) {
    known.add(name);
    sheet.insertRule(`.${name} { ${kind === "fg" ? "color" : "background-color"}: #${color}; }`);
  }
  return name;
}

function classesOf({ fg, bg, flags }) {
  const inverse = flags.has("inverse");
  const [front, back] = inverse ? [bg || "screen", fg || "ink"] : [fg, bg];
  const classes = [...flags].filter((flag) => flag !== "inverse");
  if (front) classes.push(front === "screen" ? "ansi-fg-screen" : colorClass("fg", front));
  if (back) classes.push(back === "ink" ? "ansi-bg-ink" : colorClass("bg", back));
  return classes;
}

function apply(style, codes) {
  for (let at = 0; at < codes.length; at += 1) {
    const code = codes[at];
    if (code === 0) Object.assign(style, { fg: "", bg: "", flags: new Set() });
    else if (FLAGS[code]) style.flags.add(FLAGS[code]);
    else if (OFF[code]) OFF[code].forEach((flag) => style.flags.delete(flag));
    else if (code === 39) style.fg = "";
    else if (code === 49) style.bg = "";
    else if (code >= 30 && code <= 37) style.fg = String(code - 30);
    else if (code >= 40 && code <= 47) style.bg = String(code - 40);
    else if (code >= 90 && code <= 97) style.fg = String(code - 82);
    else if (code >= 100 && code <= 107) style.bg = String(code - 92);
    else if (code === 38 || code === 48 || code === 58) {
      const { color, taken } = extended(codes, at);
      if (code === 38) style.fg = color;
      if (code === 48) style.bg = color;
      // 58 colors an underline. The page draws that in the text color.
      at += taken;
    }
  }
}

export function ansiHtml(text) {
  const parts = String(text ?? "").split(/\x1b\[([0-9;]*)m/);
  const style = { fg: "", bg: "", flags: new Set() };
  let html = "";
  parts.forEach((part, index) => {
    if (index % 2) {
      apply(style, part.split(";").map(Number));
      return;
    }
    const clean = part
      .replace(/\x1b\][^\x07]*(?:\x07|\x1b\\)/g, "")
      .replace(/\x1b[@-_][0-?]*[ -/]*[@-~]/g, "");
    if (!clean) return;
    const classes = classesOf(style);
    html += classes.length ? `<span class="${classes.join(" ")}">${cellsHtml(clean)}</span>` : cellsHtml(clean);
  });
  return html;
}
