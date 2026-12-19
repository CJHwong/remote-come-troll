// Fenced code blocks in a message get a language label, highlighting and a Copy
// button. Placeholders ORIGIN and TOKEN are filled by terminal-keyboard-probe.py.
// The session and its transcript are fixtures.
async (page) => {
  const expect = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const context = await page.context().browser().newContext({
    viewport: { width: 1220, height: 820 },
  });
  await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: "ORIGIN" });
  const tab = await context.newPage();
  tab.setDefaultTimeout(4000);
  const errors = [];
  tab.on("pageerror", (error) => errors.push(String(error)));
  await tab.route("**/api/**", (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/auth" || path === "/api/session") return route.continue();
    return route.abort();
  });
  await tab.addInitScript(() => {
    const text = [
      "Four blocks follow.",
      "```rust",
      "fn main() {",
      '    println!("hi");',
      "}",
      "```",
      "```",
      "plain <b>not bold</b>",
      "```",
      "```zsh",
      'echo "$HOME"',
      "```",
      '```rust title="lib.rs"',
      "let total = 1;",
      "```",
    ].join("\n");
    const row = { id: "code", host: "Local", title: "Code blocks", runtime: "codex", status: "idle" };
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
    await tab.locator(".thread", { hasText: "Code blocks" }).click();
    await tab.waitForSelector(".code-block .code-copy");
    const blocks = tab.locator(".code-block");
    expect((await blocks.count()) === 4, `expected 4 code blocks, got ${await blocks.count()}`);

    const labels = await tab.locator(".code-block .code-lang").allInnerTexts();
    expect(JSON.stringify(labels) === JSON.stringify(["rust", "text", "zsh", "rust"]), `labels: ${labels}`);

    const rust = blocks.nth(0).locator("code");
    expect((await rust.locator(".hljs-keyword").count()) > 0, "the rust block is not highlighted");
    const plain = blocks.nth(1).locator("code");
    expect((await plain.locator("span").count()) === 0, "the untagged block was highlighted");
    expect((await plain.innerText()) === "plain <b>not bold</b>", "the untagged block lost its text");
    expect((await blocks.nth(2).locator("code span[class^='hljs-']").count()) > 0, "zsh did not highlight as bash");
    const titled = await blocks.nth(3).locator("code").innerText();
    expect(titled === "let total = 1;", `a fence with a title rendered as: ${titled}`);

    const copy = blocks.nth(0).locator(".code-copy");
    await copy.click();
    const copied = await tab.evaluate(() => navigator.clipboard.readText());
    expect(copied === 'fn main() {\n    println!("hi");\n}', `copied: ${JSON.stringify(copied)}`);
    expect((await copy.innerText()) === "Copied", "the button did not confirm the copy");
    await tab.waitForFunction(
      () => document.querySelector(".code-block .code-copy")?.textContent === "Copy",
      null,
      { timeout: 4000 },
    );

    // A phone has no hover, so the button must show without one.
    await tab.setViewportSize({ width: 390, height: 800 });
    const opacity = await copy.evaluate((node) => getComputedStyle(node).opacity);
    expect((await copy.isVisible()) && opacity === "1", `the phone Copy button is hidden (opacity ${opacity})`);
    expect(!errors.length, errors.join("\n"));
    return "Code block checks passed.";
  } finally {
    await context.close();
  }
}
