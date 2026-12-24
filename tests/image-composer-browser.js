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
  const auth = (path) => `ORIGIN${path}#token=TOKEN`;
  const check = (ok, msg) => { if (!ok) throw Error(msg); };
  tab.on("pageerror", error => errors.push(String(error)));
  tab.on("request", req => {
    if (req.method() === "POST"
        && !req.url().includes("/files/exist")
        && !req.url().includes("/api/auth")) posts.push(req);
  });
  tab.setDefaultTimeout(8000);
  try {
    await tab.addInitScript(() => localStorage.setItem("rct.selected", "probe"));
    await tab.goto(auth(mobile ? "/?view=phone" : "/"));
    const composer = tab.locator("#composer");
    await tab.waitForSelector("#composer:enabled");
    const turns = tab.locator(".turn.user");
    const gallery = tab.locator("#image-dialog");
    const full = gallery.locator("#image-full");
    const position = gallery.locator("#image-position");
    const close = gallery.locator("#image-close");
    await turns.nth(1).waitFor();
    await tab.waitForFunction(() => {
      const files = document.querySelector("#files-badge");
      return !files.hidden && files.textContent === "1";
    }, null, { timeout: 8000 });
    check(await tab.evaluate(() => document.querySelector("#tasks-badge").hidden),
      "Task badge shown without a running task");
    check(await turns.first().locator(".image-preview").count() === 1
      && !await turns.first().locator(".bubble").count(), "Lost image-only input or left an empty bubble");
    const pair = turns.nth(1);
    const previews = pair.locator(".image-preview");
    const caption = pair.locator(".user-text");
    check(await previews.count() === 2 && await caption.locator(".image-ref").count() === 2,
      "Missing images or caption references");
    const firstBox = await previews.first().boundingBox();
    const lastBox = await previews.last().boundingBox();
    check(firstBox.width > 95 && firstBox.width <= 170 && Math.abs(firstBox.y + firstBox.height - lastBox.y - lastBox.height) < 1
      && lastBox.x > firstBox.x && lastBox.x + lastBox.width <= tab.viewportSize().width
      && (await caption.boundingBox()).y > lastBox.y + lastBox.height, "Image layout overflow");
    await caption.locator(".image-ref").last().click();
    await gallery.waitFor();
    const isCurrent = i => full.evaluate(async (img, index) => {
      await img.decode();
      return img.src === document.querySelectorAll(".turn.user")[1].querySelectorAll("img")[index].src;
    }, i);
    check(await position.textContent() === "2 / 2" && await isCurrent(1), "Wrong referenced image");
    await tab.keyboard.press("ArrowLeft");
    check(await isCurrent(0), "Arrow navigation failed");
    await gallery.locator("#image-next").click();
    check(await isCurrent(1), "Button navigation failed");
    const fitted = await full.boundingBox();
    await gallery.locator("#image-zoom").click();
    check((await full.boundingBox()).width > fitted.width, "Zoom failed");
    await full.click();
    await tab.keyboard.press("Escape");
    await gallery.waitFor({state: "hidden"});
    await previews.first().click();
    check(await isCurrent(0) && await gallery.locator("#image-zoom").getAttribute("aria-label") === "Zoom in",
      "Preview did not reset between opens");
    if (mobile) {
      const cdp = await context.newCDPSession(tab);
      const touch = (type, x) => cdp.send("Input.dispatchTouchEvent", {
        type, touchPoints: x ? [{x, y: 380}] : [],
      });
      await touch("touchStart", 300);
      await touch("touchMove", 180);
      await touch("touchEnd");
      await tab.waitForFunction(() => document.querySelector("#image-position").textContent === "2 / 2");
      await cdp.detach();
      check(await isCurrent(1), "Swipe failed");
      await tab.goBack();
      await gallery.waitFor({state: "hidden"});
      check(await pair.isVisible(), "Back left the conversation");
    } else {
      await close.click();
    }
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
    await image.click();
    await gallery.waitFor();
    await full.evaluate(img => img.decode());
    check(await full.getAttribute("src") === await image.getAttribute("src"), "Wrong draft source");
    check(await gallery.locator("#image-navigation").isHidden(), "Single image showed navigation");
    // decode() can resolve before the load event populates the metadata.
    const details = gallery.locator("#image-details");
    await details.filter({ hasText: "KB" }).waitFor();
    check((await details.textContent()).startsWith(dims.join(" × ")), "Wrong draft dimensions");
    await close.click();
    check(!posts.length, "Preview triggered upload");
    await tab.locator(".attachment-remove").click();
    check(await image.count() === 0 && await tab.locator("#send").isDisabled(), "Remove failed");
    await tab.evaluate(() => window.placeImage("drop"));
    await image.waitFor();
    if (!mobile) await composer.fill("Review this");
    await tab.route("**/sessions/probe/attachments", route => route.fulfill({
      status: 409, contentType: "application/json", body: JSON.stringify({error: "Retry fixture"}),
    }), { times: 1 });
    await tab.locator("#send").click();
    // The message keeps its place and its reason, and Edit gives all of it back.
    const unsent = tab.locator(".turn.user.failed");
    check((await unsent.innerText()).includes("Not sent. Retry fixture"), "A failed message hides its reason");
    check(await image.count() === 0 && await composer.inputValue() === "", "The box did not clear");
    await unsent.locator("[data-edit]").click();
    check(await unsent.count() === 0 && await image.count() === 1 && await composer.inputValue() === (mobile ? "" : "Review this"), "Lost draft");
    await tab.waitForSelector("#send:enabled");
    const done = tab.waitForResponse(r => r.url().endsWith("/probe/attachments"));
    await tab.locator("#send").click();
    const response = await done;
    check(response.ok(), "Image delivery failed " + (await response.text()));
    await tab.waitForSelector("#attachments[hidden]", {state:"attached"});
    const pending = tab.locator(".turn.user.pending");
    await pending.locator("img").evaluate(img => img.decode());
    check(await pending.locator(".bubble").count() === Number(!mobile), "Incorrect pending caption");
    const request = posts.at(-1);
    const size = Number(await request.headerValue("content-length"));
    check(request.headers()["content-type"].includes("multipart/form-data"), "Expected binary upload");
    check(size > 0 && size < 256 * 1024 + 4096 && size < original / 4, "Uncompressed request");
    check(await composer.inputValue() === "" && !errors.length, errors.join("\n") || "Uncleared composer");

    const paste = value => composer.evaluate((input, text) => {
      const data = new DataTransfer();
      data.setData("text/plain", text);
      return !input.dispatchEvent(new ClipboardEvent("paste", {
        cancelable: true, bubbles: true, clipboardData: data,
      }));
    }, value);
    const cards = tab.locator(".paste-review");
    const dialog = tab.locator("#paste-dialog");
    const before = posts.length;
    check(!await paste("a".repeat(999)), "Short text should paste normally");
    check(!await paste("x\n".repeat(8) + "x"), "Nine lines should paste normally");
    await composer.fill("Draft");
    check(await paste("台".repeat(1000)), "Missing long paste");
    await cards.click();
    await tab.locator("#paste-inline").click();
    check(await composer.inputValue() === "Draft" + "台".repeat(1000), "Could not edit in place");
    check(await cards.count() === 0, "Inline action duplicated paste");
    await composer.fill("");
    const first = "Build log\n" + "step\t台灣\n".repeat(9);
    const second = "<script>throw Error()</script>" + "z".repeat(1000);
    if (mobile) {
      // Android keyboard clipboard buttons commit a single edit to WebView.
      // Exercise the browser input pipeline without a ClipboardEvent.
      await composer.focus();
      await tab.keyboard.insertText("Caption");
      await tab.keyboard.insertText(first);
      await tab.keyboard.insertText(second);
      check(await cards.count() === 2 && await composer.inputValue() === "Caption", "Keyboard paste leaked inline");
      for (const expected of [first, second]) {
        await cards.first().click();
        check(await tab.locator("#paste-content").textContent() === expected, "Keyboard paste changed");
        await tab.locator("#paste-remove").click();
      }
      // Some keyboards supply the data only after replacing the selection.
      await composer.evaluate((input, text) => {
        input.setSelectionRange(1, 4);
        const options = { inputType: "insertFromPaste", bubbles: true };
        input.dispatchEvent(new InputEvent("beforeinput", options));
        input.setRangeText(text, 1, 4, "end");
        input.dispatchEvent(new InputEvent("input", options));
      }, first);
      check(await cards.count() === 1 && await composer.inputValue() === "Caption", "Replacement lost draft");
      await cards.click();
      check(await tab.locator("#paste-content").textContent() === first, "Wrong replacement text");
      await tab.locator("#paste-remove").click();
      await composer.fill("");
    }
    check(await paste(first), "Missing multiline paste");
    await cards.click();
    check(await tab.locator("#paste-content").textContent() === first, "Preview lost whitespace");
    await tab.locator("#paste-remove").click();
    check(await tab.locator("#send").isDisabled() && !await cards.count(), "Dialog remove failed");
    await paste(second);
    await cards.click();
    check(await tab.locator("#paste-content").textContent() === second
      && !await tab.locator("#paste-content script").count(), "Preview must be plain text");
    await tab.keyboard.press("Escape");
    await dialog.waitFor({state: "hidden"});
    await tab.locator(".attachment-remove").click();
    check(posts.length === before, "Draft submitted before Send");

    // A rejected message must leave the draft editable and the pane untouched.
    await paste("x".repeat(32769));
    await tab.locator("#send").click();
    await unsent.waitFor();
    check((await unsent.innerText()).includes("32768"), "Missing size warning");
    await unsent.locator("[data-edit]").click();
    check(await cards.count() === 1,
      "Lost text after error");
    await tab.locator(".attachment-remove").click();
    if (mobile) {
      await composer.focus();
      await tab.keyboard.insertText(first);
    } else {
      await paste(first);
    }
    if (!mobile) {
      await tab.evaluate(() => window.placeImage("paste"));
      await paste(second);
      await composer.fill("Compare\nthese");
      await image.waitFor();
    }
    // Exercise session changes even when the phone drawer is collapsed.
    const change = async id => {
      const selector = ".thread[data-session=" + id + "]";
      await tab.locator(selector).evaluate(node => node.click());
      await tab.waitForSelector(selector + "[aria-current=true]", { state: "attached" });
      await tab.waitForSelector("#composer:enabled");
    };
    await change("other");
    check(!await cards.count() && !await composer.inputValue() && !await image.count(), "Draft leaked to second session");
    await paste("other draft ".repeat(150));
    await composer.fill("Temporary");
    await change("probe");
    check(await cards.count() === (mobile ? 1 : 2)
      && await composer.inputValue() === (mobile ? "" : "Compare\nthese"), "First draft changed");
    await change("other");
    check(await cards.count() === 1 && await composer.inputValue() === "Temporary", "Second draft changed");
    await change("probe");
    const delivery = tab.waitForResponse(r => r.url().endsWith("/probe/attachments"));
    await tab.locator("#send").click();
    check((await delivery).ok(), "Text attachment delivery failed");
    await tab.waitForSelector("#attachments[hidden]", {state: "attached"});
    check(!await cards.count() && !errors.length && !await composer.inputValue(), "Paste draft remained");
    return { mobile, original, size, dims };
  } finally {
    await context.close();
  }
}
