// Translation status of every language against the English source (defaultLocale).
//
//   node scripts/i18n-status.mjs            # report
//   node scripts/i18n-status.mjs --strict   # also exit 1 when interface strings are missing
//
// For each language it lists pages not translated yet (they fall back to English),
// translations older than their English page (by last git commit, or file time for
// files git does not know yet), and missing `rs.*` interface strings.
import { readFileSync, readdirSync, statSync, existsSync } from 'node:fs';
import { join, relative, resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';
import { defaultLocale, locales } from '../src/locales.mjs';
import { rsStringNames } from '../src/i18n-strings.mjs';

const website = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const docs = join(website, 'src', 'content', 'docs');
const strings = join(website, 'src', 'content', 'i18n');
const strict = process.argv.includes('--strict');

function walk(dir) {
	if (!existsSync(dir)) return [];
	return readdirSync(dir).flatMap((name) => {
		const path = join(dir, name);
		return statSync(path).isDirectory() ? walk(path) : /\.mdx?$/.test(name) ? [path] : [];
	});
}

function changedAt(file) {
	try {
		const out = execFileSync('git', ['log', '-1', '--format=%ct', '--', file], { cwd: website, encoding: 'utf8' }).trim();
		const dirty = execFileSync('git', ['status', '--porcelain', '--', file], { cwd: website, encoding: 'utf8' }).trim();
		if (out && !dirty) return Number(out) * 1000;
	} catch {
		// Not a git checkout: fall back to file times.
	}
	return statSync(file).mtimeMs;
}

const sourceRoot = join(docs, defaultLocale);
const sources = walk(sourceRoot).map((file) => relative(sourceRoot, file).replaceAll('\\', '/'));
let missingStrings = 0;

function checkStrings(lang) {
	const file = join(strings, `${lang}.json`);
	const dict = existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : {};
	const missing = rsStringNames.filter((name) => typeof dict[name] !== 'string');
	missingStrings += missing.length;
	return missing;
}

const sourceMissing = checkStrings(defaultLocale);
console.log(`${defaultLocale} (source): ${sources.length} pages`);
if (sourceMissing.length) console.log(`  missing interface strings: ${sourceMissing.join(', ')}`);

for (const lang of Object.keys(locales).filter((l) => l !== defaultLocale)) {
	const untranslated = [];
	const stale = [];
	for (const page of sources) {
		const translated = join(docs, lang, page);
		if (!existsSync(translated)) untranslated.push(page);
		else if (changedAt(join(sourceRoot, page)) > changedAt(translated)) stale.push(page);
	}
	const missing = checkStrings(lang);
	const done = sources.length - untranslated.length;
	console.log(`\n${lang}: ${done}/${sources.length} pages translated`);
	if (untranslated.length) console.log(`  not translated (shown in ${defaultLocale}):\n    ${untranslated.join('\n    ')}`);
	if (stale.length) console.log(`  older than the ${defaultLocale} page:\n    ${stale.join('\n    ')}`);
	if (missing.length) console.log(`  missing interface strings: ${missing.join(', ')}`);
	if (!untranslated.length && !stale.length && !missing.length) console.log('  up to date');
}

if (strict && missingStrings) {
	console.error(`\n${missingStrings} interface string(s) missing.`);
	process.exit(1);
}
