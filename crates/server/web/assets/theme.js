(() => {
  try {
    const stored = localStorage.getItem("rct-theme");
    if (stored === "light" || stored === "dark") document.documentElement.dataset.theme = stored;
  } catch {
    /* private mode */
  }
})();
