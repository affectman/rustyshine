import messages from "./en.json";
const english: Record<string, string> = messages;
const russian = Object.fromEntries(
  Object.entries(english).map(([ru, en]) => [en, ru]),
);
export const language =
  localStorage.getItem("rustyshine-language") ||
  (navigator.language.startsWith("ru") ? "ru" : "en");
export function tr(text: string) {
  return language === "en" ? (english[text] ?? text) : text;
}
export function diagnostic(text: string): string {
  if (!text) return text;
  const translations = language === "en" ? english : russian;
  if (translations[text]) return translations[text];
  if (language === "en" && text.startsWith("Трансляция "))
    return "Streaming " + text.slice("Трансляция ".length);
  const at = text.indexOf(": ");
  return at > 0
    ? (translations[text.slice(0, at)] ?? text.slice(0, at)) +
        ": " +
        diagnostic(text.slice(at + 2))
    : text;
}
