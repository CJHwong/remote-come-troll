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
    window.fixtureRows = rows;
    window.eventSources = [];
    window.EventSource = class extends EventTarget {
      constructor(url) {
        super();
        const params = new URL(url, location.href).searchParams;
        const id = params.get("session");
        const host = params.get("host") || "";
        this.target = { id, host };
        window.eventSources.push(this);
        const selected = rows.find(s => s.id === id && (s.host || "") === host) || null;
        queueMicrotask(() => {
          if (this.closed) return;
          const data = {
            sessions: rows, remoteLoading: [], remoteErrors: {},
            selected: selected ? { ...selected, nextSeq: 1, reset: true, messages: [
              { role: "assistant", seq: 1, text: "Transcript of " + selected.title + (window.badgeFile ? ". Wrote `" + window.badgeFile + "`." : ""), kind: "text" },
            ] } : null,
          };
          this.dispatchEvent(new MessageEvent("state", { data: JSON.stringify(data) }));
        });
      }
      close() { this.closed = true; }
    };
  });
  // The badge check asks for the files a session has that the prefetch did not check.
  // The request for held.md waits until the end, so the Local badge check stays in flight.
  let phase = "setup";
  const requests = [];
  let releaseHeld = () => {};
  const heldRequest = new Promise(resolve => { releaseHeld = resolve; });
  await tab.route("**/files/exist", async route => {
    if (phase !== "badge") return route.fulfill({ json: { files: {} } });
    const body = route.request().postDataJSON();
    const host = body.host || "";
    requests.push({ host, paths: body.paths });
    if (body.paths.includes("held.md")) await heldRequest;
    return route.fulfill({ json: { files: Object.fromEntries(body.paths.map(path => [path, true])) } });
  });
  const check = (ok, reason) => { if (!ok) throw new Error(reason); };
  const rowNamed = title => tab.locator(".thread", { hasText: title });
  // Sends one assistant message with a file name to the stream of one host.
  const pushFile = (host, file, seq, nextSeq) => tab.evaluate(([host, file, seq, nextSeq]) => {
    const source = window.eventSources.filter(s => !s.closed && s.target.host === host).pop();
    const row = window.fixtureRows.find(r => r.id === "dup" && r.host === host);
    const selected = {
      ...row, nextSeq, reset: false,
      messages: [{ role: "assistant", seq, text: "Wrote `" + file + "`.", kind: "text" }],
    };
    source.dispatchEvent(new MessageEvent("state", { data: JSON.stringify({
      sessions: window.fixtureRows, remoteLoading: [], remoteErrors: {}, selected,
    }) }));
  }, [host, file, seq, nextSeq]);
  const waitUntil = async (test, reason) => {
    const end = Date.now() + 3000;
    while (!test()) {
      if (Date.now() > end) throw new Error(reason);
      await new Promise(resolve => setTimeout(resolve, 50));
    }
  };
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

    // A live update adds a file that the prefetch did not check. Its badge check
    // stays in flight. Then the Office session gets a new file, and that check must run.
    phase = "badge";
    await tab.evaluate(() => { window.badgeFile = "badge.md"; });
    await rowNamed("Local copy").click();
    await tab.waitForFunction(() => document.querySelector("#title")?.textContent === "Local copy");
    await pushFile("Local", "held.md", 2, 3);
    await waitUntil(() => requests.some(request => request.paths.includes("held.md")),
      "The Local badge check for held.md never started");
    await rowNamed("Office copy").click();
    await tab.waitForFunction(() => document.querySelector("#title")?.textContent === "Office copy");
    await pushFile("office", "late.md", 2, 3);
    await waitUntil(() => requests.some(request => request.host === "office" && request.paths.includes("late.md")),
      `The Office badge check waited on the Local check: ${JSON.stringify(requests)}`);
    check(errors.length === 0, errors.join("\n"));
  } finally {
    releaseHeld();
    await context.close();
  }
  return "Same session id on two hosts: highlight, header and drafts follow the host";
}
