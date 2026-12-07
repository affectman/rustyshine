// Sidebar groups. Page titles come from each language's frontmatter; group labels
// come from `rs.sidebar.<group>` in src/content/i18n/<lang>.json, so a new language
// translates them in the same file as the rest of its interface strings.
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { defaultLocale, locales } from './locales.mjs';

export const groups = ['start', 'panel', 'guides', 'reference', 'troubleshooting', 'dev', 'about'];

function strings(lang) {
	const file = fileURLToPath(new URL(`./content/i18n/${lang}.json`, import.meta.url));
	return existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : {};
}

export function sidebar() {
	const source = strings(defaultLocale);
	const translated = Object.keys(locales)
		.filter((lang) => lang !== defaultLocale)
		.map((lang) => [lang, strings(lang)]);
	return groups.map((group) => {
		const name = `rs.sidebar.${group}`;
		if (!source[name]) throw new Error(`${defaultLocale}.json has no ${name}`);
		const translations = Object.fromEntries(
			translated.filter(([, dict]) => dict[name]).map(([lang, dict]) => [lang, dict[name]]),
		);
		return { label: source[name], translations, items: [{ autogenerate: { directory: group } }] };
	});
}
