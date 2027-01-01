// Clear unread sessions in Playwright, against the real server and store.
// status-clear-probe.py fills ORIGIN, TOKEN and STEP, and writes the replies between steps.
async (page) => {
  const step = "STEP";
  page.setDefaultTimeout(8000);
  const expect = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const row = (id) => page.locator(`.thread[data-session="${id}"]`);
  const dot = (id, state) => row(id).locator(`.dot.${state}`);
  const selected = () => page.locator('.thread[aria-current="true"]').getAttribute("data-session");

  if (step === "load") {
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto("ORIGIN/#token=TOKEN");
    await dot("first", "attention").waitFor();
    await dot("second", "attention").waitFor();
    await page.locator('.thread[aria-current="true"]').waitFor();
    // The page selected a session on its own. Two stream ticks later both stay unread.
    await page.waitForTimeout(1200);
    expect((await page.locator(".thread .dot.attention").count()) === 2, "loading the page cleared a session");

    const opened = await selected();
    const other = opened === "first" ? "second" : "first";
    // Press beside the 6 px dot, inside its larger target.
    await dot(other, "attention").click({ position: { x: -5, y: 3 }, force: true });
    await dot(other, "ready").waitFor();
    expect((await selected()) === opened, "a dot press opened the session");
    await dot(opened, "attention").waitFor();
    // A click on the session that is already open clears it too.
    await row(opened).locator(".thread-title").click();
    await dot(opened, "ready").waitFor();
  }

  if (step === "later") {
    // The probe wrote a new reply to both sessions.
    await dot("first", "attention").waitFor();
    await dot("second", "attention").waitFor();
    const other = (await selected()) === "first" ? "second" : "first";
    await row(other).locator(".thread-title").click();
    await dot(other, "ready").waitFor();
    expect((await selected()) === other, "a row click did not open the session");
    // A keyboard clears the last one, because Enter opens the row.
    const last = other === "first" ? "second" : "first";
    await row(last).focus();
    await page.keyboard.press("Enter");
    await dot(last, "ready").waitFor();
  }

  if (step === "phone") {
    await page.setViewportSize({ width: 393, height: 659 });
    await page.waitForTimeout(400);
    if (!(await page.locator(".app.menu-open").count())) await page.locator("#menu-btn").click();
    await page.waitForTimeout(400);
    const opened = await selected();
    const other = opened === "first" ? "second" : "first";
    await dot(other, "attention").click();
    await dot(other, "ready").waitFor();
    expect((await selected()) === opened, "a dot press opened the session on a phone");
    // A refused clear says so, and the dot stays red.
    await page.route("**/acknowledge", (route) => route.fulfill({ status: 503, json: { error: "Refused." } }));
    await dot(opened, "attention").click();
    await page.getByText("Could not clear the status. Refused.").waitFor();
    await dot(opened, "attention").waitFor();
    await page.unroute("**/acknowledge");
  }
  if (step === "notification") {
    // A tap can arrive while the page still signs in, before it knows any session.
    const target = (await selected()) === "first" ? "second" : "first";
    const other = target === "first" ? "second" : "first";
    await page.addInitScript((id) => {
      if (sessionStorage.getItem("called")) return;
      let open;
      Object.defineProperty(window, "rcTrollOpen", {
        get: () => open,
        set: (value) => {
          open = value;
          sessionStorage.setItem("called", id);
          open(id, "Local");
        },
      });
    }, target);
    await page.goto("ORIGIN/?view=phone#token=TOKEN");
    await dot(target, "ready").waitFor({ state: "attached" });
    expect((await selected()) === target, "an early tap did not open its session");
    await dot(other, "attention").waitFor({ state: "attached" });

    // Behind other apps the page holds no stream. A tap opens the session and clears it.
    const show = (state) => page.evaluate((value) => {
      Object.defineProperty(document, "visibilityState", { value, configurable: true });
      Object.defineProperty(document, "hidden", { value: value === "hidden", configurable: true });
      document.dispatchEvent(new Event("visibilitychange"));
    }, state);
    await page.waitForTimeout(700);
    const streams = [];
    page.on("request", (request) => { if (request.url().includes("/api/events")) streams.push(request); });
    const closed = page.waitForEvent("requestfailed", (request) => request.url().includes("/api/events"));
    await show("hidden");
    await closed;
    await page.waitForTimeout(1500);
    expect(streams.length === 0, "the hidden page opened a stream");
    await page.evaluate((id) => window.rcTrollOpen(id, "Local"), other);
    await show("visible");
    await dot(other, "ready").waitFor({ state: "attached" });
    expect((await selected()) === other, "a tap did not open its session");
  }
  if (step === "focus") {
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.waitForTimeout(400);
    const opened = await selected();
    await dot(opened, "attention").waitFor();
    await page.evaluate(() => document.activeElement?.blur());
    await page.locator("#composer").click();
    await dot(opened, "ready").waitFor();
    expect((await selected()) === opened, "focusing the message box opened another session");
    // The session that did not get focus stays unread until its row is clicked.
    const other = opened === "first" ? "second" : "first";
    await dot(other, "attention").waitFor();
    await row(other).locator(".thread-title").click();
    await dot(other, "ready").waitFor();
  }
  if (step === "draft") {
    // The phone app gives back a reply that did not arrive. True lets it delete its copy.
    const give = (id, host, text) => page.evaluate((words) => window.rcTrollDraft?.(...words), [id, host, text]);
    const box = page.locator("#composer");
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.waitForTimeout(400);
    const opened = await selected();
    const other = opened === "first" ? "second" : "first";
    const text = 'A "quoted" line\nand </script> 第二行';
    expect((await give("gone", "Local", text)) === false, "an unlisted session took the reply");
    expect((await give(opened, "server", text)) === false, "another host took the reply");
    expect((await give(other, "Local", text)) === true, "a listed session refused the reply");
    expect((await box.inputValue()) === "", "the reply reached the open session");
    await row(other).locator(".thread-title").click();
    await page.waitForFunction((words) => document.querySelector("#composer").value === words, text);
    expect((await give(other, "Local", text)) === true, "a repeat was refused");
    expect((await box.inputValue()) === text, "a repeat doubled the reply");
    await box.fill("");
    await page.locator("#send:disabled").waitFor();
    // Nothing else redraws the box here, so the reply itself must turn Send on.
    const live = await page.evaluate(([id, words]) => {
      window.rcTrollDraft(id, "Local", words);
      return !document.querySelector("#send").disabled;
    }, [other, "late"]);
    expect(live, "the reply cannot be sent");
    await box.fill("my draft");
    expect((await give(other, "Local", "late")) === true, "a session with a draft refused the reply");
    expect((await box.inputValue()) === "my draft\nlate", "the draft and the reply did not join");
    // A full storage cannot keep the reply, so the phone must keep its copy.
    const refused = await page.evaluate((id) => {
      const real = Storage.prototype.setItem;
      Storage.prototype.setItem = () => { throw new DOMException("Full.", "QuotaExceededError"); };
      const answer = window.rcTrollDraft(id, "Local", "no room");
      Storage.prototype.setItem = real;
      return answer;
    }, other);
    expect(refused === false, "the page took a reply that it cannot keep");
    expect((await box.inputValue()) === "my draft\nlate", "a refused reply changed the box");
    await page.reload();
    await page.waitForFunction(() => document.querySelector("#composer").value === "my draft\nlate");
  }
  return `Status clear step ${step} passed.`;
}
