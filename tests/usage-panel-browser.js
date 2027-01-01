// Drive the plan usage strip in Playwright. The script throws on the first failed
// check, so playwright-cli reports the failure. Placeholders ORIGIN and TOKEN are
// filled by usage-panel-probe.py.
async (page) => {
  const expect = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("ORIGIN/#token=TOKEN");
  await page.waitForSelector("#usage:not([hidden]) .usage-row", { timeout: 30000 });

  const rows = page.locator("#usage .usage-row");
  expect((await rows.count()) === 2, `expected Codex and Claude, got ${await rows.count()} rows`);
  const codex = rows.nth(0);
  const claude = rows.nth(1);
  expect((await codex.innerText()).includes("Codex"), "the first row is not Codex");

  // A plan with both windows draws two bars. A weekly-only plan draws one wide
  // bar, and nothing reads "n/a".
  expect((await codex.locator(".meter").count()) === 2, "Codex should show 5h and 7d");
  expect((await claude.locator(".meter.wide").count()) === 1, "Claude should show one wide bar");
  expect((await claude.locator(".meter").count()) === 1, "Claude drew an empty 5h meter");
  expect(!(await page.locator("#usage").innerText()).includes("n/a"), "the strip shows n/a");
  const width = await claude.locator(".bar i").evaluate((node) => node.style.width);
  expect(width === "99%", `the Claude bar is ${width} wide`);
  expect(await claude.locator(".meter.full").count() === 1, "99% is not marked full");

  expect((await page.locator("#usage .usage-host").count()) === 0, "one machine got a label");
  // No heading and no read time in the strip. The time shows when a row opens.
  const stripText = await page.locator("#usage").innerText();
  expect(!stripText.includes("Plan usage") && !stripText.includes("Read at"), `strip reads: ${stripText}`);

  // No usage warning in the page header, even at 99%. A tap expands the row in place.
  expect((await page.locator("#usage-pill").count()) === 0, "the header shows a usage warning");
  await claude.click();
  const detail = page.locator("#usage .usage-detail");
  await detail.waitFor();
  expect((await claude.getAttribute("aria-expanded")) === "true", "the tap did not expand Claude");
  const detailText = await detail.innerText();
  expect(detailText.includes("Fable 7d"), "the detail misses the model limit");
  expect(detailText.includes("This plan reports no 5-hour limit."), "the detail misses the plan note");
  expect(detailText.includes("Read at"), "the detail misses the read time");
  expect(!detailText.includes("5 hours"), "the detail shows a 5-hour line");

  // A tap on another row moves the detail there. A second tap folds it away.
  await codex.click();
  await detail.waitFor();
  expect((await page.locator("#usage .usage-detail").count()) === 1, "two rows are open");
  expect((await detail.innerText()).includes("5 hours"), "the Codex detail misses its 5-hour line");
  await codex.click();
  await detail.waitFor({ state: "detached" });

  // A narrow sidebar shows the icon alone, and a wide one the whole name. No width cuts
  // a name or a number, and the row always keeps its name for a screen reader.
  for (const lang of ["en", "zh-TW"]) {
    const seen = await page.evaluate((lang) => {
      const strip = document.querySelector("#usage");
      const row = strip.querySelector(".usage-row");
      const name = row.querySelector(".usage-name");
      const before = [document.documentElement.lang, name.textContent];
      document.documentElement.lang = lang;
      name.textContent = "Ollama";
      const states = new Set();
      const faults = [];
      for (let width = 210; width <= 340; width += 2) {
        strip.style.width = `${width}px`;
        const hidden = name.offsetWidth <= 1;
        states.add(hidden ? "icon" : "name");
        if (!hidden && name.scrollWidth > name.clientWidth) faults.push(`${width}px cuts the name`);
        for (const meter of row.querySelectorAll(".meter")) {
          if (meter.scrollWidth > meter.clientWidth) faults.push(`${width}px cuts a number`);
        }
      }
      if (getComputedStyle(name).display === "none") faults.push("a screen reader gets no name");
      strip.style.width = "";
      [document.documentElement.lang, name.textContent] = before;
      return { states: [...states].join(), faults };
    }, lang);
    expect(!seen.faults.length, `${lang}: ${seen.faults.join(", ")}`);
    expect(seen.states === "icon,name", `${lang}: the strip shows ${seen.states}`);
  }

  // On a phone the strip sits in the drawer, and a tap expands a row there.
  await page.setViewportSize({ width: 393, height: 659 });
  await page.waitForTimeout(200);
  if (!(await page.locator(".app.menu-open").count())) await page.locator("#menu-btn").click();
  await page.waitForTimeout(400);
  await claude.click();
  await detail.waitFor();
  expect(await detail.isVisible(), "the expanded row is not visible in the drawer");
  return "Usage strip checks passed.";
}
