import { useMemo, useState } from "react";
import { LANGUAGES, normalizeLanguage, useI18n, type AppLanguage } from "../../lib/i18n";
import type { JarvisSettings } from "../../lib/ipc";
import { Icon } from "../Icon";

function matchesQuery(query: string, option: (typeof LANGUAGES)[number]): boolean {
  const normalized = query.trim().toLowerCase();
  if (!normalized) return true;
  const haystack = [
    option.name,
    option.nativeName,
    option.region,
    option.code,
    option.sample,
    ...option.keywords,
  ]
    .join(" ")
    .toLowerCase();
  return normalized.split(/\s+/).every((token) => haystack.includes(token));
}

export default function LanguageTab({
  settings,
  onSave,
  onNotice,
}: {
  settings: JarvisSettings;
  onSave: (settings: JarvisSettings) => Promise<void>;
  onNotice: (message: string) => void;
}) {
  const { t, language } = useI18n();
  const [query, setQuery] = useState("");
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({});
  const [saving, setSaving] = useState<AppLanguage | null>(null);
  const selected = normalizeLanguage(settings.language ?? language);

  const filtered = useMemo(
    () => LANGUAGES.filter((option) => matchesQuery(query, option)),
    [query],
  );
  const regions = useMemo(() => {
    const grouped = new Map<string, typeof LANGUAGES>();
    for (const option of filtered) {
      const list = grouped.get(option.region) ?? [];
      list.push(option);
      grouped.set(option.region, list);
    }
    return [...grouped.entries()];
  }, [filtered]);

  const allCollapsed =
    regions.length > 0 && regions.every(([region]) => collapsed[region]);

  const toggleRegion = (region: string) => {
    setCollapsed((current) => ({ ...current, [region]: !current[region] }));
  };

  const toggleAll = () => {
    if (allCollapsed) {
      setCollapsed({});
      return;
    }
    const next: Record<string, boolean> = {};
    for (const [region] of regions) next[region] = true;
    setCollapsed(next);
  };

  const choose = async (code: AppLanguage) => {
    if (code === selected || saving) return;
    setSaving(code);
    try {
      await onSave({ ...settings, language: code });
      const option = LANGUAGES.find((item) => item.code === code);
      onNotice(
        t(
          "Interface language changed to {language}.",
          "Язык интерфейса изменён на {language}.",
          { language: option?.nativeName ?? code },
        ),
      );
    } catch {
      onNotice(t("Could not save the language.", "Не удалось сохранить язык."));
    } finally {
      setSaving(null);
    }
  };

  return (
    <div className="settings-stack">
      <section className="glass-card p-5">
        <div className="mb-4 flex items-center gap-2.5">
          <span className="section-icon">
            <Icon name="globe" className="h-[17px] w-[17px]" />
          </span>
          <div>
            <h2 className="text-[15px] font-medium text-[#f3f4f6]">
              {t("Language", "Язык")}
            </h2>
            <p className="text-[12px] text-[#9ca3af]">
              {t(
                "Interface language, assistant replies, and voice commands adapt to your choice.",
                "Язык интерфейса, ответы ассистента и голосовые команды подстраиваются под выбранный язык.",
              )}
            </p>
          </div>
        </div>

        <div className="mcp-search-bar">
          <input
            className="field-input"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={t(
              "Search languages by name, region, or code...",
              "Поиск языков по названию, региону или коду...",
            )}
            aria-label={t("Search languages", "Поиск языков")}
            spellCheck={false}
          />
          <button
            type="button"
            className="btn-secondary"
            onClick={toggleAll}
            disabled={regions.length === 0}
          >
            <Icon name={allCollapsed ? "chevronDown" : "chevronRight"} className="h-4 w-4" />
            {allCollapsed
              ? t("Expand all", "Развернуть все")
              : t("Collapse all", "Свернуть все")}
          </button>
        </div>

        {regions.length === 0 ? (
          <div className="empty-state">
            <Icon name="globe" className="h-6 w-6 text-[#9ca3af]" />
            <p>
              {t(
                "No languages match your search.",
                "По запросу не найдено ни одного языка.",
              )}
            </p>
          </div>
        ) : (
          <div className="language-groups">
            {regions.map(([region, options]) => {
              const isCollapsed = Boolean(collapsed[region]);
              return (
                <div key={region} className="language-group">
                  <button
                    type="button"
                    className="language-group-head"
                    onClick={() => toggleRegion(region)}
                    aria-expanded={!isCollapsed}
                  >
                    <Icon
                      name={isCollapsed ? "chevronRight" : "chevronDown"}
                      className="h-4 w-4"
                    />
                    <span className="language-group-title">
                      {t(region, region === "North America" ? "Северная Америка" : "Европа")}
                    </span>
                    <span className="language-group-count">{options.length}</span>
                  </button>
                  {!isCollapsed && (
                    <div className="language-list">
                      {options.map((option) => {
                        const active = option.code === selected;
                        const busy = saving === option.code;
                        return (
                          <button
                            key={option.code}
                            type="button"
                            className={`language-row ${active ? "is-selected" : ""}`}
                            onClick={() => void choose(option.code)}
                            disabled={saving !== null}
                            aria-pressed={active}
                          >
                            <span className="language-radio" aria-hidden="true">
                              {active && <span />}
                            </span>
                            <span className="min-w-0 flex-1 text-left">
                              <span className="language-row-head">
                                <span className="language-name">{option.name}</span>
                                <span className="api-key-badge is-env">{option.code}</span>
                                {active && (
                                  <span className="api-key-badge is-app">
                                    {t("Selected", "Выбран")}
                                  </span>
                                )}
                              </span>
                              <span className="language-meta">
                                {option.nativeName} · {option.sample}
                              </span>
                            </span>
                            {busy ? (
                              <span className="language-saving">
                                {t("Saving...", "Сохраняю...")}
                              </span>
                            ) : (
                              active && (
                                <Icon name="check" className="h-4 w-4 text-[#8be9ff]" />
                              )
                            )}
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}

        <p className="mt-4 text-[12px] leading-relaxed text-[#9ca3af]">
          {t(
            "English (American) is the default. Russian switches the whole interface and the assistant prompt; more international languages can be added to the same searchable list.",
            "English (American) используется по умолчанию. Русский переключает весь интерфейс и системный промпт ассистента; список можно расширять другими языками.",
          )}
        </p>
      </section>
    </div>
  );
}
