import { useEffect, useState } from "react";
import { useI18n, type Translate } from "../../lib/i18n";
import { listApiKeys, setApiKey, type ApiKeyStatus } from "../../lib/ipc";
import { Icon } from "../Icon";
import SpotifyCliCard from "./SpotifyCliCard";

function sourceLabel(source: ApiKeyStatus["source"], t: Translate): string {
  if (source === "app") return t("Saved in JARVIS", "Сохранён в JARVIS");
  if (source === "env") return t("From environment / .env", "Из окружения / .env");
  return t("Not set", "Не задан");
}

export default function ApiKeysTab({
  onNotice,
}: {
  onNotice: (message: string) => void;
}) {
  const { t } = useI18n();
  const [keys, setKeys] = useState<ApiKeyStatus[]>([]);
  const [loading, setLoading] = useState(true);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [saving, setSaving] = useState<string | null>(null);

  const load = () => {
    setLoading(true);
    void listApiKeys()
      .then(setKeys)
      .catch(() => onNotice(t("Could not load API keys.", "Не удалось загрузить API-ключи.")))
      .finally(() => setLoading(false));
  };

  useEffect(load, [onNotice, t]);

  const save = async (key: ApiKeyStatus) => {
    const value = (drafts[key.id] ?? "").trim();
    if (!value) {
      onNotice(t("Enter a key.", "Введите ключ."));
      return;
    }
    setSaving(key.id);
    try {
      await setApiKey(key.id, value);
      setDrafts((current) => ({ ...current, [key.id]: "" }));
      load();
      onNotice(t("{label}: key saved.", "{label}: ключ сохранён.", { label: key.label }));
    } catch {
      onNotice(
        t(
          "Could not save the {label} key.",
          "Не удалось сохранить ключ {label}.",
          { label: key.label },
        ),
      );
    } finally {
      setSaving(null);
    }
  };

  const remove = async (key: ApiKeyStatus) => {
    if (
      !window.confirm(
        t(
          "Delete the saved {label} key?",
          "Удалить сохранённый ключ {label}?",
          { label: key.label },
        ),
      )
    ) {
      return;
    }
    setSaving(key.id);
    try {
      await setApiKey(key.id, "");
      load();
      onNotice(t("{label}: key deleted.", "{label}: ключ удалён.", { label: key.label }));
    } catch {
      onNotice(
        t(
          "Could not delete the {label} key.",
          "Не удалось удалить ключ {label}.",
          { label: key.label },
        ),
      );
    } finally {
      setSaving(null);
    }
  };

  return (
    <div className="settings-stack">
      <section className="glass-card p-5">
      <div className="mb-4 flex items-center gap-2.5">
        <span className="section-icon">
          <Icon name="key" className="h-[17px] w-[17px]" />
        </span>
        <div>
          <h2 className="text-[15px] font-medium text-[#f3f4f6]">
            {t("API keys", "API-ключи")}
          </h2>
          <p className="text-[12px] text-[#9ca3af]">
            {t(
              "Keys are stored locally and encrypted with Windows DPAPI",
              "Ключи хранятся локально и шифруются Windows DPAPI",
            )}
          </p>
        </div>
      </div>

      {loading ? (
        <p className="text-[12.5px] text-[#9ca3af]">{t("Loading...", "Загрузка...")}</p>
      ) : keys.length === 0 ? (
        <div className="empty-state">
          <Icon name="key" className="h-6 w-6 text-[#9ca3af]" />
          <p>
            {t(
              "Keys are unavailable. Make sure JARVIS is running.",
              "Ключи недоступны. Проверьте, что JARVIS запущен.",
            )}
          </p>
        </div>
      ) : (
        <div className="grid gap-3 lg:grid-cols-2">
          {keys.map((key) => {
            const draft = drafts[key.id] ?? "";
            const busy = saving === key.id;
            return (
              <div key={key.id} className="api-key-row">
                <div className="api-key-head">
                  <span className="list-icon">
                    <Icon name="key" className="h-[15px] w-[15px]" />
                  </span>
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-[13.5px] text-[#f3f4f6]">{key.label}</span>
                      <span className={`api-key-badge is-${key.source}`}>
                        {sourceLabel(key.source, t)}
                      </span>
                    </div>
                    <p className="mt-0.5 text-[12px] text-[#9ca3af]">{key.description}</p>
                  </div>
                </div>
                <form
                  className="api-key-actions"
                  onSubmit={(event) => {
                    event.preventDefault();
                    void save(key);
                  }}
                >
                  <input
                    type="password"
                    className="api-key-input"
                    value={draft}
                    onChange={(event) =>
                      setDrafts((current) => ({
                        ...current,
                        [key.id]: event.target.value,
                      }))
                    }
                    placeholder={
                      key.configured
                        ? t(
                            "Key is set. Paste a new one to replace it",
                            "Ключ задан. Вставьте новый, чтобы заменить",
                          )
                        : t("Paste API key", "Вставьте API-ключ")
                    }
                    autoComplete="off"
                    spellCheck={false}
                    aria-label={t("{label}: API key", "{label}: API-ключ", {
                      label: key.label,
                    })}
                  />
                  <button
                    type="submit"
                    className="btn-primary"
                    disabled={!draft.trim() || busy}
                  >
                    {busy ? t("Saving...", "Сохраняю...") : t("Save", "Сохранить")}
                  </button>
                  {key.source === "app" && (
                    <button
                      type="button"
                      className="api-key-remove"
                      disabled={busy}
                      onClick={() => void remove(key)}
                    >
                      {t("Delete", "Удалить")}
                    </button>
                  )}
                </form>
              </div>
            );
          })}
        </div>
      )}

      <p className="mt-4 text-[12px] leading-relaxed text-[#9ca3af]">
        {t(
          "A key from settings takes priority over",
          "Ключ из настроек имеет приоритет над",
        )}{" "}
        <code>.env</code>
        {t(
          "; changes apply immediately. The",
          "; изменения применяются сразу. Файл",
        )}{" "}
        <code>data/secrets.dat</code>{" "}
        {t(
          "file is encrypted with DPAPI and accessible only to the current Windows user. The interface shows only whether a key is set, not the key itself.",
          "зашифрован DPAPI и доступен только текущему пользователю Windows. В интерфейсе показывается только факт наличия ключа, не сам ключ.",
        )}
      </p>
      </section>
      <SpotifyCliCard onNotice={onNotice} />
    </div>
  );
}
