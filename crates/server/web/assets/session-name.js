// Rename the open session at the top of the page. The agent keeps the name, so the page
// sends the command for it and shows the new name at once. The old one comes back if nothing confirms it.
import { t } from "./i18n.js";
const CONFIRM_WITHIN = 15000;
const MAX_NAME = 80;

const oneLine = (text) => text.replace(/\s+/g, " ").trim();

/** `api` holds session (its row in the list), keyOf, canRename, command, send, show and report. */
export function sessionName(api) {
  const shown = document.querySelector("#title");
  const heading = document.querySelector("#title-heading");
  const button = document.querySelector("#title-edit");
  const field = document.querySelector("#title-field");
  const renames = new Map();
  let editing = null;

  function close() {
    if (!editing) return;
    editing = null;
    field.hidden = true;
    heading.hidden = false;
  }

  function open() {
    const session = api.session();
    if (!api.canRename(session)) return;
    editing = session;
    field.value = shown.textContent.slice(0, MAX_NAME);
    heading.hidden = true;
    field.hidden = false;
    field.focus();
    field.select();
  }

  function restore(session, rename, message) {
    const key = api.keyOf(session);
    // A second rename may have replaced this one.
    if (renames.get(key) !== rename) return;
    clearTimeout(rename.timer);
    renames.delete(key);
    api.show(session, rename.saved);
    if (message) api.report(message);
  }

  async function save(session, name) {
    const key = api.keyOf(session);
    const earlier = renames.get(key);
    clearTimeout(earlier?.timer);
    const saved = earlier?.saved ?? session.title;
    const rename = { name, before: saved, saved, timer: null };
    renames.set(key, rename);
    api.show(session, name);
    const problem = await api.send(session, `${api.command(session)} ${name}`);
    if (problem) {
      restore(session, rename, problem);
      return;
    }
    if (renames.get(key) !== rename) return;
    rename.timer = setTimeout(() => {
      const other = rename.saved !== rename.before;
      restore(session, rename, other ? "" : t("The agent did not confirm the new name. Check the terminal."));
    }, CONFIRM_WITHIN);
  }

  button.addEventListener("click", open);
  field.addEventListener("blur", close);
  field.addEventListener("keydown", (event) => {
    // An Enter that ends a Chinese word does not save the name.
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key !== "Enter" && event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    const session = editing;
    const name = oneLine(field.value);
    close();
    button.focus({ preventScroll: true });
    if (event.key === "Enter" && name && name !== shown.textContent) save(session, name);
  });

  return {
    /** Puts each new name on the rows from the server, until the server has it too. */
    settle(rows, open) {
      for (const row of rows) {
        const rename = renames.get(api.keyOf(row));
        if (!rename) continue;
        rename.saved = row.title;
        rename.confirmed = row.title === rename.name;
        row.title = rename.name;
      }
      const rename = open && renames.get(api.keyOf(open));
      if (rename) open.title = rename.name;
      for (const [key, done] of renames) {
        if (!done.confirmed) continue;
        clearTimeout(done.timer);
        renames.delete(key);
      }
    },
    /** The header shows this session now. */
    sync(session) {
      button.disabled = !api.canRename(session);
      if (editing && (!session || api.keyOf(session) !== api.keyOf(editing))) close();
    },
  };
}
