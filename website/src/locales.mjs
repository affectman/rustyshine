// The one list of site languages. English is the source language: every other locale is
// a translation of it, and pages a translation lacks fall back to English.
//
// Adding a language:
//   1. add one line below. The key is what src/pages/index.astro matches against the first
//      part of the browser's language tag, so Chinese is `zh` with `lang: 'zh-CN'`;
//   2. add src/content/i18n/<key>.json with the `rs.*` strings (copy en.json);
//   3. translate any subset of src/content/docs/en/ into src/content/docs/<key>/.
// Screenshots are optional: without src/assets/screenshots/<key>/ the English ones are used.
export const defaultLocale = 'en';

export const locales = {
	en: { label: 'English', lang: 'en' },
	ru: { label: 'Русский', lang: 'ru' },
	zh: { label: '简体中文', lang: 'zh-CN' },
	ja: { label: '日本語', lang: 'ja' },
	es: { label: 'Español', lang: 'es' },
	de: { label: 'Deutsch', lang: 'de' },
};
