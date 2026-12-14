// Open the fixture server in Playwright before running this script.
// Only static assets come from the running server. All sessions are fixtures.
async (page) => {
  // Each fixture context is fresh, so it authenticates with the same owner
  // token before the API routes are blocked.
  const auth = (path) => `ORIGIN${path}#token=TOKEN`;
  for (const mobile of [false, true]) {
    const context = await page.context().browser().newContext({
      viewport: mobile ? { width: 390, height: 844 } : { width: 1220, height: 820 },
      isMobile: mobile, hasTouch: mobile,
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
      let current = [true,false];
      window.EventSource = class extends EventTarget {
        constructor(url) {
          super();
          const id = new URL(url, location.href).searchParams.get("session");
          window.pushStateFixture = (offline, empty = false) => {
            current = [offline, empty];
            const rows = [
              { id: "local", host: "Local", title: "Local project", runtime: "codex", status: "idle" },
              { id: "saved", host: "office", title: "Remote project", runtime: "claude", status: "busy" },
            ].slice(0, empty ? 1 : 2);
            const selected = rows.find(s => s.id === id);
            const data = {
              sessions: rows, remoteLoading: [],
              remoteErrors: offline ? { office: "Connection timed out during banner exchange\r\nConnection to UNKNOWN port 65535 timed out" } : {},
              selected: selected ? { ...selected, nextSeq: 4, reset: true,
                messages: [
                  { role: "assistant", seq: 1, text: "Saved conversation", kind: "text" },
                  { role: "assistant", seq: 2, kind: "tool",
                    tool: { kind: "shell", status: "running", background: true,
                      label: "Shell", summary: "sleep 60", taskId: "task-1" } },
                  { role: "assistant", seq: 3, text: "Edited `crates/server/src/main.rs`.", kind: "text" },
                ] } : null,
            };
            this.dispatchEvent(new MessageEvent("state", { data: JSON.stringify(data) }));
          };
          queueMicrotask(() => { if (!this.closed) window.pushStateFixture(...current); });
        }
        close() { this.closed = true; }
      };
    });
    const check = (ok, reason) => { if (!ok) throw new Error(reason); };
    const visible = selector => tab.locator(selector).waitFor({ timeout: 3500 });
    try {
      await tab.goto(auth("/"));
      await tab.waitForSelector('[data-session="local"][aria-current="true"]', { state: "attached", timeout: 5000 });
      check(await tab.locator("#composer").isEnabled(), "Local composer unavailable");
      if (mobile) {
        await tab.locator("#menu-btn").click();
        await tab.waitForFunction(() => document.querySelector("#sidebar").getBoundingClientRect().left >= 0);
      }
      await visible(".host-offline");
      check(await tab.locator(".thread.cached .dot.working").count() === 0, "Stale work indicator");
      check((await tab.locator("#side-state").textContent()).includes("Server connected"), "Missing server status");
      check(!/banner exchange|65535|UNKNOWN/.test(await tab.locator("#sidebar").innerText()), "Raw SSH leaked");
      const box = await tab.locator(".host-offline").boundingBox();
      check(box && box.x >= 0 && box.x + box.width <= tab.viewportSize().width, "Notice outside sidebar");
      await tab.locator(".host-offline summary").click();
      await visible(".host-offline p");
      await tab.locator('[data-session="saved"]').click();
      await tab.waitForFunction(() => document.querySelector("#host").textContent === "office offline");
      check(await tab.locator("#composer").isDisabled(), "Offline composer enabled");
      check(await tab.locator("#screen-btn").isDisabled(), "Offline terminal enabled");
      check(await tab.locator("#working-indicator").isHidden(), "Offline work indicator visible");
      check((await tab.locator("#chat").innerText()).includes("Saved conversation"), "Lost transcript");
      await tab.evaluate(() => window.pushStateFixture(false));
      await tab.waitForFunction(() => !document.querySelector(".host-offline"));
      check(await tab.locator("#composer").isEnabled(), "Composer did not recover");
      check(await tab.locator("#screen-btn").isEnabled(), "Terminal did not recover");
      await tab.waitForFunction(() => {
        const tasks = document.querySelector("#tasks-badge");
        return !tasks.hidden && tasks.textContent === "1";
      });
      if (mobile) {
        await tab.locator("#tools-toggle").click();
        check((await tab.locator('[data-tool="tasks"]').textContent()).includes("(1)"), "Tasks count missing from the tools menu");
        await tab.locator("#tools-toggle").click();
        // An unfolded phone is wider than 600 px but still uses a coarse
        // pointer, so it gets the tools menu, not the icon row.
        await tab.setViewportSize({ width: 697, height: 837 });
        await tab.waitForFunction(() =>
          getComputedStyle(document.querySelector("#tasks-btn")).display === "none"
          && getComputedStyle(document.querySelector("#tools-toggle")).display !== "none");
        await tab.locator("#tools-toggle").click();
        check((await tab.locator('[data-tool="tasks"]').textContent()).includes("(1)"), "Tasks count missing at tablet width");
        await tab.locator("#tools-toggle").click();
      }
      await tab.evaluate(() => window.pushStateFixture(true, true));
      await tab.waitForFunction(() => document.querySelector(".host-offline") && !document.querySelector(".thread.cached"));
      check(!(await tab.locator(".host-offline").textContent()).includes("saved sessions"), "Promised unavailable history");
      check(!errors.length, errors.join("\n"));
    } catch (reason) {
      throw new Error(JSON.stringify({ mobile, errors, reason: String(reason), state: await tab.evaluate(() => ({
        host: document.querySelector("#host")?.textContent,
        cached: document.querySelectorAll(".thread.cached").length,
        offline: !!document.querySelector(".host-offline")
      })) }));
    } finally {
      await context.close();
    }
  }
  return "Desktop and mobile passed offline, cached, local, reconnect, and empty-host checks";
}
