// Running background tasks in Playwright, against the real server and recorder.
// task-running-probe.py fills ORIGIN, TOKEN and STEP, and records the turns between steps.
async (page) => {
  const step = "STEP";
  page.setDefaultTimeout(8000);
  const expect = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const row = (id) => page.locator(`.thread[data-session="${id}"]`);
  const ring = (id) => row(id).locator(".task-ring");
  const taskLine = page.locator("#task-line");
  const task = page.locator("#tasks-list .task-item");

  if (step === "ring") {
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto("ORIGIN/#token=TOKEN");
    await ring("busy").waitFor();
    // A finished turn is unread first. The ring and the unread dot show together.
    await row("busy").locator(".dot.attention").waitFor();
    const words = await row("busy").locator(".thread-meta").textContent();
    expect(words.startsWith("Unread reply, 1 task running in "), `the row says: ${words}`);
    expect((await row("busy").getAttribute("aria-label")).includes("1 task running"), "no spoken task state");
    expect((await ring("quiet").count()) === 0, "a session without a task has a ring");

    await row("busy").locator(".thread-title").click();
    await row("busy").locator(".dot.ready").waitFor({ state: "attached" });
    await ring("busy").waitFor();
    const ready = await row("busy").locator(".thread-meta").textContent();
    expect(ready.startsWith("1 task running in "), `the ready row says: ${ready}`);
    const style = await ring("busy").evaluate((node) => getComputedStyle(node).borderTopStyle);
    expect(style === "dashed", `the ring is ${style}`);
    await page.emulateMedia({ reducedMotion: "reduce" });
    const motion = await ring("busy").evaluate((node) => getComputedStyle(node).animationName);
    expect(motion === "none", "the ring moves for a person who asked for less motion");
    await page.emulateMedia({ reducedMotion: null });
  }

  if (step === "open") {
    await taskLine.waitFor();
    expect((await taskLine.textContent()).includes("1 task running for 4m"), "the chat does not name the task");
    expect(await page.locator("#working-indicator").isHidden(), "the agent looks busy");
    await taskLine.click();
    await task.locator(".task-main").click();
    await task.locator(".task-output", { hasText: "first line" }).waitFor();
    const command = await task.locator(".task-command").textContent();
    expect(command.endsWith("done # last word") && command.includes("\n"), "the command is cut");
    expect((await task.locator(".task-main").getAttribute("aria-expanded")) === "true", "the row is not open");
  }

  if (step === "live") {
    await task.locator(".task-output", { hasText: "second line" }).waitFor();
    await page.locator("#file-close").click();
    await page.waitForTimeout(500);
    let reads = 0;
    page.on("request", (request) => { if (request.url().includes("/tasks/")) reads += 1; });
    await page.waitForTimeout(4000);
    expect(reads === 0, "a closed panel still reads the output");
  }

  if (step === "working") {
    await row("busy").locator(".dot.working").waitFor();
    expect((await ring("busy").count()) === 0, "two rings show at the same time");
    await page.locator("#working-indicator").waitFor();
    expect(await taskLine.isHidden(), "the task line shows while the agent works");
  }

  if (step === "ended") {
    await row("busy").locator(".dot.attention").waitFor();
    expect((await ring("busy").count()) === 0, "the ring outlived the task");
    expect(await taskLine.isHidden(), "the task line outlived the task");
  }

  return `Task step ${step} passed.`;
}
