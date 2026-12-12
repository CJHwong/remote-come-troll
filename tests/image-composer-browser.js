// Run from terminal-keyboard-probe.py. Never point this fixture at a live session.
async (page) => {
  const mobile = VIEWPORT;
  const context = await page.context().browser().newContext({
    viewport: mobile ? { width: 375, height: 780 } : { width: 1220, height: 810 },
    hasTouch: mobile, isMobile: mobile,
  });
  const tab = await context.newPage();
  const errors = [];
  const posts = [];
  const check = (ok, msg) => { if (!ok) throw Error(msg); };
  tab.on("pageerror", error => errors.push(String(error)));
  tab.on("request", req => { if (req.method() === "POST") posts.push(req); });
  tab.setDefaultTimeout(8000);
  try {
    await tab.goto("ORIGIN");
    const composer = tab.locator("#composer");
    await tab.waitForSelector("#composer:enabled");
    const original = await tab.evaluate(async () => {
      const canvas = document.createElement("canvas");
      canvas.width = 2880;
      canvas.height = 1620;
      const ctx = canvas.getContext("2d");
      const raw = ctx.createImageData(canvas.width, canvas.height);
      let seed = 9;
      for (let i = 0; i < raw.data.length; i += 4) {
        seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
        raw.data[i] = seed & 255;
        raw.data[i + 1] = (seed >> 8) & 255;
        raw.data[i + 2] = (seed >> 16) & 255;
        raw.data[i + 3] = 255;
      }
      ctx.putImageData(raw, 0, 0);
      const blob = await new Promise(resolve => canvas.toBlob(resolve, "image/png"));
      window.fixtureImage = new File([blob], "Camera.png", {type: "image/png"});
      window.placeImage = kind => {
        const data = new DataTransfer();
        data.items.add(window.fixtureImage);
        const input = document.querySelector("#composer");
        input.dispatchEvent(kind === "paste"
          ? new ClipboardEvent("paste", {cancelable: true, bubbles: true, clipboardData: data})
          : new DragEvent("drop", {cancelable: true, bubbles: true, dataTransfer: data}));
      };
      window.placeImage("paste");
      return blob.size;
    });
    const image = tab.locator("#attachments img");
    await image.waitFor();
    const dims = await image.evaluate(async img => {
      await img.decode();
      return [img.naturalWidth, img.naturalHeight];
    });
    check(Math.max(...dims) <= 1280 && Math.abs(dims[0] / dims[1] - 16 / 9) < 0.02, "Wrong size");
    check(posts.length === 0 && await tab.locator("#send").isEnabled(), "Early upload or missing Send");
    const box = await tab.locator(".composer").boundingBox();
    check(box.x + box.width <= tab.viewportSize().width, "Composer overflow");
    await tab.locator(".attachment button").click();
    check(await image.count() === 0 && await tab.locator("#send").isDisabled(), "Remove failed");
    await tab.evaluate(() => window.placeImage("drop"));
    await image.waitFor();
    if (!mobile) await composer.fill("Review this");
    await tab.route("**/sessions/probe/images", route => route.fulfill({
      status: 409, contentType: "application/json", body: JSON.stringify({error: "Retry fixture"}),
    }), { times: 1 });
    await tab.locator("#send").click();
    await tab.waitForSelector("#send-error:not([hidden])");
    check(await image.count() === 1 && await composer.inputValue() === (mobile ? "" : "Review this"), "Lost draft");
    await tab.waitForSelector("#send:enabled");
    const done = tab.waitForResponse(r => r.url().endsWith("/probe/images"));
    await tab.locator("#send").click();
    const response = await done;
    check(response.ok(), "Image delivery failed " + (await response.text()));
    await tab.waitForSelector("#attachments[hidden]", {state:"attached"});
    const request = posts.at(-1);
    const size = Number(await request.headerValue("content-length"));
    check(request.headers()["content-type"].includes("multipart/form-data"), "Expected binary upload");
    check(size > 0 && size < 256 * 1024 + 4096 && size < original / 4, "Uncompressed request");
    check(await composer.inputValue() === "" && !errors.length, errors.join("\n") || "Uncleared composer");
    return { mobile, original, size, dims };
  } finally {
    await context.close();
  }
}
