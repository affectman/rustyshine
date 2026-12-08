# Rustyshine documentation

The documentation site, built with [Astro Starlight](https://starlight.astro.build/). English is the source language; Russian, Chinese (Simplified), Japanese, Spanish and German are translations.

```bash
npm ci
npm run dev       # http://localhost:4321
npm run check     # the reference against the code, translations, the build and a link check
npm run preview   # the built site
```

It needs Node.js 22.23.4 or later, the minimum of Astro 7.4. Building the host itself needs only Node.js 22.12 or later.

The published site lives at https://affectman.github.io/rustyshine/ and is deployed by `.github/workflows/pages.yml`. A build for a subfolder sets `DOCS_SITE` (the origin, for example `https://affectman.github.io`) and `DOCS_BASE` (the folder, for example `/rustyshine/`); a local build needs neither.

A translation keeps the English `#anchors` in its links; `node scripts/sync-anchors.mjs zh ja es de` then turns them into the anchors of the translated headings.

How to add a page, describe a setting, add a language and update the screenshots is on the site page "Developers → Docs and translations" (`src/content/docs/en/dev/docs.mdx`).
