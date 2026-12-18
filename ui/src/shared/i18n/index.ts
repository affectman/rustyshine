import english from "./en.json";
import russian from "./ru.json";

/**
 * Every text of the panel has a stable id, `<area>.<name>` (`games.edit`), and each catalog
 * next to this file maps the ids to one language. Russian and English are built in: the panel
 * draws them without a request, and the host writes its own errors and statuses in English (and
 * some panel texts in Russian), which the panel looks up by their whole text. The other catalogs
 * (`<code>.json`) are served by the host and loaded once, before the panel renders: only the one
 * the page speaks costs a request.
 *
 * A new text goes into all six catalogs under one id; `tr` takes only ids that `en.json` has, so
 * a mistyped or missing id fails the build.
 */
export type MessageId = keyof typeof english;

const en: Record<MessageId, string> = english;
const ru: Record<MessageId, string> = russian;

/** The id of a whole text, by its English or its Russian wording. A repeated text keeps its last id. */
const byEnglish = new Map(Object.entries(en).map(([id, text]) => [text, id as MessageId]));
const byRussian = new Map(Object.entries(ru).map(([id, text]) => [text, id as MessageId]));

/** The panel's languages, as the documentation site has them: code and the language's own name. */
export const languages = [
  ["ru", "Русский"],
  ["en", "English"],
  ["de", "Deutsch"],
  ["es", "Español"],
  ["ja", "日本語"],
  ["zh", "简体中文"],
] as const;

export type Language = (typeof languages)[number][0];

const codes: readonly string[] = languages.map(([code]) => code);

function stored(): string | null {
  try {
    return localStorage.getItem("rustyshine-language");
  } catch {
    // Without storage the browser's language decides.
    return null;
  }
}

/** A saved choice first, then the browser's languages in order, then English. */
export function pick(saved: string | null, browser: readonly string[]): Language {
  if (saved && codes.includes(saved)) return saved as Language;
  for (const tag of browser) {
    const primary = tag.toLowerCase().split(/[-_]/)[0];
    if (codes.includes(primary)) return primary as Language;
  }
  return "en";
}

export const language: Language = pick(
  stored(),
  navigator.languages?.length ? navigator.languages : [navigator.language],
);

/** The loaded catalog of a language other than Russian and English. */
let catalog: Partial<Record<MessageId, string>> = {};

/**
 * Loads the catalog of the page's language. A catalog that cannot be loaded (an older host, a
 * network error) leaves the panel in English rather than blank.
 */
export async function loadLanguage(): Promise<void> {
  if (language === "ru" || language === "en") return;
  try {
    const response = await fetch(`/i18n/${language}.json`);
    if (response.ok) catalog = await response.json();
  } catch {
    // English stands in for the missing catalog.
  }
}

/** The text of `id` in the page's language. */
export function tr(id: MessageId): string {
  if (language === "ru") return ru[id];
  return catalog[id] ?? en[id];
}

/**
 * A panel text the host sends in Russian (a preset's name, a row of the encoder test), in the
 * page's language. A text the catalogs do not know stays as it came.
 */
export function trHost(text: string): string {
  const id = byRussian.get(text);
  return id ? tr(id) : text;
}

function isMessageId(text: string): text is MessageId {
  return Object.hasOwn(en, text);
}

/**
 * What the settings search looks in: a text in the page's language and in Russian, so the
 * panel's own source words find it in every language. Anything else (an encoder's name) as is.
 */
export function searchText(key: string): string {
  return isMessageId(key) ? tr(key) + " " + ru[key] : key;
}

/** A catalog text with `{name}` slots, as a pattern that finds their values in a host text. */
type Template = { id: MessageId; pattern: RegExp; names: string[] };

const SLOT = /\{(\w+)\}/g;

function templates(texts: Record<MessageId, string>): Template[] {
  const found: { template: Template; fixed: number }[] = [];
  for (const [id, text] of Object.entries(texts) as [MessageId, string][]) {
    const names = [...text.matchAll(SLOT)].map((slot) => slot[1]);
    const fixed = text.replace(SLOT, "").replace(/\s/g, "").length;
    // With little of its own (`{value} %`, `driver {value}`) a template would match any text
    // that starts or ends like it, such as a piece of an error. Three values or more are a
    // label with a shape of its own, such as a display mode.
    if (!names.length || (fixed < 12 && names.length < 3)) continue;
    const source = text
      .split(SLOT)
      .map((part, at) => (at % 2 ? "(.+?)" : part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")))
      .join("");
    found.push({ template: { id, pattern: new RegExp(`^${source}$`, "s"), names }, fixed });
  }
  // The most specific wording first.
  return found.sort((a, b) => b.fixed - a.fixed).map(({ template }) => template);
}

const englishTemplates = templates(en);
const russianTemplates = templates(ru);

/** A text the host built from a catalog wording with values, such as a display's name. */
function filled(text: string, from: Template[], to: (id: MessageId) => string): string | undefined {
  for (const { id, pattern, names } of from) {
    const values = pattern.exec(text);
    if (!values) continue;
    return names.reduce((out, name, at) => out.split(`{${name}}`).join(values[at + 1]), to(id));
  }
  return undefined;
}

/** A known whole text in this language, whether it came in Russian or as the host's English. */
function known(text: string): string | undefined {
  if (language === "ru") {
    const id = byEnglish.get(text);
    return id ? ru[id] : filled(text, englishTemplates, (id) => ru[id]);
  }
  if (language === "en") {
    const id = byRussian.get(text);
    return id ? en[id] : filled(text, russianTemplates, (id) => en[id]);
  }
  const id = byEnglish.get(text) ?? byRussian.get(text);
  const here = (id: MessageId) => catalog[id] ?? en[id];
  return id
    ? here(id)
    : (filled(text, englishTemplates, here) ?? filled(text, russianTemplates, here));
}

/**
 * A message from the host: its English errors and statuses, or a Russian text from older
 * builds, translated as a whole or link by link of an `outer: inner` chain.
 */
export function diagnostic(text: string): string {
  if (!text) return text;
  const whole = known(text);
  if (whole) return whole;
  if (language !== "ru" && text.startsWith("Трансляция "))
    return tr("common.streaming") + " " + text.slice("Трансляция ".length);
  const at = text.indexOf(": ");
  return at > 0
    ? (known(text.slice(0, at)) ?? text.slice(0, at)) +
        ": " +
        diagnostic(text.slice(at + 2))
    : text;
}
