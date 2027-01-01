import test from "node:test";
import assert from "node:assert/strict";
import * as outbox from "../crates/server/web/assets/outbox.js";

const echo = (seq, text, other) => ({ role: "user", seq, text, ...other });

function pending(key, text, attached = [], state = "unsure") {
  const images = attached.filter((item) => item.kind === "image").map((item) => item.url);
  const requestId = key + outbox.waiting(key).length;
  const entry = outbox.post(key, { text, attached, images, requestId, after: 9 });
  entry.state = state;
  return entry;
}

test("an uncertain paste needs the pasted text and the caption in order", () => {
  const key = "office\ndup";
  const paste = pending(key, "review", [{ kind: "paste", text: "first\nline" }, { kind: "paste", text: "last" }]);
  assert.deepEqual(outbox.settle(key, [echo(10, "a terminal message"), echo(11, "review")]), []);
  assert.deepEqual(outbox.settle(key, [echo(12, "last first line review")]), []);
  assert.equal(outbox.waiting(key)[0], paste);
  assert.deepEqual(outbox.settle(key, [echo(13, "first\nline\nlast\nreview")]), [paste]);
});

test("a send acknowledged before its echo cannot reuse the last visible message", () => {
  const key = "repeat";
  const first = pending(key, "same");
  const history = [echo(10, "same")];
  assert.deepEqual(outbox.settle(key, history), [first]);
  // The server returns the last visible sequence as nextSeq, even when no messages arrive.
  const repeated = pending(key, "same", [], "sent");
  repeated.after = 10;
  assert.deepEqual(outbox.settle(key, history), []);
  assert.deepEqual(outbox.waiting(key), [repeated]);
  assert.deepEqual(outbox.settle(key, [...history, echo(11, "same")]), [repeated]);
});

test("one transcript sequence cannot confirm two sends across refreshes", () => {
  const key = "Local\ndup";
  const first = pending(key, "same");
  const second = pending(key, "same");
  const rows = [echo(9, "same"), echo(10, "same")];
  assert.deepEqual(outbox.settle(key, rows), [first]);
  assert.deepEqual(outbox.settle(key, rows), []);
  assert.deepEqual(outbox.settle(key, [...rows, echo(11, "same")]), [second]);
});

test("a compaction summary never confirms a send", () => {
  const key = "compacted";
  const entry = pending(key, "same");
  assert.deepEqual(outbox.settle(key, [echo(10, "same", { kind: "compact" })]), []);
  assert.deepEqual(outbox.settle(key, [echo(11, "same")]), [entry]);
});

test("a request id takes priority over a similar echo", () => {
  const key = "identified";
  const first = pending(key, "same");
  const second = pending(key, "same");
  assert.deepEqual(outbox.settle(key, [echo(10, "same", { requestId: second.requestId })]), [second]);
  assert.deepEqual(outbox.settle(key, [echo(11, "same", { requestId: "elsewhere" })]), []);
  assert.deepEqual(outbox.settle(key, [echo(12, "same", { from: "another agent" })]), []);
  assert.equal(outbox.take(key, first.id), first);
});

test("uncertain image sends keep their attachments until explicitly identified", () => {
  const key = "images";
  const item = pending(key, "caption", [{ kind: "image", url: "blob:one" }]);
  const similar = echo(10, "caption", { images: ["other"] });
  assert.deepEqual(outbox.settle(key, [similar]), []);
  assert.deepEqual(outbox.settle(key, [{ ...similar, requestId: item.requestId }]), [item]);
});

test("a confirmed picture needs the picture and the caption", () => {
  const key = "confirmed";
  const item = pending(key, "caption", [{ kind: "image", url: "blob:one" }], "sent");
  assert.deepEqual(outbox.settle(key, [echo(10, "caption"), echo(11, "[Image #1] other")]), []);
  assert.deepEqual(outbox.settle(key, [echo(12, "[Image #1] caption")]), [item]);
});

test("resetting one host leaves the other host's used sequences intact", () => {
  const local = "here\ndup";
  const office = "there\ndup";
  for (const key of [local, office]) {
    const first = pending(key, "same");
    pending(key, "same");
    assert.deepEqual(outbox.settle(key, [echo(10, "same")]), [first]);
  }
  outbox.restart(local);
  assert.equal(outbox.settle(local, [echo(10, "same")]).length, 1);
  assert.equal(outbox.settle(office, [echo(10, "same")]).length, 0);
  assert.equal(outbox.settle(office, [echo(11, "same")]).length, 1);
});
