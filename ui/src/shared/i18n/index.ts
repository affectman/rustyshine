import messages from "./en.json";

/**
 * The panel is written in Russian: every `tr()` text is the Russian source, and each catalog maps
 * it to a language. English is built in, because the host writes its own errors and statuses in
 * English and the panel translates them back through it. The other catalogs (`<code>.json` next
 * to this file) are served by the host and loaded once, before the panel renders: only the one
 * the page speaks costs a request.
 */
const english: Record<string, string> = messages;
const russian = Object.fromEntries(
  Object.entries(english).map(([ru, en]) => [en, ru]),
);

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
let catalog: Record<string, string> = {};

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

export function tr(text: string) {
  if (language === "ru") return text;
  return catalog[text] ?? english[text] ?? text;
}

/** A known whole text in this language, whether it came in Russian or as the host's English. */
function known(text: string): string | undefined {
  if (language === "ru") return russian[text];
  if (language === "en") return english[text];
  const source = russian[text] ?? text;
  return catalog[source] ?? english[source];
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
    return tr("Трансляция") + " " + text.slice("Трансляция ".length);
  const at = text.indexOf(": ");
  return at > 0
    ? (known(text.slice(0, at)) ?? text.slice(0, at)) +
        ": " +
        diagnostic(text.slice(at + 2))
    : text;
}
