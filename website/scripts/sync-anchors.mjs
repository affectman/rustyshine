// Rewrites #anchors in translated pages. A translator keeps the English anchor in a link
// (/zh/reference/settings/#av1-experimental); this gives it the slug of the heading at the
// same position in the translated target page. Anchors into pages that are not translated
// yet stay English, as the fallback page has English headings. Run from website/:
//   node scripts/sync-anchors.mjs zh ja es de
// It reports a translated page whose heading count differs from its English source.
import { readFileSync, writeFileSync, existsSync, readdirSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { createRequire } from 'node:module';

const require = createRequire(join(process.cwd(), 'package.json'));
const Slugger = require('github-slugger');
const docs = join(process.cwd(), 'src', 'content', 'docs');

function walk(dir) {
	return readdirSync(dir).flatMap((name) => {
		const path = join(dir, name);
		return statSync(path).isDirectory() ? walk(path) : name.endsWith('.mdx') ? [path] : [];
	});
}

function plain(text) {
	return text
		.replace(/`([^`]*)`/g, '$1')
		.replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
		.replace(/<[^>]+>/g, '')
		.replace(/(\*\*|__|\*|_)(.+?)\1/g, '$2')
		.trim();
}

const cache = new Map();
function headings(file) {
	if (cache.has(file)) return cache.get(file);
	const slugger = new Slugger.default ? new Slugger.default() : new Slugger();
	const slugs = [];
	let fenced = false;
	const body = readFileSync(file, 'utf8').replace(/^---[\s\S]*?\n---/, '');
	for (const line of body.split('\n')) {
		if (/^\s*```/.test(line)) fenced = !fenced;
		if (fenced) continue;
		const m = line.match(/^\s*(#{1,6})\s+(.*?)\s*#*\s*$/);
		if (m) slugs.push(slugger.slug(plain(m[2])));
	}
	cache.set(file, slugs);
	return slugs;
}

function pageFile(lang, path) {
	const clean = path.replace(/^\/+|\/+$/g, '');
	const parts = clean ? clean.split('/') : [];
	const base = join(docs, lang, ...parts);
	for (const candidate of [`${base}.mdx`, join(base, 'index.mdx')]) if (existsSync(candidate)) return candidate;
	return null;
}

let fixed = 0;
const problems = [];
for (const lang of process.argv.slice(2)) {
	for (const file of walk(join(docs, lang))) {
		const self = '/' + relative(join(docs, lang), file).replaceAll('\\', '/').replace(/(index)?\.mdx$/, '');
		let text = readFileSync(file, 'utf8');
		const replaced = text.replace(/(\]\(|href=")((?:\/[a-z]{2})?(\/[^)"#\s]*)?)#([^)"\s]+)(\)|")/g, (all, open, target, path, anchor, close) => {
			const targetPath = target ? target.replace(new RegExp(`^/${lang}`), '') : self;
			const enFile = pageFile('en', targetPath);
			const trFile = pageFile(lang, targetPath);
			if (!enFile || !trFile) return all;
			const index = headings(enFile).indexOf(decodeURIComponent(anchor));
			if (index < 0) {
				// Already a translated anchor?
				if (headings(trFile).includes(decodeURIComponent(anchor))) return all;
				problems.push(`${relative(docs, file)}: #${anchor} is not a heading of en${targetPath}`);
				return all;
			}
			const slug = headings(trFile)[index];
			if (headings(enFile).length !== headings(trFile).length) {
				problems.push(`${relative(docs, file)}: ${relative(docs, trFile)} has ${headings(trFile).length} headings, en has ${headings(enFile).length}`);
			}
			if (!slug) return all;
			if (slug !== anchor) fixed++;
			return `${open}${target}#${slug}${close}`;
		});
		if (replaced !== text) writeFileSync(file, replaced);
	}
}
console.log(`anchors rewritten: ${fixed}`);
for (const p of [...new Set(problems)]) console.log(`problem: ${p}`);
