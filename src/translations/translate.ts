import { es, type Text } from "./es.ts";

export type Locale = "en" | "es";
export type { Text };

/** Values for the `{name}` gaps of a text. */
export type TextValues = Record<string, unknown>;
export type Translate = (text: Text, values?: TextValues) => string;

/**
 * The text in the user's language. Texts are written in English in the code and their Spanish is
 * in `es.ts`; a text that is missing there does not compile. When one English text has several
 * Spanish ones, a mark tells them apart and is never shown: `All##feminine`.
 */
export function tr(locale: Locale, text: Text, values?: TextValues): string {
  const words = locale === "es" ? es[text] : text.replace(/##[a-z]+$/, "");
  if (!values) return words;
  return words.replace(/(?<!\{)\{(\w+)\}/g, (gap, name: string) =>
    Object.hasOwn(values, name) ? String(values[name]) : gap);
}

export function translator(locale: Locale): Translate {
  return (text, values) => tr(locale, text, values);
}
