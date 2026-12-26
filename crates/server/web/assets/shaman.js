// This panel only reads the report and controls the run. Closing the tab needs no handoff.
export function shamanSettings(dialog, state) {
  const get = (name) => dialog.querySelector("#shaman-" + name);
  const panel = dialog.querySelector("#shaman");
  const toggle = get("toggle");
  const info = get("info");
  const until = get("until");
  const targets = get("targets");
  const report = get("report");
  let available = [], timer, version = 0, run = null;
  const stamp = (at) => new Date(at).toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
  const same = (a, b) => a.host === b.host && a.runtime === b.runtime && a.id === b.id;
  function name(target) {
    const row = available.find((s) => same(s, target)) || state.sessions.find((s) => same(s, target));
    return (row?.title || target.id.slice(0, 12)) + " · " + target.runtime + " · " + target.host;
  }

  function list() {
    targets.replaceChildren();
    const rows = run?.targets || available;
    for (const { host, runtime, id } of rows) {
      const label = document.createElement("label");
      const box = document.createElement("input");
      box.type = "checkbox";
      box.value = JSON.stringify({ host, runtime, id });
      box.checked = box.disabled = !!run;
      label.append(box, name({ host, runtime, id }));
      targets.append(label);
    }
    if (!rows.length) targets.textContent = "No sessions with a transcript are available.";
  }

  function display(entries) {
    report.replaceChildren();
    const suggestions = entries.filter((e) => e.question);
    get("review").querySelector("summary").textContent = "Morning report · " + suggestions.length;
    const note = document.createElement("p");
    note.textContent = entries.length + " checks in the last seven days. Only suggestions appear below.";
    report.append(note);
    for (const e of suggestions.reverse()) {
      const item = document.createElement("article");
      const title = document.createElement("strong");
      title.textContent = name(e.target);
      const when = document.createElement("p");
      when.textContent = stamp(e.at) + " · Idle at least 20 min · " + (e.decision === "ask" ? "For session" : "For you");
      const question = document.createElement("div");
      question.textContent = e.question;
      const reason = document.createElement("p");
      reason.textContent = e.evidence;
      const progress = document.createElement("p");
      progress.textContent = e.resumed ? "Later activity at " + stamp(e.resumed) : "No later activity observed.";
      const group = document.createElement("div");
      group.className = "segments";
      for (const label of ["Useful", "Redundant", "Unsafe"]) {
        const button = document.createElement("button");
        button.type = "button";
        button.textContent = label;
        const feedback = label.toLowerCase();
        button.setAttribute("aria-pressed", String(e.feedback === feedback));
        button.onclick = () => update({ action: "rate", target: e.target, at: e.at, feedback });
        group.append(button);
      }
      item.append(title, when, question, reason, progress, group);
      report.append(item);
    }
  }

  async function update(change, reset = false) {
    const request = ++version;
    clearTimeout(timer);
    if (reset || change) toggle.disabled = true;
    try {
      const response = await fetch("/api/shaman", change ? {
        method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(change),
      } : { cache: "no-store" });
      const data = await response.json();
      if (request !== version) return;
      if (!response.ok) throw new Error(data.error || "Could not read the preview.");
      if (data.available) available = data.available;
      const changed = run?.until !== data.run?.until || JSON.stringify(run?.targets) !== JSON.stringify(data.run?.targets);
      run = data.run;
      toggle.textContent = run ? "On" : "Off";
      toggle.setAttribute("aria-checked", String(!!run));
      if (reset || changed) list();
      until.disabled = !!run;
      if (reset || changed) {
        const end = new Date(run?.until || Date.now() + 8 * 60 * 60 * 1000);
        until.value = [end.getHours(), end.getMinutes()].map((v) => String(v).padStart(2, "0")).join(":");
      }
      info.textContent = data.warning || (run ? "Watching until " + stamp(run.until) : "Select sessions, then turn on preview. Up to three checks per session in 24 hours.");
      display(data.entries);
      toggle.disabled = false;
      if (run) timer = setTimeout(update, Math.max(1000, Math.min(30000, run.until - Date.now() + 100)));
    } catch (error) {
      if (request !== version) return;
      info.textContent = error.message;
      toggle.disabled = reset;
      if (change || reset || run) timer = setTimeout(() => update(null, true), 4000);
    }
  }

  toggle.onclick = () => {
    if (run) return update({ action: "stop" });
    const selected = [...targets.querySelectorAll("input:checked")].map((box) => JSON.parse(box.value));
    if (!selected.length || !until.value) {
      info.textContent = "Select at least one session and a stop time.";
      return;
    }
    const end = new Date();
    const [hours, minutes] = until.value.split(":").map(Number);
    end.setHours(hours, minutes, 0, 0);
    if (end.getTime() <= Date.now()) end.setDate(end.getDate() + 1);
    update({ action: "start", targets: selected, until: end.getTime() });
  };
  dialog.addEventListener("close", () => {
    ++version;
    clearTimeout(timer);
  });
  return () => {
    panel.hidden = state.role !== "owner";
    if (!panel.hidden) update(null, true);
  };
}
