// An inline `! command` in an assistant message is a button. It asks for
// confirmation, then sends the exact command through the messages API.
// Placeholders ORIGIN and TOKEN are filled by terminal-keyboard-probe.py.
async (page) => {
  const expect = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const browser = page.context().browser();
  const text = [
    "Run `! echo ok` now.",
    "",
    "- After the hug: `! afplay public/audio/voice_warm_end_spared.mp3`",
    "",
    "Plain `!important` stays plain.",
    "",
    "```sh",
    "! echo fenced",
    "```",
  ].join("\n");
  const row = { id: "code", host: "Local", paneId: "pane-1", title: "Run commands", runtime: "codex", status: "idle" };

  async function open(viewport, mobile, suffix = "") {
    const context = await browser.newContext({
      viewport,
      screen: viewport,
      hasTouch: mobile,
      isMobile: mobile,
      colorScheme: "light",
    });
    const tab = await context.newPage();
    tab.setDefaultTimeout(8000);
    tab.setDefaultNavigationTimeout(30000);
    const errors = [];
    tab.on("pageerror", (error) => errors.push(String(error)));
    const sent = [];
    await tab.route("**/api/**", async (route) => {
      const path = new URL(route.request().url()).pathname;
      if (path === "/api/auth" || path === "/api/session") return route.continue();
      if (path === "/api/sessions/code/messages") {
        sent.push(route.request().postDataJSON());
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true }) });
      }
      return route.abort();
    });
    await tab.addInitScript(({ fixtureText, fixtureRow }) => {
      window.EventSource = class extends EventTarget {
        constructor() {
          super();
          queueMicrotask(() => {
            if (this.closed) return;
            const data = {
              sessions: [fixtureRow], remoteLoading: [], remoteErrors: {},
              selected: { ...fixtureRow, nextSeq: 2, reset: true, messages: [
                { role: "assistant", seq: 1, kind: "text", text: fixtureText },
              ] },
            };
            this.dispatchEvent(new MessageEvent("state", { data: JSON.stringify(data) }));
          });
        }
        close() { this.closed = true; }
      };
    }, { fixtureText: text, fixtureRow: row });
    await tab.goto("ORIGIN" + suffix + "#token=TOKEN");
    await tab.locator(".thread", { hasText: "Run commands" }).waitFor({ state: "attached" });
    if (mobile && !(await tab.locator(".app.menu-open").count())) {
      await tab.locator("#menu-btn").click();
      await tab.waitForTimeout(350);
    }
    await tab.locator(".thread", { hasText: "Run commands" }).click();
    await tab.waitForSelector(".run-command");
    await tab.waitForTimeout(250);
    return { context, tab, errors, sent };
  }

  async function metrics(tab) {
    return tab.evaluate(() => {
      const box = (selector) => document.querySelector(selector).getBoundingClientRect();
      const dialog = box("#run-dialog");
      const footer = box("#run-dialog .dialog-foot");
      const command = document.querySelector("#run-command");
      const style = getComputedStyle(document.querySelector("#run-dialog"));
      return {
        fits: dialog.left >= 0 && dialog.right <= innerWidth && dialog.top >= 0 && dialog.bottom <= innerHeight,
        sheet: dialog.left <= 1 && dialog.right >= innerWidth - 1 && dialog.bottom >= innerHeight - 1 &&
          style.borderTopLeftRadius === "18px" && box("#run-dialog .sheet-grabber").height >= 4,
        footerIn: footer.top >= 0 && footer.bottom <= innerHeight,
        confirmHeight: box("#run-confirm").height,
        cancelHeight: box("#run-cancel").height,
        closeHeight: box("#run-close").height,
        wrapWidth: command.scrollWidth - command.clientWidth,
        commandHeight: command.clientHeight,
      };
    });
  }

  async function closeDialog(tab) {
    await tab.locator("#run-cancel").click();
    await tab.locator("#run-dialog").waitFor({ state: "hidden" });
  }

  const desktop = await open({ width: 1220, height: 820 }, false);
  try {
    const { tab, sent, errors } = desktop;
    const commands = tab.locator(".run-command");
    expect((await commands.count()) === 2, `expected 2 run buttons, got ${await commands.count()}`);
    const shown = await commands.allInnerTexts();
    expect(shown[0].includes("! echo ok") && shown[1].includes("! afplay"), `buttons: ${JSON.stringify(shown)}`);
    expect((await tab.locator(".prose code", { hasText: "!important" }).count()) === 1, "plain code became a button");
    expect((await tab.locator(".prose code", { hasText: "!important" }).evaluate((node) => node.closest(".run-command"))) === null, "plain code sits in a button");
    expect((await tab.locator(".code-block .run-command").count()) === 0, "a fenced command became a button");

    // One press asks first. Escape closes it without a request.
    await commands.nth(0).click();
    await tab.locator("#run-dialog[open]").waitFor();
    expect((await tab.locator("#run-command").innerText()) === "! echo ok", await tab.locator("#run-command").innerText());
    expect(sent.length === 0, `the first press sent ${sent.length} requests`);
    await tab.keyboard.press("Escape");
    await tab.locator("#run-dialog").waitFor({ state: "hidden" });
    expect(sent.length === 0, `Escape sent ${sent.length} requests`);

    // Confirm sends the command once with the session target and a request id.
    await commands.nth(0).click();
    await tab.locator("#run-dialog[open]").waitFor();
    await tab.locator("#run-confirm").click();
    await tab.waitForFunction(() => document.querySelectorAll(".turn.user.pending").length > 0);
    expect(sent.length === 1, `confirm sent ${sent.length} requests`);
    expect(sent[0].text === "! echo ok", JSON.stringify(sent[0]));
    expect(sent[0].expectedHost === "Local" && sent[0].expectedPaneId === "pane-1", JSON.stringify(sent[0]));
    expect(typeof sent[0].requestId === "string" && sent[0].requestId.length > 0, JSON.stringify(sent[0]));
    expect((await tab.locator(".turn.user.pending").innerText()).includes("! echo ok"), "the pending bubble lost the command");
    expect(!errors.length, errors.join("\n"));
  } finally {
    await desktop.context.close();
  }

  const mobile = await open({ width: 390, height: 844 }, true);
  try {
    const { tab, sent, errors } = mobile;
    const commands = tab.locator(".run-command");
    const fits = await tab.evaluate(() => [...document.querySelectorAll(".run-command")].every((node) => {
      const box = node.getBoundingClientRect();
      const chat = document.querySelector("#chat").getBoundingClientRect();
      return box.left >= chat.left - 1 && box.right <= chat.right + 1 && box.height > 0;
    }));
    expect(fits, "a run button overflows the phone screen");

    await commands.nth(0).click();
    await tab.locator("#run-dialog[open]").waitFor();
    await tab.waitForTimeout(250);
    const short = await metrics(tab);
    expect(short.fits && short.sheet && short.footerIn, `the run dialog is not a native sheet: ${JSON.stringify(short)}`);
    expect(
      short.confirmHeight >= 47.9 && short.cancelHeight >= 47.9 && short.closeHeight >= 44,
      `small phone controls: ${JSON.stringify(short)}`,
    );
    await closeDialog(tab);

    await commands.nth(1).click();
    await tab.locator("#run-dialog[open]").waitFor();
    await tab.waitForTimeout(250);
    const long = await metrics(tab);
    expect(long.fits && long.sheet && long.footerIn && long.wrapWidth <= 0, `the long command breaks a phone dialog: ${JSON.stringify(long)}`);
    expect(
      (await tab.locator("#run-command").innerText()) === "! afplay public/audio/voice_warm_end_spared.mp3",
      "the long command text changed in the phone dialog",
    );
    await closeDialog(tab);

    await tab.setViewportSize({ width: 320, height: 568 });
    await tab.waitForTimeout(350);
    await commands.nth(1).click();
    await tab.locator("#run-dialog[open]").waitFor();
    await tab.waitForTimeout(250);
    const narrow = await metrics(tab);
    expect(narrow.fits && narrow.sheet && narrow.footerIn && narrow.wrapWidth <= 0, `the long command breaks a 320 px dialog: ${JSON.stringify(narrow)}`);
    await closeDialog(tab);

    await tab.setViewportSize({ width: 390, height: 420 });
    await tab.waitForTimeout(350);
    await commands.nth(1).click();
    await tab.locator("#run-dialog[open]").waitFor();
    await tab.waitForTimeout(250);
    const low = await metrics(tab);
    expect(low.fits && low.sheet && low.footerIn, `the run dialog does not fit a short viewport: ${JSON.stringify(low)}`);
    await closeDialog(tab);
    expect(sent.length === 0, `Cancelling sent ${sent.length} requests`);
    expect(!errors.length, errors.join("\n"));
  } finally {
    await mobile.context.close();
  }

  const phone = await open({ width: 390, height: 844 }, true, "/?view=phone");
  try {
    const { tab, errors } = phone;
    await tab.locator(".run-command").first().click();
    await tab.locator("#run-dialog[open]").waitFor();
    await tab.waitForTimeout(250);
    const view = await metrics(tab);
    expect(view.fits && view.sheet && view.footerIn && view.confirmHeight >= 47.9 && view.closeHeight >= 44, `the phone view run dialog failed: ${JSON.stringify(view)}`);
    await closeDialog(tab);
    expect(!errors.length, errors.join("\n"));
  } finally {
    await phone.context.close();
  }

  return "Run command checks passed.";
}
