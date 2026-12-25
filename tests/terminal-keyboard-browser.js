// playwright-cli supplies the page. The Python fixture sets VIEWPORT and ORIGIN.
async (page) => {
  const mobile = VIEWPORT;
  const context = await page.context().browser().newContext({
    viewport: mobile ? { width: 390, height: 844 } : { width: 1280, height: 840 },
    hasTouch: mobile, isMobile: mobile, permissions: ["clipboard-read", "clipboard-write"],
  });
  const tab = await context.newPage();
  const errors = [];
  const auth = (path) => `ORIGIN${path}#token=TOKEN`;
  let writes = 0;
  const isWrite = (request) => request.method() === "POST" && /\/(input|keys)$/.test(request.url());
  tab.on("pageerror", error => errors.push(String(error)));
  tab.on("request", request => { if (isWrite(request)) writes++; });
  const expectWrite = action => Promise.all([
    tab.waitForResponse(r => isWrite(r.request()) && r.ok(), { timeout: 8000 }), action(),
  ]);
  const keyboard = tab.locator("#terminal-input");
  const activate = () => mobile ? keyboard.tap({ timeout: 8000 }) : keyboard.click({ timeout: 8000 });
  const focused = () => document.activeElement === document.querySelector("#terminal-input");

  try {
    // A selection remembered before the console was limited to tmux must
    // fall back to the available pane, including when reopened on a phone.
    await tab.addInitScript(() => localStorage.setItem("rct.selected", "standalone"));
    await tab.goto(auth("/"));
    await tab.locator('[data-session="probe"][aria-current="true"]').waitFor({ state: "attached" });
    await tab.waitForSelector("#composer:enabled");
    if (await tab.locator('[data-session="standalone"]').count()) throw Error("Standalone session visible");
    if (await tab.locator("#tools-toggle").isVisible()) {
      await tab.locator("#tools-toggle").tap();
      await tab.locator('[data-tool="terminal"]').tap();
    } else {
      await tab.locator("#screen-btn").click();
    }
    const wrapControl = tab.locator("#screen-wrap");
    if (!(await wrapControl.isVisible())) throw Error("Terminal toolbar missing");
    const wrapped = await tab.locator("#screen-text").evaluate(el => el.classList.contains("wrap"));
    await wrapControl.click();
    const nowWrapped = await tab.locator("#screen-text").evaluate(el => el.classList.contains("wrap"));
    if (nowWrapped === wrapped) throw Error("Wrap toggle did not change");
    const fontSize = () => tab.locator("#screen-text").evaluate(el => parseFloat(getComputedStyle(el).fontSize));
    const beforeFont = await fontSize();
    await tab.locator("#screen-font-up").click();
    if (!(await fontSize() > beforeFont)) throw Error("Font size did not increase");

    await tab.locator("#terminal-input:enabled").waitFor({ timeout: 8000 });
    if (await tab.evaluate(focused)) throw Error("The terminal took the focus by itself.");
    // Tab must pass the field by, because the field would send it to the agent.
    const quiet = writes;
    await tab.locator("#screen-text").focus();
    await tab.keyboard.press("Tab");
    if (await tab.evaluate(focused)) throw Error("Tab moved into the terminal field.");
    // Enter on the output opens the field, and this Enter is not sent.
    await tab.locator("#screen-text").focus();
    await tab.keyboard.press("Enter");
    await tab.waitForFunction(focused);
    await tab.evaluate(() => document.activeElement.blur());
    await tab.waitForTimeout(150);
    if (writes !== quiet) throw Error("Moving through the page wrote to the terminal.");
    await activate();
    await tab.waitForFunction(focused);
    const rows = await tab.locator("#screen-keys .key:not(.is-empty)").evaluateAll(
      (all) => new Set(all.map((key) => Math.round(key.getBoundingClientRect().top))).size);
    if (rows !== 1) throw Error(`The terminal keys take ${rows} rows.`);
    // The focus ring needs free room on every side of the field.
    const room = await tab.evaluate(() => {
      const box = (selector) => document.querySelector(selector).getBoundingClientRect();
      const [input, view, key] = [box("#terminal-input"), box("#screen-text"), box("#screen-keys")];
      const style = getComputedStyle(document.querySelector("#terminal-input"));
      const ring = parseFloat(style.outlineWidth) + parseFloat(style.outlineOffset);
      return [input.top - view.bottom, key.top - input.bottom, input.left - view.left, view.right - input.right]
        .map((gap) => gap - ring);
    });
    if (room.some((gap) => gap < 6)) throw Error(`The focus ring has too little room: ${room}`);
    const latest = await tab.locator("#screen-latest").evaluate((node) => {
      const style = getComputedStyle(node);
      return [style.backgroundColor, style.color];
    });
    if (/, 0\)|transparent/.test(latest[0])) throw Error(`Jump to latest has no background: ${latest}`);
    await expectWrite(() => tab.keyboard.type(mobile ? "mb" : "pc"));
    await expectWrite(() => tab.keyboard.press("ArrowLeft"));

    const cdp = await context.newCDPSession(tab);
    const preedit = writes;
    for (const text of ["ㄊ", "台灣"]) {
      await cdp.send("Input.imeSetComposition", { text, selectionStart: text.length, selectionEnd: text.length });
    }
    // Keep composition open across the frontend's text batching period.
    await tab.waitForTimeout(120);
    if (writes !== preedit) throw Error("The terminal received uncommitted IME text.");
    await expectWrite(() => cdp.send("Input.insertText", { text: "台灣" }));
    await tab.evaluate(() => navigator.clipboard.writeText("line1\nline2"));
    const mac = await tab.evaluate(() => navigator.platform.includes("Mac"));
    await expectWrite(() => tab.keyboard.press(mac ? "Meta+v" : "Control+v"));
    if (mobile) {
      await tab.locator("#terminal-ctrl").tap();
      await expectWrite(() => tab.keyboard.type("c"));
    } else {
      // A click on a key leaves the focus in the field.
      await tab.locator("#terminal-ctrl").click();
      if (!(await tab.evaluate(focused))) throw Error("The Ctrl key took the focus from the field.");
      await expectWrite(() => tab.keyboard.type("c"));
    }
    await expectWrite(() => tab.keyboard.press("Enter"));

    // X reaches tmux. Withhold its response until Y is queued and the browser is offline.
    let confirmDelivery, releaseReply;
    const delivered = new Promise(resolve => { confirmDelivery = resolve; });
    const reconnect = new Promise(resolve => { releaseReply = resolve; });
    await tab.route("**/sessions/probe/input", async route => {
      const response = await route.fetch();
      if (!response.ok()) throw Error("The server rejected X before the simulated disconnect.");
      confirmDelivery();
      await reconnect;
      await route.abort("failed");
    }, { times: 1 });
    await tab.keyboard.type("X");
    await delivered;
    await tab.keyboard.type("Y");
    await context.setOffline(true);
    releaseReply();
    await tab.waitForFunction(() => document.activeElement !== document.querySelector("#terminal-input"), null, { timeout: 5000 });
    await tab.keyboard.type("Z");
    await context.setOffline(false);
    await tab.locator("#terminal-input:enabled").waitFor({ timeout: 8000 });
    if (await tab.evaluate(focused)) throw Error("Reconnection reactivated terminal input.");
    await activate();
    await expectWrite(() => tab.keyboard.type("R"));
    if (errors.length) throw Error(errors.join("\n"));
  } finally {
    await context.close();
  }
}
