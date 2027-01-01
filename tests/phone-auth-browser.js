// Drive the phone view of the console across a lost session. The probe sets PHASE and
// TOKEN, restarts the real server between phases, and runs this script in one browser
// session. PhoneBridge stands in for the Android JavaScript channel and records messages.
async (page) => {
  const phase = PHASE;
  const token = TOKEN;
  const messages = () => page.evaluate(() => window.__phoneMessages.map((text) => JSON.parse(text)));
  const waitForMessage = async (type) => {
    await page.waitForFunction(
      (wanted) => window.__phoneMessages.some((text) => JSON.parse(text).type === wanted),
      type,
      { timeout: 30000 },
    );
    return (await messages()).filter((message) => message.type === type);
  };

  if (phase === "open") {
    await page.addInitScript(() => {
      window.__phoneMessages = [];
      window.PhoneBridge = { postMessage: (text) => window.__phoneMessages.push(text) };
    });
    await page.goto(`ORIGIN/?view=phone#token=${token}`);
    await page.getByText("Server connected").waitFor({ timeout: 15000 });
    if (page.url().includes("token")) throw new Error(`the token stayed in the URL: ${page.url()}`);
    await page.evaluate(() => {
      const composer = document.getElementById("composer");
      composer.value = "draft that must survive";
      composer.dataset.probe = "same-node";
    });
    return "The phone view signed in with the device token and holds a draft.";
  }

  if (phase === "expired") {
    const expired = await waitForMessage("auth-expired");
    if (expired.length !== 1) throw new Error(`auth-expired posted ${expired.length} times`);
    await page.locator('#connection[data-state="lost"]').waitFor({ timeout: 5000 });
    const kept = await page.evaluate(() => {
      const composer = document.getElementById("composer");
      return composer && composer.dataset.probe === "same-node" ? composer.value : null;
    });
    if (kept !== "draft that must survive") throw new Error(`the DOM or draft was lost: ${kept}`);
    const heading = await page.getByRole("heading", { name: "Open the panel from the app" }).count();
    if (heading) throw new Error("the phone view replaced the page");
    const stream = page.waitForResponse(
      (response) => response.url().includes("/api/events") && response.status() === 200,
      { timeout: 15000 },
    );
    const renewed = await page.evaluate((value) => window.rcTrollAuthenticate(value), token);
    if (renewed !== true) throw new Error("rcTrollAuthenticate did not succeed");
    await waitForMessage("auth-ok");
    await stream;
    await page.getByText("Server connected").waitFor({ timeout: 15000 });
    const stored = await page.evaluate(
      (value) => JSON.stringify(localStorage).includes(value) || JSON.stringify(sessionStorage).includes(value),
      token,
    );
    if (stored) throw new Error("the token reached web storage");
    const draft = await page.evaluate(() => document.getElementById("composer").value);
    if (draft !== "draft that must survive") throw new Error(`the draft changed: ${draft}`);
    await page.evaluate(() => {
      window.__phoneMessages.length = 0;
    });
    return "After a server restart the page posted auth-expired once, kept the draft, and resumed the stream after rcTrollAuthenticate.";
  }

  if (phase === "late") {
    // The app can sign in first, while the page still waits for an answer about the old
    // session. That answer must not end the new one.
    let release;
    const signedIn = new Promise((resolve) => { release = resolve; });
    let asked;
    const waiting = new Promise((resolve) => { asked = resolve; });
    await page.evaluate(() => { window.__phoneMessages.length = 0; });
    await page.route("**/api/session", async (route) => {
      // While the server is away, there is no answer to hold.
      const response = await route.fetch().catch(() => null);
      if (!response) return route.abort();
      asked(response.status());
      await signedIn;
      return route.fulfill({ response });
    });
    const status = await waiting;
    if (status !== 401) throw new Error(`the old session got ${status}`);
    const renewed = await page.evaluate((value) => window.rcTrollAuthenticate(value), token);
    if (renewed !== true) throw new Error("rcTrollAuthenticate did not succeed");
    const answered = page.waitForResponse((response) => response.url().endsWith("/api/session"));
    release();
    await answered;
    await page.waitForTimeout(500);
    await page.unroute("**/api/session");
    if ((await messages()).some((message) => message.type === "auth-expired")) {
      throw new Error("a late answer about the old session ended the new one");
    }
    await page.getByText("Server connected").waitFor({ timeout: 15000 });
    await page.evaluate(() => { window.__phoneMessages.length = 0; });
    return "A late 401 of the old session left the new session open.";
  }

  if (phase === "missing") {
    // A reload with no token and a cookie the restarted server forgot: the page
    // has no session at all. That is auth-missing, not a refused token.
    await page.goto("ORIGIN/?view=phone");
    await waitForMessage("auth-missing");
    if ((await messages()).some((message) => message.type === "auth-failed")) {
      throw new Error("a page without a session reported auth-failed");
    }
    const heading = await page.getByRole("heading", { name: "Open the panel from the app" }).count();
    if (heading) throw new Error("the phone view replaced the page at boot");
    const reloaded = page.waitForEvent("load", { timeout: 15000 });
    await page.evaluate((value) => window.rcTrollAuthenticate(value), token);
    await reloaded;
    await page.getByText("Server connected").waitFor({ timeout: 15000 });
    if (page.url().includes("token")) throw new Error(`the token entered the URL: ${page.url()}`);
    await page.evaluate(() => {
      const composer = document.getElementById("composer");
      composer.value = "draft that must survive";
      composer.dataset.probe = "same-node";
    });
    return "A page that booted with no session posted auth-missing, and renewal reloaded it into a working console.";
  }

  await waitForMessage("auth-expired");
  const renewed = await page.evaluate((value) => window.rcTrollAuthenticate(value), token);
  if (renewed !== false) throw new Error("a revoked token renewed the session");
  const failed = await waitForMessage("auth-failed");
  if (failed[0].status !== 401) throw new Error(`auth-failed carried ${JSON.stringify(failed[0])}`);
  const draft = await page.evaluate(() => document.getElementById("composer")?.value);
  if (draft !== "draft that must survive") throw new Error(`the failed renewal lost the draft: ${draft}`);
  return "A removed device token posted auth-failed with status 401 and the page kept its DOM.";
}
