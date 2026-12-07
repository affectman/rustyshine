import { defineCollection } from 'astro:content';
import { z } from 'astro/zod';
import { docsLoader, i18nLoader } from '@astrojs/starlight/loaders';
import { docsSchema, i18nSchema } from '@astrojs/starlight/schema';
import { rsStringNames } from './i18n-strings.mjs';

// Interface strings of our own components and sidebar groups. Every language file
// must carry all of them; scripts/i18n-status.mjs --strict checks that.
const rsStrings = z.object(Object.fromEntries(rsStringNames.map((name) => [name, z.string()]))).partial();

export const collections = {
	docs: defineCollection({ loader: docsLoader(), schema: docsSchema() }),
	i18n: defineCollection({ loader: i18nLoader(), schema: i18nSchema({ extend: rsStrings }) }),
};
