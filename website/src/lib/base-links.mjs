// Prefixes root-relative links in Markdown and MDX with the site's base, so the same pages
// build for the root of a domain (`/en/start/install/`) and for a subfolder such as GitHub
// Pages (`/rustyshine/en/start/install/`). Authors keep writing links from the language root.
//
// Astro renders Markdown with Sätteri, whose mdast plugins are plain objects with a visitor per
// node type. This one rewrites Markdown links and link definitions, and the `href` and `link`
// attributes of MDX elements (LinkCard, <a>). The links validator is a hast plugin, so it sees
// the rewritten links.

function rewriter(base) {
	const prefix = (base ?? '/').replace(/\/+$/, '');
	return (url) =>
		prefix && typeof url === 'string' && url.startsWith('/') && !url.startsWith('//') && !url.startsWith(`${prefix}/`)
			? prefix + url
			: url;
}

/** The same rewrite for a link that does not pass through Markdown, such as a hero action. */
export function withBase(url, base = import.meta.env.BASE_URL) {
	return rewriter(base)(url);
}

function baseLinksPlugin(base) {
	const fix = rewriter(base);
	const url = (node, ctx) => {
		const fixed = fix(node.url);
		if (fixed !== node.url) ctx.setProperty(node, 'url', fixed);
	};
	const attributes = (node, ctx) => {
		let changed = false;
		const next = node.attributes.map((attribute) => {
			if (attribute.type !== 'mdxJsxAttribute' || (attribute.name !== 'href' && attribute.name !== 'link')) return attribute;
			const fixed = fix(attribute.value);
			if (fixed === attribute.value) return attribute;
			changed = true;
			return { ...attribute, value: fixed };
		});
		// Sätteri cannot set `attributes` in place, so the element is replaced by a copy.
		if (changed) {
			ctx.replaceNode(node, {
				type: node.type,
				name: node.name,
				attributes: next,
				children: node.children ?? [],
			});
		}
	};
	return {
		name: 'rustyshine-base-links',
		// The hero actions of a splash page are frontmatter. Hero.astro adds the base itself;
		// this makes the links validator, which reads the same frontmatter, check them with it.
		before(_root, ctx) {
			const actions = ctx.data.astro?.frontmatter?.hero?.actions;
			if (!Array.isArray(actions)) return;
			for (const action of actions) {
				if (typeof action?.link === 'string') action.link = fix(action.link);
			}
		},
		link: url,
		definition: url,
		mdxJsxFlowElement: attributes,
		mdxJsxTextElement: attributes,
	};
}

/** An Astro integration that adds the plugin to the Sätteri processor when the site has a base. */
export default function baseLinks(base) {
	return {
		name: 'rustyshine-base-links',
		hooks: {
			'astro:config:setup': ({ config }) => {
				if (!base || base === '/') return;
				const processor = config.markdown.processor;
				if (processor?.name !== 'satteri' || !Array.isArray(processor.options?.mdastPlugins)) {
					throw new Error('rustyshine-base-links needs the Sätteri Markdown processor');
				}
				processor.options.mdastPlugins.push(baseLinksPlugin(base));
			},
		},
	};
}
