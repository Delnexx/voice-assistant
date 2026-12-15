import { useEffect, useState } from "react";
import { useI18n, type Translate } from "../../lib/i18n";
import {
  getSpotifyCliStatus,
  loginSpotifyCli,
  setSpotifyClientId,
  type SpotifyCliStatus,
} from "../../lib/ipc";
import { Icon } from "../Icon";

function errorText(error: unknown, fallback: string): string {
  if (typeof error === "string" && error.trim()) return error;
  if (error instanceof Error && error.message.trim()) return error.message;
  return fallback;
}

function scriptLabel(source: SpotifyCliStatus["script_source"], t: Translate): string {
  if (source === "bundled") return t("Built-in", "Встроенный");
  if (source === "override") return t("Path from SPOTIFY_CLI_JS", "Путь из SPOTIFY_CLI_JS");
  if (source === "legacy") return t("Legacy ~/.spotify-cli", "Старый ~/.spotify-cli");
  return t("Not found", "Не найден");
}

function scriptBadge(source: SpotifyCliStatus["script_source"]): string {
  if (source === "bundled") return "is-app";
  if (source === "override") return "is-env";
  return "is-none";
}

function clientIdBadge(source: SpotifyCliStatus["client_id_source"]): string {
  if (source === "env") return "is-app";
  if (source === "config") return "is-env";
  return "is-none";
}

function clientIdLabel(source: SpotifyCliStatus["client_id_source"], t: Translate): string {
  if (source === "env") return t("Saved in .env", "Сохранён в .env");
  if (source === "config") return t("From config.json", "Из config.json");
  return t("Not set", "Не задан");
}

function authLabel(status: SpotifyCliStatus, t: Translate): string {
  if (!status.authorized) return t("Not authorized", "Не авторизован");
  if (status.needs_login) return t("Sign-in needs refresh", "Нужно обновить вход");
  return t("Connected", "Подключён");
}

function authBadge(status: SpotifyCliStatus): string {
  if (!status.authorized) return "is-none";
  if (status.needs_login) return "is-warn";
  return "is-app";
}

