import { t } from "./i18n.js";
import { releasePreview } from "./image-viewer.js";

// Attachments stay in memory with their own session draft until Send.
const maxBytes = 256 * 1024;
const maxEdge = 1280;
const maxImages = 4;
const maxPastes = 4;
const cardChars = 1000;
const cardLines = 10;

function textCard(value) {
  if (!value || value.length < cardLines || !value.trim()) return null;
  const text = value.replace(/\r\n?/g, "\n");
  const lines = 1 + (text.match(/\n/g)?.length || 0);
  if (lines < cardLines && text.length < cardChars) return null;
  const chars = Array.from(text).length;
  return lines >= cardLines || chars >= cardChars ? { text, lines, chars } : null;
}

function encode(canvas, type, quality) {
  return new Promise((resolve, reject) => canvas.toBlob(
    blob => blob ? resolve(blob) : reject(new Error(t("Could not prepare this image."))),
    type, quality,
  ));
}

export async function compactImage(file) {
  if (!/^image\/(png|jpeg|webp|gif|avif|heic|heif|bmp|tiff)$/i.test(file.type)) {
    throw new Error(t("Choose a photo or screenshot."));
  }
  if (file.size > 25 * 1024 * 1024) throw new Error(t("Choose an image under 25 MiB."));
  const url = URL.createObjectURL(file);
  const img = new Image();
  try {
    img.src = url;
    await img.decode().catch(() => { throw new Error(t("Could not read this image. Try PNG or JPEG.")); });
    const w = img.naturalWidth, h = img.naturalHeight;
    if (!w || !h || w * h > 64000000 || Math.max(w, h) > 16384) {
      throw new Error(t("Choose a smaller image."));
    }
    const canvas = document.createElement("canvas");
    let scale = Math.min(1, maxEdge / Math.max(w, h));
    for (const quality of [0.76, 0.68, 0.62, 0.56, 0.5]) {
      canvas.width = Math.max(1, Math.round(w * scale));
      canvas.height = Math.max(1, Math.round(h * scale));
      const context = canvas.getContext("2d");
      if (!context) throw new Error(t("This browser cannot resize images."));
      context.imageSmoothingQuality = "high";
      context.drawImage(img, 0, 0, canvas.width, canvas.height);
      // Prefer lossless output for line art when it costs about the same.
      const png = quality === 0.76 && file.type !== "image/jpeg"
        ? await encode(canvas, "image/png") : null;
      context.globalCompositeOperation = "destination-over";
      context.fillStyle = "white";
      context.fillRect(0, 0, canvas.width, canvas.height);
      const jpeg = await encode(canvas, "image/jpeg", quality);
      const blob = png && png.size <= maxBytes && png.size <= jpeg.size + 4096 ? png : jpeg;
      if (blob.size <= maxBytes) return { blob, width: canvas.width, height: canvas.height };
      scale *= 0.8;
    }
    throw new Error(t("Could not shrink this image to 256 KiB."));
  } finally {
    URL.revokeObjectURL(url);
  }
}

