//! The panel's text catalogs (`ui/src/shared/i18n/<code>.json`, id → text), for tests that
//! hold what the host sends against what the panel can show.
use std::collections::BTreeMap;

/// One language's catalog: every id of the panel and its text.
pub(crate) fn catalog(code: &str) -> BTreeMap<String, String> {
    let json = match code {
        "ru" => include_str!("../../ui/src/shared/i18n/ru.json"),
        "en" => include_str!("../../ui/src/shared/i18n/en.json"),
        "de" => include_str!("../../ui/src/shared/i18n/de.json"),
        "es" => include_str!("../../ui/src/shared/i18n/es.json"),
        "ja" => include_str!("../../ui/src/shared/i18n/ja.json"),
        "zh" => include_str!("../../ui/src/shared/i18n/zh.json"),
        _ => panic!("no panel catalog {code}"),
    };
    serde_json::from_str(json).unwrap_or_else(|e| panic!("{code}.json: {e}"))
}

/// The English of each Russian text the panel knows: the host sends some panel texts in
/// Russian, and the panel finds their id by that wording.
pub(crate) fn english_by_russian() -> BTreeMap<String, String> {
    let english = catalog("en");
    catalog("ru")
        .into_iter()
        .map(|(id, russian)| (russian, english[&id].clone()))
        .collect()
}
