// A compacted conversation in Playwright, against the real server.
// compaction-probe.py fills ORIGIN, TOKEN and STEP, and writes the transcript between steps.
async (page) => {
  const step = "STEP";
  page.setDefaultTimeout(8000);
  const expect = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const dividers = page.locator("#chat-inner details.compacted");
  const order = () => page.locator("#chat-inner .assistant-body").last().evaluate((body) =>
    [...body.children].map((child) => child.className).join(","));

  if (step === "loaded") {
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto("ORIGIN/#token=TOKEN");
    await page.locator('.thread[data-session="packed"] .thread-title').click();
    await dividers.first().waitFor();
  }
  if (step === "appended") {
    await page.getByText("After the second one.").waitFor();
  }
  const count = step === "loaded" ? 1 : 2;
  expect((await dividers.count()) === count, `${await dividers.count()} dividers`);
  expect((await page.locator(".turn.user").count()) === 1, "a summary looks like a message of the person");
  expect((await page.locator(".msg-rail-tick.user").count()) <= 1, "a summary has its own mark on the rail");
  expect((await page.locator(".user-meta .read").count()) === 1, "a summary shows Peeked");
  const named = page.locator('.msg-rail-tick[title^="Made-up"]');
  expect((await named.count()) === 0, "a mark of the rail shows the words of a summary");
  expect(!(await page.locator("#jump-user-text").textContent()).includes("Made-up"), "the jump goes to a summary");
  const part = "tools,compacted,message-text";
  const parts = Array(count).fill(part).join(",");
  expect((await order()) === parts, `the reply shows ${await order()}`);

  const divider = dividers.last();
  const summary = divider.locator(".compacted-text");
  expect((await divider.locator("summary").textContent()).trim() === "Context compacted", "wrong label");
  // The first one stays open from the step before, also after new messages.
  if (step === "appended") expect(await dividers.first().evaluate((node) => node.open), "the divider closed");
  expect(!(await summary.isVisible()), "the summary is open");
  await divider.locator("summary").click();
  expect((await summary.textContent()).includes(`Made-up summary ${count}`), "no summary text");
  expect(await summary.isVisible(), "the summary did not open");
  return `Compaction step ${step} passed.`;
}