export function attachmentDrafts({ input, session, update, edited, error, formatBytes }) {
  const drafts = new Map();
  const add = document.querySelector("#attach-image");
  const picker = document.querySelector("#image-picker");
  const tray = document.querySelector("#attachments");
  const container = input.closest(".composer");
  const dialog = document.querySelector("#paste-dialog");
  const content = document.querySelector("#paste-content");
  const inline = document.querySelector("#paste-inline");
  const items = () => drafts.get(session()) || [];
  const imageCount = () => items().filter(item => item.kind === "image").length;
  const busy = () => items().some(item => item.kind === "image" && !item.blob);
  let queue = Promise.resolve();
  let reviewing = null;

  function render() {
    const list = items();
    add.disabled = input.disabled || input.readOnly || imageCount() >= maxImages;
    tray.hidden = !list.length;
    // Reuse nodes across status updates so keyboard focus stays on the card.
    if (tray.children.length !== list.length || list.some((item, i) => item.tile !== tray.children[i])) {
      tray.replaceChildren(...list.map(item => item.tile));
    }
    for (const item of list) {
      item.remove.disabled = input.readOnly;
      if (item.review) item.review.disabled = input.readOnly;
    }
    if (reviewing && !list.includes(reviewing)) dialog.close();
    inline.disabled = input.disabled || input.readOnly;
  }

  function discard(id, item) {
    const list = drafts.get(id);
    if (!list?.includes(item)) return;
    list.splice(list.indexOf(item), 1);
    if (!list.length) drafts.delete(id);
    if (item.url) releasePreview(item.url);
  }
  /** Moves the items out of the draft, for a message on its way. */
  function take(id) {
    const list = drafts.get(id) || [];
    drafts.delete(id);
    return list;
  }
  function putBack(id, list) {
    if (list.length) drafts.set(id, [...list, ...(drafts.get(id) || [])]);
  }
  function release(list) {
    for (const item of list) if (item.url) releasePreview(item.url);
  }
  function append(item, label) {
    const id = session();
    const tile = document.createElement("div");
    tile.className = "attachment attachment-" + item.kind;
    const remove = document.createElement("button");
    remove.type = "button";
    remove.className = "attachment-remove";
    remove.textContent = "×";
    remove.setAttribute("aria-label", t("Remove {label}", { label }));
    remove.onclick = () => { discard(id, item); edited(); update(); input.focus(); };
    tile.append(remove);
    Object.assign(item, { tile, remove });
    const list = items();
    list.push(item);
    drafts.set(id, list);
    edited();
    update();
    tray.scrollLeft = tray.scrollWidth;
  }

  function attachPaste({ text, lines, chars }) {
    if (items().length - imageCount() >= maxPastes) {
      error(t("You can attach four text pastes. Remove one or move it into the text field first."));
      return false;
    }
    const info = (lines === 1 ? t("{count} line", { count: lines.toLocaleString() }) : t("{count} lines", { count: lines.toLocaleString() }))
      + " · " + t("{count} characters", { count: chars.toLocaleString() });
    const review = document.querySelector("#paste-card").content.firstElementChild.cloneNode(true);
    const excerpt = text.trim().slice(0, 160).replace(/\s+/g, " ");
    review.querySelector(".paste-excerpt").textContent = excerpt;
    review.querySelector("small").textContent = info;
    const item = { kind: "paste", text, review };
    review.onclick = () => {
      reviewing = item;
      document.querySelector("#paste-info").textContent = info;
      content.textContent = text;
      dialog.showModal();
      content.scrollTop = 0;
    };
    append(item, t("pasted text {excerpt}", { excerpt: excerpt.slice(0, 40) }));
    item.tile.prepend(review);
    return true;
  }

  document.querySelector("#paste-close").onclick = () => dialog.close();
  dialog.addEventListener("keydown", event => event.stopPropagation());
  dialog.addEventListener("close", () => {
    if (!dialog.open) {
      content.textContent = "";
      reviewing = null;
    }
  });
  document.querySelector("#paste-remove").onclick = () => {
    const item = reviewing;
    dialog.close();
    item?.remove.click();
  };
  inline.onclick = () => {
    const item = reviewing;
    if (!items().includes(item) || input.disabled || input.readOnly) return;
    dialog.close();
    // Keep the existing draft even when the user had text selected.
    const pos = input.selectionEnd;
    input.setRangeText(item.text, pos, pos, "end");
    discard(session(), item);
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.focus();
  };

  function attach(files) {
    const id = session();
    if (!id || input.disabled || input.readOnly) return;
    for (const file of files) {
      if (imageCount() >= maxImages) { error(t("You can attach up to four images per message.")); break; }
      const item = { kind: "image" };
      append(item, file.name || t("image"));
      const list = items();
      const label = document.createElement("span");
      label.textContent = t("Preparing");
      const tile = item.tile;
      tile.prepend(label);
      // Decode one full-resolution source at a time on mobile.
      queue = queue.then(async () => {
        if (!list.includes(item)) return;
        try {
          const result = await compactImage(file);
          if (!list.includes(item)) return;
          item.blob = result.blob;
          item.url = URL.createObjectURL(item.blob);
          const preview = new Image();
          preview.alt = file.name || t("Attached image");
          preview.src = item.url;
          const review = document.createElement("button");
          review.type = "button";
          review.className = "image-preview";
          review.setAttribute("aria-haspopup", "dialog");
          label.textContent = formatBytes(item.blob.size);
          preview.dataset.size = label.textContent;
          review.title = result.width + " × " + result.height + " · " + label.textContent;
          review.setAttribute("aria-label", t("Preview {name}, {details}", { name: preview.alt, details: review.title }));
          review.append(preview, label);
          tile.prepend(review);
        } catch (reason) {
          if (list.includes(item) && id === session()) error(reason.message);
          discard(id, item);
        } finally {
          if (id === session()) update();
        }
      });
    }
  }
  add.onclick = () => picker.click();
  picker.onchange = () => {
    attach([...picker.files]);
    picker.value = "";
    input.focus();
  };
  function intercept(event) {
    if (!event.cancelable || event.defaultPrevented || input.disabled || input.readOnly || !session()) return;
    const data = event.clipboardData || event.dataTransfer;
    const files = [...(data?.files || [])].filter(f => f.type.startsWith("image/"));
    if (files.length) {
      event.preventDefault();
      attach(files);
      return;
    }
    const card = textCard(data?.getData("text/plain") || event.data);
    if (!card) return;
    event.preventDefault();
    attachPaste(card);
  }
  input.addEventListener("paste", intercept);

  // Android keyboards can commit the clipboard as one insertText edit, without
  // a paste event. WebView can then emit a separate input for every line.
  const insertion = event => !event.isComposing && ["insertText", "insertFromPaste",
    "insertReplacementText"].includes(event.inputType);
  let before = null;
  input.addEventListener("beforeinput", event => {
    before = null;
    if (!insertion(event) || input.disabled || input.readOnly || !session()) return;
    intercept(event);
    if (!event.defaultPrevented && (!event.cancelable || !event.data)) {
      before = { id: session(), value: input.value, start: input.selectionStart, end: input.selectionEnd };
    }
  });
  input.addEventListener("input", event => {
    const old = before;
    before = null;
    if (!insertion(event) || input.disabled || input.readOnly || !session()) return;
    // Some keyboards disclose the inserted text only after the edit. Only
    // undo a verified insertion, never classify the entire accumulated draft.
    const end = input.selectionEnd;
    const start = old ? old.start : end - (event.data?.length || 0);
    if (start < 0 || start >= end) return;
    const value = input.value;
    if (old) {
      if (old.id !== session() || value.slice(0, start) !== old.value.slice(0, start)
          || value.slice(end) !== old.value.slice(old.end)) return;
    } else if (value.slice(start, end) !== event.data) return;
    const card = textCard(value.slice(start, end));
    if (!card || !attachPaste(card)) return;
    input.setRangeText(old ? old.value.slice(start, old.end) : "", start, end, "select");
  });
  container.addEventListener("dragover", event => {
    if (!event.dataTransfer.types.includes("Files")) return;
    event.preventDefault();
    if (!input.disabled && !input.readOnly) container.classList.add("over");
  });
  container.addEventListener("dragleave", event => {
    if (!container.contains(event.relatedTarget)) container.classList.remove("over");
  });
  container.addEventListener("drop", event => {
    container.classList.remove("over");
    if (!event.dataTransfer.files.length) return;
    event.preventDefault();
    attach([...event.dataTransfer.files]);
    input.focus();
  });
  function body(payload, list) {
    const data = new FormData();
    for (const [name, value] of Object.entries(payload)) {
      if (name === "text") data.append(name, new Blob([value], { type: "text/plain" }), "message.txt");
      else data.append(name, value);
    }
    for (const item of list) {
      if (item.kind === "paste") {
        // FormData expands string newlines to CRLF. A Blob preserves the paste.
        data.append("paste", new Blob([item.text], { type: "text/plain" }), "paste.txt");
      } else {
        data.append("image", item.blob, item.blob.type === "image/png" ? "image.png" : "image.jpg");
      }
    }
    return data;
  }
  return { render, busy, take, putBack, release, body, count: () => items().length };
}
