# Spotify CLI (встроен в JARVIS)

> Скрипт теперь входит в проект: `spotify_cli/spotify.mjs`. JARVIS запускает
> именно его (старый `%USERPROFILE%\.spotify-cli\spotify.mjs` используется
> только как fallback, если встроенный файл недоступен). Конфиг и токены
> по-прежнему лежат в `%APPDATA%\spotify-cli`.
>
> В desktop-приложении открой **Настройки → API-ключи → Spotify CLI**:
> вставь Client ID (он сохранится в `.env` как `SPOTIFY_CLIENT_ID` и в
> `config.json`) и нажми **«Войти через Spotify»**. Client Secret не нужен.
> Redirect URI в Spotify Developer Dashboard: `http://127.0.0.1:8890/callback`.
>
> Для непрерывного воспроизведения после подборки (`build-set`) CLI создаёт
> или обновляет приватный плейлист **JARVIS Mix** и запускает его как контекст,
> чтобы Spotify продолжил autoplay после последнего трека. Для этого нужен
> scope `playlist-modify-private` — после обновления один раз нажми
> **«Войти заново»** в настройках Spotify CLI.

Поиск и управление воспроизведением через **Spotify Web API**.
OAuth 2.0 Authorization Code + PKCE, client secret не нужен. Токены лежат локально в
`%APPDATA%\spotify-cli\tokens.json`, Client ID — в `%APPDATA%\spotify-cli\config.json`.

## 1. Создать приложение (один раз, ~1 минута)

1. Открой https://developer.spotify.com/dashboard и войди под своим аккаунтом.
2. **Create app**:
   - App name: любое (например `local-cli`)
   - Redirect URI: `http://127.0.0.1:8890/callback`
   - APIs: **Web API**
3. Сохрани, открой приложение → **Settings**:
   - Скопируй **Client ID**
   - В **User Management** добавь свой Spotify-аккаунт (имя + email) — без этого приложение
     в Development Mode не пустит на авторизацию.
4. Убедись, что в Spotify-аккаунте есть **Premium** (Web API не даёт управлять
   воспроизведением на Free).

> Порт по умолчанию — `8890` (занят 8888). Сменить можно переменной окружения
> `SPOTIFY_REDIRECT_PORT` и обновить Redirect URI в дашборде.
> Если дашборд не принимает `127.0.0.1`, используй `http://localhost:8890/callback`.

## 2. Авторизоваться

```powershell
node spotify.mjs login --client-id <CLIENT_ID>
```

Откроется браузер, после подтверждения токен сохранится. Сервер слушает только
`127.0.0.1:8890`, наружу ничего не торчит.

## 3. Использовать

```powershell
node spotify.mjs search "Sample Artist Sample Track"
node spotify.mjs pick   "Sample Artist Sample Album"         # что выберется, без запуска
node spotify.mjs play   "Sample Artist Sample Track"
node spotify.mjs play   "запрос" --index 2
node spotify.mjs play   "альбом Sample Artist Sample Album"   # нечёткий поиск, альбом
node spotify.mjs play   "запрос" --album                        # всегда альбомом
node spotify.mjs play   "sample artist" --different             # другой трек, не прошлый
node spotify.mjs play-uri spotify:album:5dABmDwage8L9rZ4SFpMVM
node spotify.mjs pause
node spotify.mjs resume
node spotify.mjs next
node spotify.mjs current
node spotify.mjs devices
node spotify.mjs whoami
```

Или короче, через обёртку:

```powershell
.\sp.cmd play "Sample Artist Sample Track"
```

## Как это работает

- `login` → PKCE-челлендж, браузер, локальный callback, обмен кода на токен.
- Каждый вызов → access token (авто-обновление через refresh token).
- `play` → `GET /search` (треки + альбомы), нечёткий выбор: слова запроса сравниваются с
  названием (вес выше), основным исполнителем, фитами и альбомом (транслит, опечатки).
  Ремиксы, каверы, karaoke, sped up / nightcore и «минуса» получают штраф и не выигрывают
  у оригинала, если о них не просили («ремикс …» → штрафа нет).
  Запуск — `PUT /me/player/play` с `context_uri` + `offset`.
  Именно такой способ оказался рабочим: вариант с `uris: [...]` этот десктопный клиент
  молча игнорирует (отвечает `204`, но не играет).
- Если исполнитель явно назван, а Spotify его не вернул в выдаче (бывает с «sample artist track»),
  CLI находит артиста отдельно и берёт его популярный трек — но только когда найденный трек
  не покрывает слово запроса, которое закрывает этот артист. `/artists/{id}/top-tracks` отдаёт
  `403`, поэтому популярный трек берётся из `search?q=artist:<имя>`.
- `play --different` — для «включи другую песню»: последние треки хранятся в
  `%APPDATA%\spotify-cli\recent.json`, выдача фильтруется по ним, а для названного
  исполнителя берётся его следующий по популярности трек. Поэтому повторное
  «ещё другую» не возвращает тот же трек.
- `node test_pick.mjs` проверяет выбор результата без запуска воспроизведения.
  Личные регрессионные кейсы кладутся в gitignored `test_pick.local.mjs`
  (`export default [["запрос", "ожидаемый фрагмент"], ...]`).
- Если клиент «спит» и API не может его разбудить — fallback: локальное открытие
  `spotify:track:<id>` (это гарантированно стартует воспроизведение).
- Команды `pause/resume/next/prev` отвечают `200` с plain-text токеном без JSON —
  парсер это учитывает.
- Устройство должно быть живо: приложение Spotify запущено (или телефон/веб-плеер).

## Ограничения

- Нужен Premium для `play/pause/next/prev`.
- Development Mode: до 25 добавленных пользователей.
- Токены — обычные файлы в профиле пользователя; не коммить и не шарить.
