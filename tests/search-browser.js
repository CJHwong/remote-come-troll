// Search in a conversation, in Playwright. search-probe.py fills ORIGIN, TOKEN and DECISION.
async (page) => {
  const expect = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const PHONE = { width: 390, height: 844 };
  const DESKTOP = { width: 1280, height: 800 };
  const browser = page.context().browser();

  async function open(viewport, touch, before = null, language = "en") {
    const context = await browser.newContext({ viewport, hasTouch: touch, isMobile: touch, locale: language });
    const tab = await context.newPage();
    tab.setDefaultTimeout(8000);
    tab.setDefaultNavigationTimeout(30000);
    const errors = [];
    tab.on("pageerror", (error) => errors.push(String(error)));
    tab.on("dialog", (dialog) => { errors.push("A snippet ran as HTML."); void dialog.dismiss(); });
    if (before) await before(tab);
    await tab.goto("ORIGIN/#token=TOKEN");
    await tab.locator('.thread[data-session="long"]').waitFor({ state: "attached" });
    // The page picks a session by itself, and then a phone closes the list.
    await tab.locator('.thread[aria-current="true"]').waitFor({ state: "attached" });
    await tab.waitForTimeout(400);
    await choose(tab, "long");
    await tab.locator(".chat .turn").first().waitFor();
    return { tab, close: () => context.close().then(() => expect(!errors.length, errors.join("\n"))) };
  }
  async function choose(tab, id) {
    const button = tab.locator("#menu-btn");
    if ((await button.getAttribute("aria-expanded")) === "false") await button.click();
    await tab.locator(`.thread[data-session="${id}"]`).click();
    await tab.locator(".main:not(.is-loading)").waitFor();
    await tab.waitForTimeout(450);
  }
  const note = (tab) => tab.locator("#chat-search-note");
  const says = (tab, words) => tab.waitForFunction(
    (words) => document.querySelector("#chat-search-note").textContent.includes(words), words,
  ).catch(async () => { throw new Error(`The note says "${await note(tab).textContent()}", not "${words}".`); });
  async function find(tab, words) {
    await tab.locator("#chat-search-text").fill(words);
    await tab.locator("#chat-search-text").press("Enter");
  }
  const numbers = (tab) => tab.locator(".chat .turn.user, .chat .message-text").evaluateAll(
    (nodes) => nodes.map((node) => Number(node.dataset.seq)),
  );

  async function checkJump(viewport, touch) {
    const { tab, close } = await open(viewport, touch);
    const name = `${viewport.width} px:`;
    if (touch) {
      await tab.locator("#tools-toggle").click();
      await tab.locator("#search-item").click();
    } else {
      await tab.keyboard.press("ControlOrMeta+Shift+F");
    }
    expect(await tab.locator("#chat-search-text").evaluate((node) => node === document.activeElement), `${name} the field has no focus`);
    await says(tab, "not the output of tools");
    const width = await tab.evaluate(() => document.documentElement.scrollWidth);
    expect(width <= viewport.width, `${name} the page is ${width} px wide`);
    expect((await tab.locator(".chat").evaluate((chat) => chat.scrollHeight - chat.scrollTop - chat.clientHeight)) < 8, `${name} the bar left the end of the conversation`);

    await find(tab, "nowhere at all");
    await says(tab, "No message has “nowhere at all”.");
    await find(tab, "message NUMBER");
    await says(tab, "The newest 50 of 2999 messages");
    const first = tab.locator(".chat-search-result").first();
    expect((await first.innerText()).includes("number 3000."), `${name} the newest result is not first`);
    expect((await first.locator("mark").textContent()) === "Message number", `${name} the match is not marked`);

    const loaded = await numbers(tab);
    expect(Math.min(...loaded) > DECISION, `${name} the message is already loaded`);
    await find(tab, "保留舊的");
    await says(tab, "1 message");
    const result = tab.locator(".chat-search-result");
    const words = await result.innerText();
    expect(words.includes("Claude") && words.includes("2099"), `${name} the writer or the time is missing: ${words}`);
    expect(words.includes("<img src=x"), `${name} the markup is not shown as text: ${words}`);
    expect((await result.locator("img").count()) === 0, `${name} the snippet became HTML`);
    await result.click();
    const target = tab.locator('.message-text[data-seq="DECISION"]');
    await tab.locator('.message-text.search-hit[data-seq="DECISION"]').waitFor();
    await tab.waitForTimeout(600);
    const box = await target.boundingBox();
    const chat = await tab.locator("#chat").boundingBox();
    expect(box.y >= chat.y && box.y < chat.y + 160, `${name} the message is at ${box.y}, the conversation at ${chat.y}`);
    expect(!(await tab.locator("#chat-search-results").isVisible()), `${name} the results cover the message`);
    await tab.waitForFunction(() => !document.querySelector(".search-hit"));

    const after = await numbers(tab);
    expect(after.length === loaded.length + 61, `${name} the jump loaded ${after.length - loaded.length} messages`);
    expect(after.join() === [...after].sort((a, b) => a - b).join(), `${name} the messages are out of order`);
    expect((await tab.locator(".chat-gap").count()) === 1, `${name} nothing shows the gap`);
    // Playwright would scroll to the button first, and the check is that nothing moves.
    await tab.locator("[data-gap]").evaluate((button) => button.click());
    await tab.waitForFunction((count) => document.querySelectorAll(".chat .turn.user, .chat .message-text").length === count, after.length + 40);
    const filled = await target.boundingBox();
    expect(Math.abs(filled.y - box.y) < 3, `${name} filling the gap moved the page`);

    // Earlier messages still load, from the top of the jump.
    const top = Math.min(...after);
    await tab.locator("#history-btn").click();
    await tab.waitForFunction((seq) => document.querySelector(`.chat [data-seq="${seq}"]`), top - 50);
    expect((await tab.locator(".chat-gap").count()) === 1, `${name} the gap is gone`);

    // A result that the page already has needs no request.
    await tab.route("**/search/around*", (route) => route.abort());
    await find(tab, "number 2990.");
    await says(tab, "1 message");
    await tab.locator(".chat-search-result").click();
    await tab.locator('.search-hit[data-seq="2990"]').waitFor();
    await tab.locator("#chat-search-toggle").click();
    expect(await tab.locator('.chat-search-result[aria-current="true"]').isVisible(), `${name} the results do not open again`);

    // The jump survives a look at another session.
    await choose(tab, "other");
    expect(!(await tab.locator("#chat-search").isVisible()), `${name} the search stays open for another session`);
    await choose(tab, "long");
    expect((await tab.locator(".chat-gap").count()) === 1, `${name} the gap is lost after a switch`);
    await close();
  }

  async function checkStates() {
    let answer = null;
    let arrived = () => {};
    const { tab, close } = await open(DESKTOP, false, (one) => one.route("**/search?*", async (route) => {
      if (!answer) return route.continue();
      arrived();
      return answer(route).catch(() => {});
    }));
    await tab.locator("#search-btn").click();
    answer = (route) => route.fulfill({ status: 502, json: { error: "Could not read the session's transcript." } });
    await find(tab, "table");
    await says(tab, "The search failed. Could not read the session's transcript.");

    // A late answer for a session that you left changes nothing.
    let release = () => {};
    const held = new Promise((done) => { release = done; });
    const asked = new Promise((done) => { arrived = done; });
    answer = (route) => held.then(() => route.fulfill({ json: { total: 1, complete: true, results: [{ seq: 1, role: "user", before: "", match: "late", after: "" }] } }));
    await find(tab, "table");
    await asked;
    await says(tab, "Searching the whole conversation");
    await choose(tab, "other");
    await tab.locator("#search-btn").click();
    release();
    await tab.waitForTimeout(300);
    expect((await tab.locator(".chat-search-result").count()) === 0, "a late answer reached another session");
    await says(tab, "not the output of tools");

    // A newer search wins over an older one.
    answer = null;
    await find(tab, "another");
    await says(tab, "1 message");
    await tab.keyboard.press("Escape");
    expect(!(await tab.locator("#chat-search").isVisible()), "Escape does not close the search");
    expect(await tab.locator("#search-btn").evaluate((node) => node === document.activeElement), "the focus is lost");
    await close();
  }

  async function checkOffline() {
    const { tab, close } = await open(DESKTOP, false, (one) => one.addInitScript(() => {
      const Stream = window.EventSource;
      window.EventSource = class extends Stream {
        constructor(url) {
          super(url.replace("host=office", "host=Local"));
        }
        addEventListener(name, handler, options) {
          if (name !== "state") return super.addEventListener(name, handler, options);
          return super.addEventListener(name, (event) => {
            const data = JSON.parse(event.data);
            // The fixture machine keeps its rows, and its host does not answer.
            for (const row of [...data.sessions, data.selected]) if (row) row.host = "office";
            data.remoteErrors = window.cut ? { office: "timed out" } : {};
            handler(new MessageEvent("state", { data: JSON.stringify(data) }));
          }, options);
        }
      };
    }));
    await tab.evaluate(() => { window.cut = true; });
    await choose(tab, "other");
    await choose(tab, "long");
    await tab.waitForFunction(() => document.querySelector("#host").textContent.includes("offline"));
    await tab.locator("#search-btn").click();
    await says(tab, "office is offline. You can search when it reconnects.");
    await find(tab, "table");
    await says(tab, "office is offline.");
    await close();
  }

  async function checkChinese() {
    const { tab, close } = await open(PHONE, true, null, "zh-TW");
    await tab.locator("#tools-toggle").click();
    await tab.locator("#search-item").click();
    await says(tab, "不包含工具輸出");
    await find(tab, "old TABLE");
    await says(tab, "1 則訊息");
    await close();
  }

  await checkJump(DESKTOP, false);
  await checkJump(PHONE, true);
  await checkStates();
  await checkOffline();
  await checkChinese();
  return "Search checks passed.";
}
