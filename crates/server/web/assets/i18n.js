// Interface language for the web console. The catalog key is the English text,
// so a missing translation falls back to English without a build step.
import zhTW from "./locales/zh-tw.js";

const STORAGE_KEY = "rct-language";
const CATALOGS = { "zh-TW": zhTW };
const ATTRIBUTES = ["placeholder", "title", "aria-label", "alt"];
const TEXT_KEYS = new WeakMap();
const ATTRIBUTE_KEYS = new WeakMap();
let current = "en";

function matches(tag) {
  const value = String(tag).replace("_", "-").toLowerCase();
  if (value === "zh-tw" || value === "zh-hant" || value.startsWith("zh-hant-")) return "zh-TW";
  if (value === "en" || value.startsWith("en-")) return "en";
  return null;
}

export function resolveLanguage(preference, languages = navigator.languages || [navigator.language]) {
  if (preference === "en" || preference === "zh-TW") return preference;
  for (const language of languages) {
    const match = matches(language);
    if (match) return match;
  }
  return "en";
}

export function languagePreference() {
  try {
    return localStorage.getItem(STORAGE_KEY) || "system";
  } catch {
    return "system";
  }
}

export function currentLanguage() {
  return current;
}

/** Translate a key. `english` overrides the English text when the key is qualified. */
export function t(key, vars = null, english = null) {
  const catalog = CATALOGS[current];
  let text = catalog && Object.hasOwn(catalog, key) ? catalog[key] : (english ?? key);
  if (vars) {
    for (const [name, value] of Object.entries(vars)) {
      text = text.replaceAll(`{${name}}`, String(value));
    }
  }
  return text;
}

function translateTextNode(node, collect) {
  let cached = TEXT_KEYS.get(node);
  if (!cached && !collect) return;
  // Dynamic code rewrote this node since the last pass. It owns the text now.
  if (cached && node.nodeValue !== cached.last) {
    TEXT_KEYS.delete(node);
    return;
  }
  const raw = cached ? cached.raw : node.nodeValue;
  const key = cached ? cached.key : raw.trim();
  if (!key) return;
  const zh = CATALOGS["zh-TW"];
  if (!zh || !Object.hasOwn(zh, key)) return;
  const next = raw.replace(key, current === "zh-TW" ? t(key) : key);
  TEXT_KEYS.set(node, { raw, key, last: next });
  if (node.nodeValue !== next) node.nodeValue = next;
}

function translateAttributes(element, collect) {
  let cache = ATTRIBUTE_KEYS.get(element);
  for (const name of ATTRIBUTES) {
    if (!element.hasAttribute(name)) continue;
    let cached = cache?.get(name);
    if (!cached && !collect) continue;
    const value = element.getAttribute(name);
    if (cached && value !== cached.last) {
      cache.delete(name);
      continue;
    }
    const raw = cached ? cached.raw : value;
    const key = cached ? cached.key : raw;
    if (!key) continue;
    const zh = CATALOGS["zh-TW"];
    if (!zh || !Object.hasOwn(zh, key)) continue;
    const next = current === "zh-TW" ? t(key) : key;
    cache ||= new Map();
    cache.set(name, { raw, key, last: next });
    ATTRIBUTE_KEYS.set(element, cache);
    if (value !== next) element.setAttribute(name, next);
  }
}

function walk(root, collect) {
  if (root.nodeType === Node.TEXT_NODE) {
    translateTextNode(root, collect);
    return;
  }
  if (root.nodeType !== Node.ELEMENT_NODE && root.nodeType !== Node.DOCUMENT_NODE) return;
  if (root.nodeType === Node.ELEMENT_NODE) {
    if (["SCRIPT", "STYLE", "SVG"].includes(root.tagName)) return;
    translateAttributes(root, collect);
  }
  for (const node of root.childNodes) walk(node, collect);
}

/** Apply the current language to the static page. New dynamic nodes are ignored after the first scan;
    their own render functions translate them. */
export function applyLanguage(root = document, collect = false) {
  const html = root.documentElement || document.documentElement;
  if (html) html.lang = current;
  walk(root, collect);
}

export function initLanguage() {
  current = resolveLanguage(languagePreference());
  applyLanguage(document, true);
  return current;
}

/** Save a preference, apply it, and return the language now in use. */
export function setLanguagePreference(preference) {
  try {
    if (preference === "system") localStorage.removeItem(STORAGE_KEY);
    else localStorage.setItem(STORAGE_KEY, preference);
  } catch {
    // A private window can refuse storage. The choice applies to this page only.
  }
  current = resolveLanguage(preference);
  applyLanguage(document);
  return current;
}
