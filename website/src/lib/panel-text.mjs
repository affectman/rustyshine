// The panel's own wording. Every text of the panel has a stable id, and each
// ui/src/shared/i18n/<code>.json maps the ids to a language. The panel speaks the site's six
// languages (ui/src/shared/i18n/index.ts), so every docs page quotes the labels its readers
// see on their own panel. en.json is the reference: an id it lacks is not a label.
import russian from '../../../ui/src/shared/i18n/ru.json';
import english from '../../../ui/src/shared/i18n/en.json';
import german from '../../../ui/src/shared/i18n/de.json';
import spanish from '../../../ui/src/shared/i18n/es.json';
import japanese from '../../../ui/src/shared/i18n/ja.json';
import chinese from '../../../ui/src/shared/i18n/zh.json';

const catalogs = { ru: russian, en: english, de: german, es: spanish, ja: japanese, zh: chinese };

/** `lang` is Starlight's: `zh-CN` reads the `zh` catalog. */
export function panelText(id, lang) {
	const code = lang.split('-')[0];
	return catalogs[code]?.[id] ?? english[id] ?? id;
}

export function hasPanelTranslation(id) {
	return Object.hasOwn(english, id);
}
