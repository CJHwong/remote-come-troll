// The agents that the page knows. Every other agent keeps its own name and gets a neutral mark.
import { t } from "./i18n.js";
const logo = (id) => `<svg aria-hidden="true"><use href="#${id}"/></svg>`;
const PROMPT_ICON = '<svg viewBox="0 0 20 20" aria-hidden="true"><path d="M4 6l4 4-4 4M10.5 14H16"/></svg>';

const AGENTS = {
  claude: { name: "Claude", icon: logo("i-claude"), rename: "/rename" },
  codex: { name: "Codex", icon: logo("i-openai"), rename: "/rename" },
  pi: { name: "Pi", icon: logo("i-pi"), rename: "/name" },
};

/** The name of a known agent, or nothing. A program can write any name into a message. */
export function agentKind(name) {
  const kind = String(name ?? "").toLowerCase();
  return Object.hasOwn(AGENTS, kind) ? kind : "";
}

const known = (name) => AGENTS[agentKind(name)];

/** This is text and not HTML, because an unknown agent chose it by itself. */
export const agentName = (name) => known(name)?.name || String(name || t("Agent"));
export const agentIcon = (name) => known(name)?.icon || PROMPT_ICON;
/** The class that gives a mark its color. */
export const agentClass = (name) => `mark ${agentKind(name) || "other"}`;
export const agentMark = (name) => `<span class="${agentClass(name)}" aria-hidden="true">${agentIcon(name)}</span>`;
/** The command that gives a session a name, if the page knows it. */
export const renameCommand = (name) => known(name)?.rename || "";
