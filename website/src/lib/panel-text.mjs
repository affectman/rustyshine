// The panel's own wording. Its strings are written in Russian in the code, and
// ui/src/shared/i18n/en.json maps each of them to English. The panel shows Russian to
// Russian browsers and English to everyone else (ui/src/shared/i18n/index.ts), so every
// docs language other than Russian quotes the English labels, the ones its readers see.
import english from '../../../ui/src/shared/i18n/en.json';

export function panelText(text, lang) {
	if (lang === 'ru') return text;
	return english[text] ?? text;
}

export function hasPanelTranslation(text) {
	return Object.hasOwn(english, text);
}
