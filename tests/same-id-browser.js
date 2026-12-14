// Open the fixture server in Playwright before running this script.
// Two machines report one session id. Every check follows the host, so the
// console must not mix the two sessions. All sessions are fixtures.
async (page) => {
  const context = await page.context().browser().newContext({
    viewport: { width: 1220, height: 820 },
  });
  const tab = await context.newPage();
  tab.setDefaultTimeout(4000);
  const errors = [];
  tab.on("pageerror", error => errors.push(String(error)));
  await tab.route("**/api/**", route => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/auth" || path === "/api/session") return route.continue();
    return route.abort();
  });
  await tab.addInitScript(() => {
    const rows = [
      { id: "dup", host: "Local", title: "Local copy", runtime: "codex", status: "idle" },
      { id: "dup", host: "office", title: "Office copy", runtime: "claude", status: "busy" },
    ];
    window.EventSource = class extends EventTarget {
      constructor(url) {
        super();
        const params = new URL(url, location.href).searchParams;
        const id = params.get("session");
        const host = params.get("host") || "";
        const selected = rows.find(s => s.id === id && (s.host || "") === host) || null;
        queueMicrotask(() => {
          if (this.closed) return;
          const data = {
            sessions: rows, remoteLoading: [], remoteErrors: {},
            selected: selected ? { ...selected, nextSeq: 1, reset: true, messages: [
              { role: "assistant", seq: 1, text: `Transcript of ${selected.title}`, kind: "text" },
            ] } : null,
          };
          this.dispatchEvent(new MessageEvent("state", { data: JSON.stringify(data) }));
        });
      }
      close() { this.closed = true; }
    };
  });
  const check = (ok, reason) => { if (!ok) throw new Error(reason); };
  const rowNamed = title => tab.locator(".thread", { hasText: title });
  try {
    await tab.goto("ORIGIN/#token=TOKEN");
    await tab.locator(".thread").first().waitFor();
    await rowNamed("Office copy").click();
    await tab.waitForFunction(() => document.querySelector("#title")?.textContent === "Office copy");

    const current = await tab.locator('.thread[aria-current="true"]').allInnerTexts();
    check(current.length === 1 && current[0].includes("Office copy"), `Highlight on ${JSON.stringify(current)}`);
    check(await tab.locator("#title").textContent() === "Office copy", "Header shows the other host's title");

    await tab.locator("#composer").fill("office draft");
    await rowNamed("Local copy").click();
    await tab.waitForFunction(() => document.querySelector("#title")?.textContent === "Local copy");
    check(await tab.locator("#composer").inputValue() === "", "Office draft shown on the Local session");
    await tab.locator("#composer").fill("local draft");
    await rowNamed("Office copy").click();
    await tab.waitForFunction(() => document.querySelector("#title")?.textContent === "Office copy");
    check(await tab.locator("#composer").inputValue() === "office draft", "Office draft lost on return");
    check(errors.length === 0, errors.join("\n"));
  } finally {
    await context.close();
  }
  return "Same session id on two hosts: highlight, header and drafts follow the host";
}
