/** The language, the theme and the style of the interface. */

import { Monitor, Moon, Sparkles, SquareTerminal, Sun } from "lucide-react";
import type { AppLocale } from "../../i18n";
import { type ThemePreference, useTheme } from "../../lib/theme";
import { type Locale, tr } from "../../translations/translate.ts";

export function AppearanceSettings({ locale, setLocale }: { locale: Locale; setLocale: (locale: Locale) => void }) {
  const { preference: themePreference, setPreference: setThemePreference, uiStyle, setUiStyle } = useTheme();

  const themes: { id: ThemePreference; label: string; icon: React.ReactNode }[] = [
    { id: "dark", label: tr(locale, "Dark"), icon: <Moon size={14} /> },
    { id: "light", label: tr(locale, "Light"), icon: <Sun size={14} /> },
    { id: "system", label: tr(locale, "System"), icon: <Monitor size={14} /> },
  ];

  const languages: { code: AppLocale; label: string }[] = [
    { code: "en", label: "English" },
    { code: "es", label: "Español" },
  ];
  return (
    <>
      <div className="settings-group settings-preference-row">
        <div id="settings-language-label" className="settings-group-title">
          {tr(locale, "Interface language")}
        </div>
        <div className="settings-lang-grid" role="group" aria-labelledby="settings-language-label">
          {languages.map((lang) => {
            const active = locale === lang.code;
            return (
              <button
                key={lang.code}
                type="button"
                className={`settings-lang-card ${active ? "active" : ""}`}
                aria-pressed={active}
                onClick={() => setLocale(lang.code)}
              >
                {lang.label}
              </button>
            );
          })}
        </div>
      </div>

      <div className="settings-group settings-preference-row">
        <div id="settings-theme-label" className="settings-group-title">
          {tr(locale, "Theme")}
        </div>
        <div className="settings-lang-grid settings-theme-grid" role="group" aria-labelledby="settings-theme-label">
          {themes.map((theme) => {
            const active = themePreference === theme.id;
            return (
              <button
                key={theme.id}
                type="button"
                className={`settings-lang-card ${active ? "active" : ""}`}
                aria-pressed={active}
                onClick={() => setThemePreference(theme.id)}
              >
                {theme.icon}
                {theme.label}
              </button>
            );
          })}
        </div>
      </div>

      <div className="settings-group settings-preference-row">
        <div id="settings-style-label" className="settings-group-title">
          {tr(locale, "Style")}
        </div>
        <div className="settings-lang-grid" role="group" aria-labelledby="settings-style-label">
          {([
            { id: "modern", label: tr(locale, "Modern"), icon: <Sparkles size={14} /> },
            { id: "terminal", label: tr(locale, "Terminal"), icon: <SquareTerminal size={14} /> },
          ] as const).map((style) => {
            const active = uiStyle === style.id;
            return (
              <button
                key={style.id}
                type="button"
                className={`settings-lang-card ${active ? "active" : ""}`}
                aria-pressed={active}
                onClick={() => setUiStyle(style.id)}
              >
                {style.icon}
                {style.label}
              </button>
            );
          })}
        </div>
      </div>
    </>
  );
}
