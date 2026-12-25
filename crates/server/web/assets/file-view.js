// Preview and Raw in the file reader. Markdown and SVG are drawn by this page. An HTML
// file is a page from somebody else, so it goes into a sealed frame: the server gives it
// its own origin and rules, and its scripts stay off until the owner turns them on.
const KINDS = { md: "markdown", markdown: "markdown", html: "html", htm: "html", svg: "svg" };
const FIRST = { markdown: "preview", html: "raw", svg: "preview" };

export const fileKind = (path) => KINDS[String(path || "").split(".").pop().toLowerCase()] || null;

/** The path of a link in a file, seen from the folder of that file. */
export const besideFile = (file, path) => (path.startsWith("/") || path.startsWith("~") ? path : file.replace(/[^/]*$/, "") + path);

function svgSource(dataUrl) {
  const bytes = atob(dataUrl.slice(dataUrl.indexOf(",") + 1));
  return new TextDecoder().decode(Uint8Array.from(bytes, (char) => char.charCodeAt(0)));
}

/** `api` holds storage, pageUrl, showRaw, showPicture, markdown, readPicture, linkFiles
    and mayRunScripts. */
export function fileView(api) {
  const $ = (id) => document.querySelector(id);
  const tools = $("#file-tools");
  const [asPage, asText, scripts] = [$("#file-as-page"), $("#file-as-text"), $("#file-scripts")];
  const [raw, picture, prose, holder] = [$("#file-text").parentElement, $("#file-image"), $("#file-prose"), $("#file-frame")];
  let file = null;
  let watcher = null;

  const savedMode = (kind) => {
    const saved = api.storage.get(`rct.file-mode.${kind}`);
    return saved === "preview" || saved === "raw" ? saved : FIRST[kind];
  };

  function drawTools() {
    const preview = file?.mode === "preview";
    tools.hidden = !file?.kind;
    asPage.setAttribute("aria-pressed", String(preview));
    asText.setAttribute("aria-pressed", String(!preview));
    scripts.hidden = !(preview && file.kind === "html" && api.mayRunScripts());
    scripts.setAttribute("aria-pressed", String(Boolean(file?.scripts)));
  }

  // A new frame each time: a frame that loads a second page adds a step to the history,
  // and then the back button of a phone would not close the reader.
  function loadFrame() {
    const frame = document.createElement("iframe");
    frame.title = "Page preview";
    frame.setAttribute("sandbox", file.scripts ? "allow-scripts" : "");
    frame.referrerPolicy = "no-referrer";
    frame.src = api.pageUrl(file.path, file.scripts);
    holder.classList.add("is-loading");
    frame.addEventListener("load", () => {
      if (frame.isConnected) holder.classList.remove("is-loading");
    });
    holder.querySelector("iframe")?.remove();
    holder.append(frame);
  }

  async function loadPicture(place) {
    const opened = file;
    place.disabled = true;
    place.textContent = `Loading ${place.dataset.alt}`;
    try {
      const url = await api.readPicture(place.dataset.path);
      if (opened !== file) return;
      const image = document.createElement("img");
      image.src = url;
      image.alt = place.dataset.alt;
      place.replaceWith(image);
    } catch {
      place.disabled = false;
      place.textContent = `Could not load ${place.dataset.alt}. Tap to try again.`;
    }
  }

  // Each picture is a request of its own, so on a slow line only the ones in view load.
  function placePictures() {
    watcher = new IntersectionObserver((entries) => {
      for (const { isIntersecting, target } of entries) {
        if (!isIntersecting) continue;
        watcher.unobserve(target);
        void loadPicture(target);
      }
    }, { root: prose.parentElement, rootMargin: "300px 0px" });
    for (const link of prose.querySelectorAll(".file-link[data-picture]")) {
      const place = document.createElement("button");
      place.type = "button";
      place.className = "prose-picture";
      place.dataset.path = besideFile(file.path, link.dataset.path);
      place.dataset.alt = link.textContent;
      place.textContent = link.textContent;
      place.addEventListener("click", () => loadPicture(place));
      link.replaceWith(place);
      watcher.observe(place);
    }
  }

  function drawMarkdown() {
    if (file.drawn) return;
    file.drawn = true;
    prose.innerHTML = api.markdown(file.text);
    placePictures();
    api.linkFiles(prose, file.path);
  }

  function draw() {
    const { kind, mode, text } = file;
    const preview = mode === "preview";
    const framed = preview && kind === "html";
    raw.hidden = framed || (preview && text !== null);
    prose.hidden = !(preview && kind === "markdown" && text !== null);
    picture.hidden = !(preview && kind === "svg" && text !== null);
    holder.hidden = !framed;
    drawTools();
    if (framed && !holder.querySelector("iframe")) loadFrame();
    if (text === null) return;
    if (!preview && !file.rawDrawn) {
      file.rawDrawn = true;
      api.showRaw(text, file.path, file.line);
    }
    if (!prose.hidden) drawMarkdown();
    if (!picture.hidden) api.showPicture(file.dataUrl, file.name);
  }

  function choose(mode) {
    if (!file?.kind) return;
    // Preview again loads the page again, such as after the agent changed it.
    if (mode === "preview" && file.mode === mode) holder.querySelector("iframe")?.remove();
    file.mode = mode;
    api.storage.set(`rct.file-mode.${file.kind}`, mode);
    raw.parentElement.scrollTop = 0;
    draw();
  }

  function clear() {
    watcher?.disconnect();
    watcher = null;
    file = null;
    holder.querySelector("iframe")?.remove();
    holder.classList.remove("is-loading");
    prose.replaceChildren();
    holder.hidden = prose.hidden = picture.hidden = true;
    raw.hidden = false;
    drawTools();
  }

  /** Before the answer. A page preview starts now, so a slow line costs one wait, not two. */
  function start(path, line) {
    clear();
    const kind = fileKind(path);
    if (!kind) return;
    // A link to a line needs the lines. It does not change what this kind opens in.
    file = { kind, path, line, text: null, scripts: false, mode: line ? "raw" : savedMode(kind) };
    draw();
  }

  /** The answer of the server. Returns the text of the file, or null for a picture. */
  function show(data) {
    if (!file) return data.kind === "image" ? null : data.text;
    file.path = data.path || file.path;
    file.name = data.relative || data.path;
    file.dataUrl = data.dataUrl;
    file.text = data.kind === "image" ? svgSource(data.dataUrl) : data.text || "";
    draw();
    return file.text;
  }

  asPage.addEventListener("click", () => choose("preview"));
  asText.addEventListener("click", () => choose("raw"));
  scripts.addEventListener("click", () => {
    file.scripts = !file.scripts;
    loadFrame();
    drawTools();
  });
  return { start, show, clear, handles: () => Boolean(file) };
}
