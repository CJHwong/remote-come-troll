// The border between the conversation and the side panel when both are on screen at once.
// A person drags it, or moves it with the arrow keys. The style sheet keeps the width inside
// the window, so a width from a larger screen stays saved and still fits here.
export const largeScreen = matchMedia("(min-width: 1800px)");

const WIDTH_KEY = "rct.panel.width";
const SPLIT_KEY = "rct.panel.splitWidth";
const LEAST = 640;
const SPLIT_LEAST = 260;
const STEP = 40;

/** `api` holds app, panel, grip, storage and holdPlace. */
export function panelBorder({ app, panel, grip, storage, holdPlace }) {
  const split = () => app.classList.contains("panel-split");
  const least = () => (split() ? SPLIT_LEAST : LEAST);
  const key = () => (split() ? SPLIT_KEY : WIDTH_KEY);
  const width = () => Math.round(panel.getBoundingClientRect().width);
  const most = () =>
    split()
      ? Math.max(SPLIT_LEAST, Math.round(app.getBoundingClientRect().width) - SPLIT_LEAST)
      : Math.max(LEAST, Math.round(app.querySelector(".main").getBoundingClientRect().width) + width() - LEAST);

  function describe() {
    grip.setAttribute("aria-valuemin", least());
    grip.setAttribute("aria-valuemax", most());
    grip.setAttribute("aria-valuenow", width());
  }

  function resize(wanted) {
    const next = Math.min(most(), Math.max(least(), Math.round(wanted)));
    holdPlace(() => app.style.setProperty("--tools", `${next}px`));
    describe();
  }

  const save = () => storage.set(key(), String(width()));

  function reset() {
    holdPlace(() => app.style.removeProperty("--tools"));
    storage.remove(key());
    describe();
  }

  /** Apply the saved width of the current layout: the conversation or the split view. */
  function apply() {
    app.style.removeProperty("--tools");
    const saved = Number.parseInt(storage.get(key()) || "", 10);
    if (saved >= least()) app.style.setProperty("--tools", `${saved}px`);
  }

  let offset = null;

  function finish() {
    if (offset === null) return;
    offset = null;
    grip.classList.remove("dragging");
    save();
  }

  grip.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    // The capture also keeps the pointer when it crosses a page preview.
    grip.setPointerCapture(event.pointerId);
    offset = event.clientX - panel.getBoundingClientRect().left;
    grip.classList.add("dragging");
  });
  grip.addEventListener("pointermove", (event) => {
    if (offset !== null) resize(panel.getBoundingClientRect().right - event.clientX + offset);
  });
  grip.addEventListener("lostpointercapture", finish);
  grip.addEventListener("dblclick", reset);
  grip.addEventListener("focus", describe);
  grip.addEventListener("keydown", (event) => {
    const wanted = { ArrowLeft: width() + STEP, ArrowRight: width() - STEP, Home: least(), End: most() }[event.key];
    if (wanted === undefined) return;
    event.preventDefault();
    resize(wanted);
    save();
  });

  apply();
  describe();
  return { sync: () => { apply(); describe(); } };
}