export default function SpotifyCliCard({
  onNotice,
}: {
  onNotice: (message: string) => void;
}) {
  const { t } = useI18n();
  const [status, setStatus] = useState<SpotifyCliStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const [draft, setDraft] = useState("");
  const [saving, setSaving] = useState(false);
  const [loggingIn, setLoggingIn] = useState(false);

  const load = () => {
    setLoading(true);
    void getSpotifyCliStatus()
      .then(setStatus)
      .catch(() =>
        onNotice(
          t(
            "Could not load Spotify CLI settings.",
            "Не удалось загрузить настройки Spotify CLI.",
          ),
        ),
      )
      .finally(() => setLoading(false));
  };

  useEffect(load, [onNotice, t]);

  const save = async () => {
    const value = draft.trim();
    if (!value) {
      onNotice(t("Enter a Spotify Client ID.", "Введите Spotify Client ID."));
      return;
    }
    setSaving(true);
    try {
      const next = await setSpotifyClientId(value);
      setDraft("");
      setStatus(next);
      onNotice(
        t(
          "Spotify Client ID saved to .env.",
          "Spotify Client ID сохранён в .env.",
        ),
      );
    } catch (error) {
      onNotice(
        errorText(
          error,
          t(
            "Could not save the Spotify Client ID.",
            "Не удалось сохранить Spotify Client ID.",
          ),
        ),
      );
    } finally {
      setSaving(false);
    }
  };

  const login = async () => {
    if (!status?.client_id_configured) {
      onNotice(
        t(
          "Save a Spotify Client ID first.",
          "Сначала сохраните Spotify Client ID.",
        ),
      );
      return;
    }
    setLoggingIn(true);
    onNotice(
      t(
        "Opening the browser to sign in to Spotify. Approve access and return to JARVIS.",
        "Открываю браузер для входа в Spotify. Подтвердите доступ и вернитесь в JARVIS.",
      ),
    );
    try {
      const next = await loginSpotifyCli();
      setStatus(next);
      onNotice(
        next.needs_login
          ? t(
              "Signed in, but Spotify did not grant all permissions. Check the permission list below.",
              "Вход выполнен, но Spotify выдал не все права. Проверьте список прав ниже.",
            )
          : t(
              "Spotify CLI authorized — you can start playing music.",
              "Spotify CLI авторизован — можно включать музыку.",
            ),
      );
    } catch (error) {
      onNotice(
        errorText(
          error,
          t(
            "Could not sign in to Spotify.",
            "Не удалось выполнить вход через Spotify.",
          ),
        ),
      );
    } finally {
      setLoggingIn(false);
    }
  };

  const busy = saving || loggingIn;

  return (
    <section className="glass-card p-5">
      <div className="mb-4 flex items-center gap-2.5">
        <span className="section-icon">
          <Icon name="volume" className="h-[17px] w-[17px]" />
        </span>
        <div>
          <h2 className="text-[15px] font-medium text-[#f3f4f6]">Spotify CLI</h2>
          <p className="text-[12px] text-[#9ca3af]">
            {t(
              "Built-in Spotify client: Client ID and OAuth sign-in",
              "Встроенный клиент Spotify: Client ID и OAuth-вход",
            )}
          </p>
        </div>
      </div>

      {loading ? (
        <p className="text-[12.5px] text-[#9ca3af]">{t("Loading...", "Загрузка...")}</p>
      ) : !status ? (
        <div className="empty-state">
          <Icon name="volume" className="h-6 w-6 text-[#9ca3af]" />
          <p>
            {t(
              "Could not get Spotify CLI status. Make sure JARVIS is running.",
              "Не удалось получить состояние Spotify CLI. Проверьте, что JARVIS запущен.",
            )}
          </p>
        </div>
      ) : (
        <div className="spotify-cli-stack">
          <div className="spotify-status-grid">
            <div className="spotify-status-item">
              <span className="spotify-status-label">{t("CLI script", "Скрипт CLI")}</span>
              <div className="flex flex-wrap items-center gap-2">
                <span className={`api-key-badge ${scriptBadge(status.script_source)}`}>
                  {scriptLabel(status.script_source, t)}
                </span>
                <span className="spotify-status-value" title={status.script_path}>
                  {status.script_source === "missing"
                    ? t("spotify_cli/spotify.mjs not found", "spotify_cli/spotify.mjs не найден")
                    : status.script_path}
                </span>
              </div>
            </div>
            <div className="spotify-status-item">
              <span className="spotify-status-label">
                {t("Authorization", "Авторизация")}
              </span>
              <div className="flex flex-wrap items-center gap-2">
                <span className={`api-key-badge ${authBadge(status)}`}>
                  {authLabel(status, t)}
                </span>
                <span className="spotify-status-value">
                  {status.authorized
                    ? status.needs_login
                      ? t(
                          "missing permissions or refresh token",
                          "не хватает прав или refresh-токена",
                        )
                      : t("token and permissions OK", "токен и права в порядке")
                    : t("token not saved yet", "токен ещё не сохранён")}
                </span>
              </div>
            </div>
          </div>

          <div className="api-key-row">
            <div className="api-key-head">
              <span className="list-icon">
                <Icon name="key" className="h-[15px] w-[15px]" />
              </span>
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-[13.5px] text-[#f3f4f6]">Spotify Client ID</span>
                  <span className={`api-key-badge ${clientIdBadge(status.client_id_source)}`}>
                    {clientIdLabel(status.client_id_source, t)}
                  </span>
                </div>
                <p className="mt-0.5 text-[12px] text-[#9ca3af]">
                  {t(
                    "App ID from the Spotify Developer Dashboard. No Client Secret needed — the CLI uses OAuth PKCE.",
                    "ID приложения из Spotify Developer Dashboard. Client Secret не нужен — CLI использует OAuth PKCE.",
                  )}
                </p>
              </div>
            </div>

            <form
              className="api-key-actions"
              onSubmit={(event) => {
                event.preventDefault();
                void save();
              }}
            >
              <input
                type="password"
                className="api-key-input"
                value={draft}
                onChange={(event) => setDraft(event.target.value)}
                placeholder={
                  status.client_id_configured
                    ? t(
                        "Client ID is set. Paste a new one to replace it",
                        "Client ID задан. Вставьте новый, чтобы заменить",
                      )
                    : t("Paste Spotify Client ID", "Вставьте Spotify Client ID")
                }
                autoComplete="off"
                spellCheck={false}
                aria-label={t("Spotify Client ID", "Spotify Client ID")}
                disabled={busy}
              />
              <button
                type="submit"
                className="btn-primary"
                disabled={!draft.trim() || busy}
              >
                {saving
                  ? t("Saving...", "Сохраняю...")
                  : t("Save to .env", "Сохранить в .env")}
              </button>
            </form>

            <div className="feature-actions spotify-cli-actions">
              <button
                type="button"
                className="btn-secondary"
                disabled={
                  !status.client_id_configured ||
                  status.script_source === "missing" ||
                  busy
                }
                onClick={() => void login()}
              >
                <Icon name="refresh" className="h-4 w-4" />
                {loggingIn
                  ? t("Waiting for browser sign-in...", "Ожидаю вход в браузере...")
                  : status.authorized && !status.needs_login
                    ? t("Sign in again", "Войти заново")
                    : t("Sign in with Spotify", "Войти через Spotify")}
              </button>
              {status.authorized && !status.needs_login && (
                <span className="spotify-auth-ok">
                  <Icon name="check" className="h-4 w-4" />
                  {t("Spotify API access confirmed", "Доступ к Spotify API подтверждён")}
                </span>
              )}
            </div>

            {status.authorized && status.missing_scopes.length > 0 && (
              <p className="spotify-warning">
                {t(
                  'The token is missing permissions: {scopes}. Click "Sign in with Spotify" to grant all required scopes.',
                  "В токене не хватает прав: {scopes}. Нажмите «Войти через Spotify», чтобы выдать все нужные scopes.",
                  { scopes: status.missing_scopes.join(", ") },
                )}
              </p>
            )}
            {status.authorized && !status.has_refresh_token && (
              <p className="spotify-warning">
                {t(
                  "The token has no refresh token — sign in again so JARVIS can renew access.",
                  "В токене нет refresh-токена — войдите заново, чтобы JARVIS мог продлевать доступ.",
                )}
              </p>
            )}
            {!status.authorized && (
              <p className="spotify-warning">
                {t(
                  'You are not signed in yet. Save a Client ID and click "Sign in with Spotify".',
                  "Вход ещё не выполнен. Сохраните Client ID и нажмите «Войти через Spotify».",
                )}
              </p>
            )}
          </div>
        </div>
      )}

      <p className="mt-4 text-[12px] leading-relaxed text-[#9ca3af]">
        {t("The Client ID is saved to", "Client ID сохраняется в")}{" "}
        <code>.env</code> {t("as", "как")} <code>SPOTIFY_CLIENT_ID</code>{" "}
        {t("and mirrored to", "и дублируется в")}{" "}
        <code>%APPDATA%\spotify-cli\config.json</code>
        {t(". Sign-in tokens stay in", ". Токены входа остаются в")}{" "}
        <code>%APPDATA%\spotify-cli\tokens.json</code>
        {t(
          ". In the Spotify Developer Dashboard, set the Redirect URI to",
          ". В Spotify Developer Dashboard укажите Redirect URI",
        )}{" "}
        <code>http://127.0.0.1:8890/callback</code>{" "}
        {t(
          "and add your account under User Management.",
          "и добавьте свой аккаунт в User Management.",
        )}
      </p>
    </section>
  );
}
