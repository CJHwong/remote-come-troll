// An inline `! command` in an assistant message is a button. It asks for
// confirmation, then sends the exact command through the messages API.
// Placeholders ORIGIN and TOKEN are filled by terminal-keyboard-probe.py.
async (page) => {
  const expect = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const context = await page.context().browser().newContext({
    viewport: { width: 1220, height: 820 },
  });
  const tab = await context.newPage();
  tab.setDefaultTimeout(4000);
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
  await tab.addInitScript(() => {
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
    window.EventSource = class extends EventTarget {
      constructor() {
        super();
        queueMicrotask(() => {
          if (this.closed) return;
          const data = {
            sessions: [row], remoteLoading: [], remoteErrors: {},
            selected: { ...row, nextSeq: 2, reset: true, messages: [
              { role: "assistant", seq: 1, kind: "text", text },
            ] },
          };
          this.dispatchEvent(new MessageEvent("state", { data: JSON.stringify(data) }));
        });
      }
      close() { this.closed = true; }
    };
  });
  try {
    await tab.goto("ORIGIN/#token=TOKEN");
    await tab.locator(".thread", { hasText: "Run commands" }).click();
    await tab.waitForSelector(".run-command");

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

    // The button wraps inside a phone screen and stays tappable.
    await tab.setViewportSize({ width: 390, height: 800 });
    const fits = await tab.evaluate(() => [...document.querySelectorAll(".run-command")].every((node) => {
      const box = node.getBoundingClientRect();
      const chat = document.querySelector("#chat").getBoundingClientRect();
      return box.left >= chat.left - 1 && box.right <= chat.right + 1 && box.height > 0;
    }));
    expect(fits, "a run button overflows the phone screen");
    await commands.nth(1).click();
    await tab.locator("#run-dialog[open]").waitFor();
    expect((await tab.locator("#run-command").innerText()) === "! afplay public/audio/voice_warm_end_spared.mp3", "the dialog did not show the full command");
    await tab.locator("#run-cancel").click();
    await tab.locator("#run-dialog").waitFor({ state: "hidden" });
    expect(sent.length === 1, "Cancel sent a request");
    expect(!errors.length, errors.join("\n"));
    return "Run command checks passed.";
  } finally {
    await context.close();
  }
}
