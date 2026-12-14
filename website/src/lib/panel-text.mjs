// The panel's own wording. Its strings are written in Russian in the code, and each
// ui/src/shared/i18n/<code>.json maps them to a language. The panel speaks the site's six
// languages (ui/src/shared/i18n/index.ts), so every docs page quotes the labels its readers
// see on their own panel. en.json is the reference: a string it lacks is not a label.
import english from '../../../ui/src/shared/i18n/en.json';
import german from '../../../ui/src/shared/i18n/de.json';
import spanish from '../../../ui/src/shared/i18n/es.json';
import japanese from '../../../ui/src/shared/i18n/ja.json';
import chinese from '../../../ui/src/shared/i18n/zh.json';

const catalogs = { en: english, de: german, es: spanish, ja: japanese, zh: chinese };

/** `lang` is Starlight's: `zh-CN` reads the `zh` catalog. */
export function panelText(text, lang) {
	const code = lang.split('-')[0];
	if (code === 'ru') return text;
	return catalogs[code]?.[text] ?? english[text] ?? text;
}

export function hasPanelTranslation(text) {
	return Object.hasOwn(english, text);
}
