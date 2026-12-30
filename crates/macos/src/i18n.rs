//! User-interface language for the native app. The catalog key is the English
//! text, so a missing translation falls back to English without a build step.
use objc2_foundation::NSLocale;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

const ZH_TW_JSON: &str = include_str!("../locales/zh-TW.json");
static CURRENT: AtomicU8 = AtomicU8::new(0);
static ZH_TW: OnceLock<Catalog> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    ZhTw,
}

impl Lang {
    fn code(self) -> u8 {
        match self {
            Self::En => 0,
            Self::ZhTw => 1,
        }
    }

    fn from_code(code: u8) -> Self {
        if code == 1 { Self::ZhTw } else { Self::En }
    }

    fn catalog(self) -> Option<&'static Catalog> {
        match self {
            Self::En => None,
            Self::ZhTw => Some(ZH_TW.get_or_init(|| Catalog::parse(ZH_TW_JSON))),
        }
    }

    fn matches(tag: &str) -> Option<Self> {
        let tag = tag.replace('_', "-").to_ascii_lowercase();
        if tag == "zh-tw" || tag == "zh-hant" || tag.starts_with("zh-hant-") {
            return Some(Self::ZhTw);
        }
        if tag == "en" || tag.starts_with("en-") {
            return Some(Self::En);
        }
        None
    }

    /// The first supported system language in preference order.
    pub fn from_system<'a>(languages: impl IntoIterator<Item = &'a str>) -> Self {
        languages
            .into_iter()
            .find_map(Self::matches)
            .unwrap_or(Self::En)
    }

    /// An explicit preference wins. `system` follows the system language.
    pub fn resolve<'a>(preference: &str, system: impl IntoIterator<Item = &'a str>) -> Self {
        match preference {
            "en" => Self::En,
            "zh-TW" => Self::ZhTw,
            _ => Self::from_system(system),
        }
    }
}

struct Catalog {
    entries: HashMap<&'static str, &'static str>,
}

impl Catalog {
    fn parse(source: &'static str) -> Self {
        let parsed: HashMap<String, String> = serde_json::from_str(source)
            .unwrap_or_else(|error| panic!("invalid locale catalog: {error}"));
        let entries = parsed
            .into_iter()
            .map(|(key, value)| {
                (
                    &*Box::leak(key.into_boxed_str()),
                    &*Box::leak(value.into_boxed_str()),
                )
            })
            .collect();
        Self { entries }
    }
}

/// Read the saved preference, then the system preferred languages.
pub fn init() {
    let preference = crate::preferences::language_preference();
    let system: Vec<String> = NSLocale::preferredLanguages()
        .iter()
        .map(|tag| tag.to_string())
        .collect();
    set_current(Lang::resolve(
        &preference,
        system.iter().map(String::as_str),
    ));
}

pub fn current() -> Lang {
    Lang::from_code(CURRENT.load(Ordering::Relaxed))
}

fn set_current(lang: Lang) {
    CURRENT.store(lang.code(), Ordering::Relaxed);
}

/// Apply a new preference and return the language that is now active.
pub fn set_preference(preference: &str) -> Lang {
    crate::preferences::set_language_preference(preference);
    let system: Vec<String> = NSLocale::preferredLanguages()
        .iter()
        .map(|tag| tag.to_string())
        .collect();
    let lang = Lang::resolve(preference, system.iter().map(String::as_str));
    set_current(lang);
    lang
}

/// Translate one English source string in the current language.
pub fn t(key: &'static str) -> &'static str {
    current()
        .catalog()
        .and_then(|catalog| catalog.entries.get(key).copied())
        .unwrap_or(key)
}

/// Translate a template and fill its `{name}` placeholders.
pub fn tf(key: &'static str, args: &[(&str, &str)]) -> String {
    let template = t(key);
    args.iter()
        .fold(template.to_owned(), |text, (name, value)| {
            text.replace(&format!("{{{name}}}"), value)
        })
}

#[cfg(test)]
fn placeholders(text: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('}') else {
            break;
        };
        let name = &rest[..end];
        if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            names.push(name);
        }
        rest = &rest[end + 1..];
    }
    names.sort_unstable();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        Catalog::parse(ZH_TW_JSON)
    }

    #[test]
    fn the_catalog_parses_and_has_no_empty_value() {
        let catalog = catalog();
        assert!(!catalog.entries.is_empty());
        assert!(
            catalog
                .entries
                .values()
                .all(|value| !value.trim().is_empty())
        );
    }

    #[test]
    fn every_translation_keeps_the_placeholders_of_its_key() {
        for (key, value) in catalog().entries {
            assert_eq!(
                placeholders(key),
                placeholders(value),
                "placeholders differ for {key:?}"
            );
        }
    }

    #[test]
    fn the_product_name_is_localized() {
        let catalog = catalog();
        assert_eq!(catalog.entries.get("Remote Come Troll"), Some(&"遠端來戳"));
    }

    #[test]
    fn system_language_prefers_traditional_chinese() {
        assert_eq!(Lang::from_system(["fr-FR", "zh-TW"]), Lang::ZhTw);
        assert_eq!(Lang::from_system(["zh-Hant-HK"]), Lang::ZhTw);
        assert_eq!(Lang::from_system(["en-GB"]), Lang::En);
        assert_eq!(Lang::from_system(["zh-CN"]), Lang::En);
        assert_eq!(Lang::from_system(["fr-FR"]), Lang::En);
    }

    #[test]
    fn an_explicit_preference_overrides_the_system_language() {
        assert_eq!(Lang::resolve("en", ["zh-TW"]), Lang::En);
        assert_eq!(Lang::resolve("zh-TW", ["en-US"]), Lang::ZhTw);
        assert_eq!(Lang::resolve("system", ["en-US", "zh-TW"]), Lang::En);
        assert_eq!(Lang::resolve("system", ["fr-FR", "zh-TW"]), Lang::ZhTw);
    }

    #[test]
    fn placeholders_are_found_without_touching_other_braces() {
        assert_eq!(placeholders("Server running ({address})"), vec!["address"]);
        assert_eq!(placeholders("just text"), Vec::<&str>::new());
    }
}
