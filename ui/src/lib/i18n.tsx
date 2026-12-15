import { createContext, useContext, useMemo, type ReactNode } from "react";

export type AppLanguage = "en-US" | "ru-RU";

export interface LanguageOption {
  code: AppLanguage;
  name: string;
  nativeName: string;
  region: string;
  sample: string;
  keywords: string[];
}

/**
 * Supported interface languages. `name` and `region` are English source
 * strings translated through `t()`; `nativeName` and `sample` are always shown
 * in the target language so the list is searchable in any locale.
 */
export const LANGUAGES: LanguageOption[] = [
  {
    code: "en-US",
    name: "English (American)",
    nativeName: "English (American)",
    region: "North America",
    sample: "Play some music",
    keywords: ["english", "american", "usa", "us", "united states", "en", "en-us"],
  },
  {
    code: "ru-RU",
    name: "Russian",
    nativeName: "Русский",
    region: "Europe",
    sample: "Включи музыку",
    keywords: ["russian", "russia", "ru", "ru-ru", "русский", "россия"],
  },
];

export const DEFAULT_LANGUAGE: AppLanguage = "en-US";

export function normalizeLanguage(value: unknown): AppLanguage {
  const raw = String(value ?? "")
    .trim()
    .toLowerCase()
    .replace("_", "-");
  if (raw === "ru" || raw === "ru-ru" || raw.startsWith("ru-")) return "ru-RU";
  return "en-US";
}

export type Translate = (
  en: string,
  ru: string,
  vars?: Record<string, string | number>,
) => string;

interface I18nContextValue {
  language: AppLanguage;
  t: Translate;
}

const I18nContext = createContext<I18nContextValue>({
  language: DEFAULT_LANGUAGE,
  t: (en, _ru, vars) => interpolate(en, vars),
});

function interpolate(text: string, vars?: Record<string, string | number>): string {
  if (!vars) return text;
  let result = text;
  for (const [key, value] of Object.entries(vars)) {
    result = result.replaceAll(`{${key}}`, String(value));
  }
  return result;
}

export function I18nProvider({
  language,
  children,
}: {
  language?: string | null;
  children: ReactNode;
}) {
  const value = useMemo<I18nContextValue>(() => {
    const normalized = normalizeLanguage(language);
    return {
      language: normalized,
      t: (en, ru, vars) => interpolate(normalized === "ru-RU" ? ru : en, vars),
    };
  }, [language]);
  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}
