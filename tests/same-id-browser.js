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
      { id: "dup", host: "Local", title: "Local copy", runtime: "codex", status: "idle", paneId: "%1" },
      { id: "dup", host: "office", title: "Office copy", runtime: "claude", status: "busy", paneId: "%2" },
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
              { role: "assistant", seq: 1, text: (selected.host === "Local" ? "red" : "sky") + (window.badgeFile ? ". Wrote `" + window.badgeFile + "`." : ""), kind: "text" },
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

    const transcript = tab.locator("#chat-inner .turn.assistant");
    await transcript.getByText("sky", { exact: true }).waitFor();
    const current = await tab.locator('.thread[aria-current="true"]').allInnerTexts();
    check(current.length === 1 && current[0].includes("Office copy"), `Highlight on ${JSON.stringify(current)}`);
    check(await tab.locator("#title").textContent() === "Office copy", "Header shows the other host's title");

    await tab.locator("#composer").fill("office draft");
    await rowNamed("Local copy").click();
    await tab.waitForFunction(() => document.querySelector("#title")?.textContent === "Local copy");
    await transcript.getByText("red", { exact: true }).waitFor();
    check(await tab.locator("#composer").inputValue() === "", "Office draft shown on the Local session");
    await tab.locator("#composer").fill("local draft");
    await rowNamed("Office copy").click();
    await tab.waitForFunction(() => document.querySelector("#title")?.textContent === "Office copy");
    await transcript.getByText("sky", { exact: true }).waitFor();
    check(!(await transcript.getByText("red", { exact: true }).count()), "Local text stayed in the Office conversation");
    // A reset can reuse the same sequence number, kind and text length.
    await tab.evaluate(() => {
      const source = window.eventSources.findLast(s => !s.closed && s.target.host === "office");
      const row = window.fixtureRows.find(r => r.host === "office");
      const selected = { ...row, reset: true, nextSeq: 1,
        messages: [{ role: "assistant", seq: 1, kind: "text", text: "sun" }] };
      source.dispatchEvent(new MessageEvent("state", { data: JSON.stringify({
        sessions: window.fixtureRows, remoteLoading: [], remoteErrors: {}, selected,
      }) }));
    });
    await transcript.getByText("sun", { exact: true }).waitFor();
    check(await tab.locator("#composer").inputValue() === "office draft", "Office draft lost on return");

    await tab.reload();
    await tab.locator(".thread").first().waitFor();
    await tab.waitForFunction(() => document.querySelector("#title")?.textContent === "Office copy");
    await tab.waitForFunction(() => document.querySelector("#composer")?.value === "office draft");
    await rowNamed("Local copy").click();
    await tab.waitForFunction(() => document.querySelector("#title")?.textContent === "Local copy");
    check(await tab.locator("#composer").inputValue() === "local draft", "Local draft lost across reload");
    await rowNamed("Office copy").click();
    await tab.waitForFunction(() => document.querySelector("#title")?.textContent === "Office copy");

    // The transcript reaches the page before its HTTP acknowledgement.
    // Switch hosts while that response is in flight.
    let finishSend;
    const ack = new Promise(resolve => { finishSend = resolve; });
    let sent;
    await tab.route("**/sessions/dup/messages", async route => {
      sent = route.request().postDataJSON();
      await ack;
      await route.fulfill({ json: { ok: true, requestId: sent.requestId } });
    });
    await tab.locator("#send").click();
    await waitUntil(() => Boolean(sent), "No send request");
    check(sent.expectedHost === "office" && sent.requestId, "Send lost its host or request ID");
    const pending = tab.locator(".turn.user.pending");
    await pending.waitFor();
    await tab.evaluate(() => {
      const source = window.eventSources.findLast(s => !s.closed && s.target.host === "office");
      const row = window.fixtureRows.find(r => r.host === "office");
      const selected = { ...row, reset: false, nextSeq: 3,
        messages: [{ role: "user", seq: 2, kind: "text", text: "office draft" }] };
      source.dispatchEvent(new MessageEvent("state", { data: JSON.stringify({
        sessions: window.fixtureRows, remoteLoading: [], remoteErrors: {}, selected,
      }) }));
    });
    await tab.locator(".turn.user:not(.pending)").getByText("office draft").waitFor();
    check(await pending.count() === 1, "An unconfirmed send disappeared");
    await rowNamed("Local copy").click();
    await transcript.getByText("red", { exact: true }).waitFor();
    check(await pending.count() === 0, "Local inherited the pending Office send");
    finishSend();
    await tab.waitForFunction(async () => {
      const app = document.querySelector('script[type="module"][src$="/app.js"]');
      const outbox = await import(new URL("outbox.js", app.src).href);
      return !outbox.waiting("office\ndup").length;
    });
    check(await tab.locator("#composer").inputValue() === "local draft", "Office response changed the Local draft");
    await rowNamed("Office copy").click();
    await transcript.getByText("sky", { exact: true }).waitFor();
    check(await pending.count() === 0, "Office lost its acknowledged echo while Local was open");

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
    // A reset or a different host can reuse the same user sequence. The preview
    // above a long answer must belong to the turn now on the page.
    const preview = async (host, text) => {
      await tab.evaluate(([host, text]) => {
        const source = window.eventSources.findLast(s => !s.closed && s.target.host === host);
        const row = window.fixtureRows.find(r => r.host === host);
        const selected = { ...row, reset: true, nextSeq: 2, messages: [
          { role: "user", seq: 1, kind: "text", text },
          { role: "assistant", seq: 2, kind: "text", text: "A long answer.\n\n".repeat(80) },
        ] };
        source.dispatchEvent(new MessageEvent("state", { data: JSON.stringify({
          sessions: window.fixtureRows, remoteLoading: [], remoteErrors: {}, selected,
        }) }));
      }, [host, text]);
      await tab.locator(".turn.user .user-text").filter({ hasText: text }).waitFor();
      await tab.evaluate(() => {
        const chat = document.querySelector("#chat");
        chat.scrollTop = chat.scrollHeight;
        chat.dispatchEvent(new Event("scroll"));
      });
      await tab.locator("#jump-user").waitFor();
      check(await tab.locator("#jump-user-text").textContent() === text, `Stale jump preview for ${host}: ${text}`);
    };
    await preview("office", "office one");
    await preview("office", "office two");
    await rowNamed("Local copy").click();
    await tab.waitForFunction(() => document.querySelector("#title")?.textContent === "Local copy");
    await preview("Local", "local copy");

    // The terminal follows the host too, in both directions, and so do its keys.
    const keys = [];
    await tab.route("**/sessions/dup/screen?*", route => {
      const query = new URL(route.request().url()).searchParams;
      const host = query.get("host");
      return route.fulfill({ json: { id: "dup", host, paneId: query.get("expectedPaneId"), text: `the ${host} screen`, prompt: "" } });
    });
    await tab.route("**/sessions/dup/keys", route => {
      const body = route.request().postDataJSON();
      keys.push(`${body.expectedHost} ${body.expectedPaneId}`);
      return route.fulfill({ json: { ok: true } });
    });
    for (const [title, host] of [["Local copy", "Local"], ["Office copy", "office"]]) {
      await rowNamed(title).click();
      await tab.waitForFunction(wanted => document.querySelector("#title")?.textContent === wanted, title);
      await tab.locator("#screen-btn").click();
      await tab.locator("#screen-text").filter({ hasText: `the ${host} screen` }).waitFor();
      await tab.locator('#screen-keys [data-key="Escape"]').click();
    }
    await waitUntil(() => keys.length === 2, `The keys did not leave: ${keys}`);
    check(keys.join() === "Local %1,office %2", `The keys went to ${keys}`);
    check(errors.length === 0, errors.join("\n"));
  } finally {
    releaseHeld();
    await context.close();
  }
  return "Same session id on two hosts: transcript, highlight, header and drafts follow the host";
}
