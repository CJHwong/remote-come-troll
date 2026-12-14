// Check the device console across a revoke. The probe sets PHASE to "signed-in" before the
// revoke and to "ended" after it, then runs this script in the same browser session.
async (page) => {
  const phase = PHASE;
  if (phase === "signed-in") {
    await page.getByText("Server connected").waitFor({ timeout: 15000 });
    return "The device console is connected.";
  }
  await page.getByRole("heading", { name: "Open the panel from the app" }).waitFor({ timeout: 30000 });
  const text = await page.locator("main").innerText();
  if (!text.includes("Its access was revoked or it expired.")) {
    throw new Error(`the console did not explain the ended session: ${text}`);
  }
  return "The device console ended its session after the revoke.";
}
