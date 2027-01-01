// Drive the Connect panel in Playwright. The script throws on the first failed check,
// so playwright-cli reports the failure. Placeholders ORIGIN and TOKEN are filled by
// connect-panel-probe.py.
async (page) => {
  const expect = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  await page.goto("ORIGIN/#token=TOKEN");
  await page.waitForSelector("#connect-btn");
  await page.click("#connect-btn");
  await page.waitForSelector("#connect-body");

  // Before a choice, no code and no QR image exist.
  const pairButton = page.locator("#connect-body button", { hasText: "Pair New Device" });
  await pairButton.waitFor();
  expect(await page.locator("#connect-body .qr-card img").count() === 0, "a QR appeared before Pair New Device");

  await pairButton.click();
  const image = page.locator("#connect-body .qr-card img");
  await image.waitFor();
  const countdown = page.locator("#connect-body .pair-countdown");
  await countdown.waitFor();
  const firstText = await countdown.innerText();
  expect(firstText.startsWith("Expires in "), `unexpected countdown: ${firstText}`);
  const firstSource = await image.getAttribute("src");

  // Polling must not replace the code. Wait over one poll interval, then compare.
  await page.waitForTimeout(2500);
  expect(
    (await image.getAttribute("src")) === firstSource,
    "the QR image changed without a new code",
  );

  // Make a new code replaces the earlier one, so the image source changes.
  await page.locator("#connect-body button", { hasText: "Make a new code" }).click();
  await page.waitForTimeout(1000);
  await image.waitFor();
  expect(
    (await image.getAttribute("src")) !== firstSource,
    "Make a new code did not replace the QR image",
  );
  const device = page.locator("#connect-body .device");
  expect((await device.count()) === 0, "a device row appeared before any phone paired");

  // The pipe died and the server starts it again. Turn off must end the tries. The probe still
  // needs the live pairing, so the answers are made up and the real pipe stays on.
  const stopped = "Remote access stopped unexpectedly. The server is starting it again.";
  let answer = { running: false, restarting: true, error: stopped };
  const answered = async (route) => {
    const real = await (await page.request.get("ORIGIN/api/connect/status")).json();
    await route.fulfill({ json: { ...real, ...answer } });
  };
  await page.route("**/api/connect/status", answered);
  await page.route("**/api/connect/stop", (route) => {
    answer = { running: false, restarting: false, error: "" };
    return answered(route);
  });
  await page.locator("#connect-body .error-box", { hasText: stopped }).waitFor({ timeout: 8000 });
  const buttons = await page.locator("#connect-body button").allInnerTexts();
  expect(buttons.join() === "Turn off remote access", `a restart offers ${buttons.join()}`);
  await page.locator("#connect-body button", { hasText: "Turn off remote access" }).click();
  await page.locator("#connect-body button", { hasText: "Turn on remote access" }).waitFor({ timeout: 8000 });
  return "Connect panel: explicit pairing, countdown, and replacement passed";
}
