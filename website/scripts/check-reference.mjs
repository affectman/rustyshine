// Keeps the reference honest against the code it describes.
//
//   node scripts/check-reference.mjs
//
// 1. Every field of the settings structs in Rust has an entry in src/data/settings.mjs
//    (or a stated reason in `undocumentedFields`), and no entry names a field that is gone.
// 2. Every panel label in that data is a real string of the panel: a key of
//    ui/src/shared/i18n/en.json, whose keys are the panel's Russian source strings.
// 3. Every RUSTYSHINE_* variable the host reads at run time is on the environment page.
// 4. Every setting has a card on an English page, and every translated page carries
//    the same cards as its English source.
// Exits 1 on any failure.
import { readFileSync, readdirSync, statSync, existsSync } from 'node:fs';
import { join, relative, resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { settings, undocumentedFields, structSources } from '../src/data/settings.mjs';
import { defaultLocale, locales } from '../src/locales.mjs';

const website = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repo = resolve(website, '..');
const docs = join(website, 'src', 'content', 'docs');
const errors = [];
const rel = (from, to) => relative(from, to).replaceAll('\\', '/');
const notes = [];

function walk(dir, filter) {
	if (!existsSync(dir)) return [];
	return readdirSync(dir).flatMap((name) => {
		const path = join(dir, name);
		return statSync(path).isDirectory() ? walk(path, filter) : filter(path) ? [path] : [];
	});
}

// ---------- 1. Rust struct fields ----------

function structFields(source, name) {
	const start = source.search(new RegExp(`pub struct ${name}\\s*\\{`));
	if (start < 0) return null;
	const body = source.slice(source.indexOf('{', start) + 1);
	const fields = [];
	let depth = 0;
	let skipNext = false;
	for (const line of body.split('\n')) {
		const trimmed = line.trim();
		if (depth === 0 && trimmed.startsWith('}')) break;
		if (/^#\[serde\([^)]*\bskip\b[^)]*\)\]/.test(trimmed)) skipNext = true;
		const field = depth === 0 && trimmed.match(/^(?:pub(?:\([^)]*\))?\s+)?([a-z_][a-z0-9_]*)\s*:/);
		if (field && !trimmed.startsWith('//')) {
			if (!skipNext) fields.push(field[1]);
			skipNext = false;
		}
		depth += (line.match(/[{(<]/g) || []).length - (line.match(/[})>]/g) || []).length;
		if (depth < 0) depth = 0;
	}
	return fields;
}

for (const [struct, file] of Object.entries(structSources)) {
	const source = readFileSync(join(repo, file), 'utf8');
	const fields = structFields(source, struct);
	if (!fields) {
		errors.push(`${file}: struct ${struct} not found`);
		continue;
	}
	const documented = new Set(settings.filter((s) => s.struct === struct).map((s) => s.field));
	for (const field of fields) {
		const key = `${struct}.${field}`;
		if (!documented.has(field) && !undocumentedFields[key]) {
			errors.push(`${file}: ${key} has no entry in src/data/settings.mjs`);
		}
	}
	for (const field of documented) {
		if (!fields.includes(field)) errors.push(`src/data/settings.mjs documents ${struct}.${field}, which ${file} no longer has`);
	}
	for (const key of Object.keys(undocumentedFields)) {
		const [owner, field] = key.split('.');
		if (owner === struct && !fields.includes(field)) errors.push(`undocumentedFields lists ${key}, which ${file} no longer has`);
	}
}

// ---------- 2. Panel labels ----------

const panel = JSON.parse(readFileSync(join(repo, 'ui', 'src', 'shared', 'i18n', 'en.json'), 'utf8'));
const labels = new Set();
for (const spec of settings) {
	if (spec.section) labels.add(spec.section);
	if (!spec.label || spec.neutralLabel) continue;
	const known = Object.hasOwn(panel, spec.label);
	if (spec.panelUntranslated) {
		if (known) errors.push(`${spec.id}: en.json now translates "${spec.label}" — drop panelUntranslated`);
		else notes.push(`${spec.id}: the English panel still shows "${spec.label}" in Russian`);
		const used = walk(join(repo, 'ui', 'src'), (p) => /\.tsx?$/.test(p)).some((p) => readFileSync(p, 'utf8').includes(`"${spec.label}"`));
		if (!used) errors.push(`${spec.id}: the panel no longer has the label "${spec.label}"`);
	} else {
		labels.add(spec.label);
	}
}
for (const label of labels) {
	if (!Object.hasOwn(panel, label)) errors.push(`panel label "${label}" is not in ui/src/shared/i18n/en.json — renamed in the panel?`);
}

// ---------- 3. Environment variables ----------

const ignoredVariables = {
	RUSTYSHINE_COMMIT: 'a compile-time value from build.rs',
	RUSTYSHINE_SERIAL: 'a compile-time value from build.rs',
	RUSTYSHINE_SERVER_: 'a prefix of protocol status strings',
	RUSTYSHINE_SERVER_FREE: 'a protocol status string',
	RUSTYSHINE_SERVER_BUSY: 'a protocol status string',
	RUSTYSHINE_GAMEPAD_PACKAGE: 'lab only',
	RUSTYSHINE_LAB_PROFILE: 'lab only',
	RUSTYSHINE_LAB_DEBUG_PRIVILEGE: 'lab only',
};
const rustFiles = [join(repo, 'src'), join(repo, 'protocol', 'src')]
	.flatMap((dir) => walk(dir, (p) => p.endsWith('.rs') && !/test/i.test(relative(repo, p))));
const variables = new Set();
for (const file of rustFiles) {
	for (const [, name] of readFileSync(file, 'utf8').matchAll(/"(RUSTYSHINE_[A-Z0-9_]+)"/g)) {
		// Unit tests live inside ordinary files too; their variables are not for users.
		if (!ignoredVariables[name] && !name.startsWith('RUSTYSHINE_TEST_')) variables.add(name);
	}
}
for (const lang of Object.keys(locales)) {
	const page = join(docs, lang, 'reference', 'environment.mdx');
	if (!existsSync(page)) continue;
	const text = readFileSync(page, 'utf8');
	for (const name of variables) {
		if (!text.includes(name)) errors.push(`${rel(website, page)} does not mention ${name}, which the host reads`);
	}
}

// ---------- 4. Cards on pages ----------

// Cards in fenced code blocks are examples, not cards.
const cardIds = (file) => [...readFileSync(file, 'utf8').replace(/^(\s*)```[\s\S]*?^\1```/gm, '').matchAll(/<Setting\s+id="([^"]+)"/g)].map((m) => m[1]);
const sourceRoot = join(docs, defaultLocale);
const sourcePages = walk(sourceRoot, (p) => /\.mdx?$/.test(p));
const covered = new Set(sourcePages.flatMap(cardIds));
for (const spec of settings) {
	if (!covered.has(spec.id)) errors.push(`setting ${spec.id} has no <Setting> card on any ${defaultLocale} page`);
}
for (const lang of Object.keys(locales).filter((l) => l !== defaultLocale)) {
	for (const source of sourcePages) {
		const translated = join(docs, lang, relative(sourceRoot, source));
		if (!existsSync(translated)) continue;
		const want = cardIds(source).sort().join(',');
		const have = cardIds(translated).sort().join(',');
		if (want !== have) errors.push(`${rel(website, translated)} has different <Setting> cards than its ${defaultLocale} source`);
	}
}

// ---------- Report ----------

for (const note of notes) console.log(`note: ${note}`);
if (errors.length) {
	for (const error of errors) console.error(`error: ${error}`);
	console.error(`\n${errors.length} problem(s): the reference no longer matches the code.`);
	process.exit(1);
}
console.log(`Reference matches the code: ${settings.length} settings, ${variables.size} environment variables.`);
