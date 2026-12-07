// @ts-check
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import starlightLinksValidator from 'starlight-links-validator';
import { defaultLocale, locales } from './src/locales.mjs';
import { sidebar } from './src/sidebar.mjs';
import baseLinks from './src/lib/base-links.mjs';

// DOCS_SITE is the public origin (canonical links, sitemap), DOCS_BASE the folder the site
// lives in: GitHub Pages serves it from https://affectman.github.io/rustyshine/. Local
// builds leave both unset and the site sits at the root.
const site = process.env.DOCS_SITE || undefined;
const base = process.env.DOCS_BASE || '/';

export default defineConfig({
	site,
	base,
	trailingSlash: 'always',
	integrations: [
		// Pages link from the language root (/en/...); this adds the base in front.
		baseLinks(base),
		starlight({
			title: 'Rustyshine',
			logo: { src: './src/assets/mark.svg', alt: 'Rustyshine' },
			favicon: '/favicon.svg',
			defaultLocale,
			locales,
			sidebar: sidebar(),
			customCss: ['./src/styles/fonts.css', './src/styles/theme.css'],
			components: {
				Banner: './src/components/Banner.astro',
				Hero: './src/components/Hero.astro',
				SiteTitle: './src/components/SiteTitle.astro',
			},
			social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/affectman/rustyshine' }],
			editLink: { baseUrl: 'https://github.com/affectman/rustyshine/edit/main/website/' },
			lastUpdated: false,
			credits: false,
			expressiveCode: {
				themes: ['github-dark-default', 'github-light-default'],
				styleOverrides: {
					borderRadius: '10px',
					borderColor: 'var(--rs-line)',
					codeFontFamily: 'var(--__sl-font-mono)',
					frames: { shadowColor: 'transparent' },
				},
			},
			plugins: [
				starlightLinksValidator({
					// A partial translation may link to pages that still fall back to English.
					errorOnFallbackPages: false,
					// An English page must not link into the Russian tree, and so on.
					errorOnInconsistentLocale: true,
				}),
			],
		}),
	],
	vite: {
		server: {
			// The fonts are the panel's own subsets in ui/src/app/fonts.
			fs: { allow: [fileURLToPath(new URL('..', import.meta.url))] },
		},
	},
});
