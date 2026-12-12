// Images stay in memory with their own session draft until Send.
const maxBytes = 256 * 1024;
const maxEdge = 1280;
const maxCount = 4;

function encode(canvas, type, quality) {
  return new Promise((resolve, reject) => canvas.toBlob(
    blob => blob ? resolve(blob) : reject(new Error("Could not prepare this image.")),
    type, quality,
  ));
}

export async function compactImage(file) {
  if (!/^image\/(png|jpeg|webp|gif|avif|heic|heif|bmp|tiff)$/i.test(file.type)) {
    throw new Error("Choose a photo or screenshot.");
  }
  if (file.size > 25 * 1024 * 1024) throw new Error("Choose an image under 25 MiB.");
  const url = URL.createObjectURL(file);
  const img = new Image();
  try {
    img.src = url;
    await img.decode().catch(() => { throw new Error("Could not read this image. Try PNG or JPEG."); });
    const w = img.naturalWidth, h = img.naturalHeight;
    if (!w || !h || w * h > 64000000 || Math.max(w, h) > 16384) {
      throw new Error("Choose a smaller image.");
    }
    const canvas = document.createElement("canvas");
    let scale = Math.min(1, maxEdge / Math.max(w, h));
    for (const quality of [0.76, 0.68, 0.62, 0.56, 0.5]) {
      canvas.width = Math.max(1, Math.round(w * scale));
      canvas.height = Math.max(1, Math.round(h * scale));
      const context = canvas.getContext("2d");
      if (!context) throw new Error("This browser cannot resize images.");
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
    throw new Error("Could not shrink this image to 256 KiB.");
  } finally {
    URL.revokeObjectURL(url);
  }
}

export function imageDrafts({ input, session, update, error, formatBytes }) {
  const drafts = new Map();
  const add = document.querySelector("#attach-image");
  const picker = document.querySelector("#image-picker");
  const tray = document.querySelector("#attachments");
  const container = input.closest(".composer");
  const items = () => drafts.get(session()) || [];
  const busy = () => items().some(item => !item.blob);
  let queue = Promise.resolve();

  function render() {
    const images = items();
    add.disabled = input.disabled || input.readOnly || images.length >= maxCount;
    tray.hidden = images.length === 0;
    // Reuse nodes across status updates so focus stays on the remove button.
    if (tray.children.length !== images.length || images.some((item, i) => item.tile !== tray.children[i])) {
      tray.replaceChildren(...images.map(item => item.tile));
    }
    for (const item of images) item.remove.disabled = input.readOnly;
  }

  function discard(id, item) {
    const list = drafts.get(id);
    if (!list?.includes(item)) return;
    list.splice(list.indexOf(item), 1);
    if (!list.length) drafts.delete(id);
    if (item.url) URL.revokeObjectURL(item.url);
  }
  function clear(id) {
    for (const item of [...(drafts.get(id) || [])]) discard(id, item);
    update();
  }
  function attach(files) {
    const id = session();
    if (!id || input.disabled || input.readOnly) return;
    for (const file of files) {
      const list = items();
      if (list.length >= maxCount) { error("You can attach up to four images per message."); break; }
      const tile = document.createElement("div");
      tile.className = "attachment";
      const label = document.createElement("span");
      label.textContent = "Preparing…";
      const remove = document.createElement("button");
      remove.type = "button";
      remove.textContent = "×";
      remove.setAttribute("aria-label", "Remove " + (file.name || "image"));
      tile.append(label, remove);
      const item = { tile, remove };
      remove.onclick = () => { discard(id, item); update(); input.focus(); };
      list.push(item);
      drafts.set(id, list);
      update();
      // Decode one full-resolution source at a time on mobile.
      queue = queue.then(async () => {
        if (!list.includes(item)) return;
        try {
          const result = await compactImage(file);
          if (!list.includes(item)) return;
          item.blob = result.blob;
          item.url = URL.createObjectURL(item.blob);
          const preview = new Image();
          preview.alt = file.name || "Attached image";
          preview.src = item.url;
          label.textContent = formatBytes(item.blob.size);
          tile.title = result.width + " × " + result.height + " · " + label.textContent;
          tile.prepend(preview);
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
  input.addEventListener("paste", event => {
    const files = [...(event.clipboardData?.files || [])].filter(f => f.type.startsWith("image/"));
    if (!files.length) return;
    event.preventDefault();
    attach(files);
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
  function body(payload) {
    const data = new FormData();
    for (const [name, value] of Object.entries(payload)) data.append(name, value);
    for (const item of items()) {
      data.append("image", item.blob, item.blob.type === "image/png" ? "image.png" : "image.jpg");
    }
    return data;
  }
  return { render, busy, clear, body, count: () => items().length };
}
