# JARVIS — голосовой ассистент на Rust

Локальный голосовой ассистент для Windows: микрофон → GigaAM-v4 (ru/en) → DeepSeek V4.1 Flash
(через OpenCode Go) → Supertonic/Silero/Piper → динамики. С фоновым wake word: скажи
«Джарвис» (или любую свою фразу) — и следующая фраза сразу уходит в обработку,
без Enter. С инструментами: поиск в сети, погода, запуск программ, музыка через
Spotify CLI.

Всё на Rust. Python-версия на Pipecat осталась в `C:\Users\YourName\pipecat`
как запасной вариант и для экспериментов.

## Быстрый старт

```powershell
cd C:\Users\YourName\jarvis-rs
cargo run --release
```

Или двойным кликом `run.cmd`.

Управление: скажи **«Джарвис»** — ассистент проснётся и примет следующую фразу
без Enter. После ответа можно продолжить говорить без wake word
(`CONTINUOUS_CHAT=1`). **Enter** остаётся ручным режимом: начать говорить / стоп.
Пока ассистент говорит, **Enter / Space / Esc** или голосом **«Джарвис, стоп» /
«стоп»** прерывают ответ мгновенно. **Q** — выход; **Esc** — отмена ожидания
команды.

## Wake word (фоновое прослушивание)

Wake word работает всегда, пока открыт голосовой цикл. Микрофон открывается
один раз в отдельном потоке, поэтому перезапуска записи после каждого ответа нет.

Как это устроено:

1. `cpal` непрерывно пишет 16 кГц моно.
2. WebRTC VAD режет поток на фразы (старт после 60 мс речи, конец после
   `WAKE_SILENCE_MS` тишины).
3. Закрытый сегмент целиком уходит в **GigaAM-v4 e2e RNN-T** (ru/en). Никакого
   потокового распознавания и промежуточных подсказок нет: текст появляется
   только после паузы.
4. Если в тексте есть wake word, команда сразу уходит в LLM. Если сказано
   только wake word, ассистент ждёт следующую фразу.
5. Whisper не используется; Qwen3-ASR остаётся только аварийным fallback.

Слова не зашиты в акустическую модель: `WAKE_WORDS` — обычный список фраз.
`Джарвис` и `Jarvis` сравниваются после транслитерации, поэтому неважно, как
GigaAM запишет имя — кириллицей или латиницей. Опечатка в один символ
допускается, но короткие слова должны совпадать точно.

```ini
WAKE_ENABLED=1
CONTINUOUS_CHAT=1
BARGE_IN=1
WAKE_WORDS=джарвис,jarvis
WAKE_BEEP=0
WAKE_SILENCE_MS=700
WAKE_TIMEOUT_SECS=8
WAKE_MIN_RMS=0.01
WAKE_DEBUG=0
```

- `WAKE_WORDS` — фразы через запятую или точку с запятой. Можно указать
  несколько вариантов: `джарвис,jarvis,эй джарвис`.
- `CONTINUOUS_CHAT=1` — после ответа ассистент ещё `WAKE_TIMEOUT_SECS` секунд
  слушает **без wake word**. Можно просто продолжить разговор. Если тишина —
  возвращается к режиму wake word. Для старого поведения поставь `0`.
- `BARGE_IN=1` — микрофон слушает и во время ответа: «Джарвис» или «стоп/хватит»
  останавливают TTS и LLM. Шумовой порог отсекает тишину и тихую музыку; на
  громких колонках без эхоподавления всё ещё возможны ложные срабатывания,
  тогда `BARGE_IN=0` или наушники.
- `WAKE_SILENCE_MS=700` — сколько тишины считать концом фразы. 700 мс не
  режет команду на коротких паузах; 550 мс было быстрее, но рвало фразы.
- Командное окно продлевается, пока VAD слышит речь, поэтому 8 секунд — это
  тишина, а не общий лимит на фразу. Короткие «м», «э», «ну» не уходят в LLM:
  окно остаётся открытым, и следующая фраза распознаётся целиком.
- `WAKE_MIN_RMS=0.01` — нижний порог громкости. Тихая музыка, шум комнаты и
  случайные блипы (RMS 0.001–0.008) не запускают распознавание и не
  превращаются в «Редактор субтитров…».
- `WAKE_BEEP=0` — короткий сигнал после wake word выключен по умолчанию: он
  попадал в VAD и мог закрыть командное окно. Включай `1`, только если он не
  мешает распознаванию.
- `WAKE_DEBUG=1` — печатать VAD-сегменты, RMS и распознанный текст.

Проверить wake-пайплайн без микрофона:

```powershell
jarvis-rs --wake-test C:\path\to\phrase.wav
```

Команда прогоняет WAV через тот же VAD, GigaAM и матчер. В выводе видно каждый
сегмент, его STT и найденную команду.

GigaAM работает как CLI с mmap-моделью (~0.25 с на вызов), фоновых
`whisper-server` больше нет. Если микрофон замолчал, слушатель перезапускается сам.

### Непрерывный диалог и распознавание после паузы

При `CONTINUOUS_CHAT=1` цикл выглядит как голосовой чат:

1. Сказал «Джарвис» — попал в режим слушания.
2. Говоришь команду; VAD ждёт паузу, затем GigaAM распознаёт **всю фразу
   целиком** и отправляет её в LLM. Промежуточного текста в консоли больше
   нет — только финальный результат после паузы.
3. Ответ генерируется потоком; TTS начинает звучать с первого полного
   предложения, не дожидаясь конца ответа. Внутри предложения пауз нет —
   дробление по запятым убрали.
4. После ответа снова открыто окно на `WAKE_TIMEOUT_SECS` секунд — можно
   говорить без «Джарвис». Перед открытием окна есть 350 мс паузы, чтобы
   микрофон не поймал хвост собственной озвучки. Если не сказал ничего —
   возврат к wake word.

В модель отправляется **финальная** фраза после паузы, а не каждое слово
черновика. Иначе незаконченные команды и tool-calls (`play_music`,
`audio_output`) рвались бы на середине.

При `BARGE_IN=1` микрофон продолжает слушать во время ответа. Перебить можно
словом «Джарвис» или коротким «стоп / хватит / замолчи / тихо». TTS останавливается
в течение ~50 мс, LLM-стрим прерывается, и JARVIS ждёт команду. Без
эхоподавления громкие колонки могут ложно сработать на собственную озвучку;
если это мешает — `BARGE_IN=0` или наушники. Очередь старого аудио очищается.

Если wake word «сработал только в начале», проверь: при `BARGE_IN=1` он должен
слышать и во время ответа; если нет — `WAKE_DEBUG=1` покажет `barge-in listening`
и VAD-сегменты. Дождись паузы в озвучке и скажи «Джарвис, стоп» или просто
«стоп». Для диагностики также помогает `CONTINUOUS_CHAT=0`.

## Голос

Сейчас по умолчанию — **Supertonic 3, голос `M3`** (глубокий мужской):
~99M параметров, ONNX на CPU, 44.1 кГц, без VRAM, около 0.4–0.55 ГБ RAM. На
этой машине синтез идёт примерно в 5–6 раз быстрее реального времени
(RTF ~0.17). Модель первый раз скачивается в `~/.cache/supertonic3/` (~400 МБ).
Это заметно живее Silero/Piper, но всё ещё не полноценный клон живого человека.

Старый голос **Silero v5_ru `baya`** остался и включается одной строкой.

Перед синтезом текст нормализуется: числа, даты и проценты читаются словами
(`7.42` → «семь точка сорок два», `18 ноября 2026` → «восемнадцатого ноября две
тысячи двадцать шестого», `192.168.0.1` → «... точка ...»), сокращения
раскрываются (`60 км/ч` → «шестьдесят километров в час», `240 Гц` → «двести
сорок герц», `0,03 мс` → «ноль целых ноль три миллисекунды», `350 Вт` →
«триста пятьдесят ватт»), латиница транслитерируется (`The Weeknd` → «зэ
уикенд», `Blinding Lights` → «блайдинг лайтс»). Чисто английские фразы идут в
английскую ветку Supertonic; для Silero/Piper — в Piper `en_US-lessac-medium`.
Озвучивается максимум 2 предложения или ~300 символов ответа — полный текст
всегда остаётся в консоли.

Провайдеры:

```ini
TTS_ENGINE=supertonic   # Supertonic 3, M3, CPU ~0.5 ГБ RAM
# TTS_ENGINE=silero     # Silero v5_ru baya, CPU
# TTS_ENGINE=piper      # Piper ru_RU-irina, самый лёгкий
TTS_MAX_SENTENCES=2
TTS_MAX_CHARS=300
```

`TTS_MAX_SENTENCES` и `TTS_MAX_CHARS` ограничивают озвучку обычного ответа
(по умолчанию 2 предложения / 300 символов). Если в запросе есть «подробно»,
«подробнее», «полностью», «целиком», «детально» или «перечисли», лимит
автоматически поднимается до 8 предложений / 1200 символов. Markdown и длинные
URL вычищаются перед синтезом (важно для Piper, у которого нет Python-
нормализации). Barge-in останавливает текущую фразу и инвалидирует очередь
синтеза через generation-счётчик, не дожидаясь её. В голосовом режиме каждый
ход печатает `[perf] llm_ttft=...ms tts_first=...ms total=...ms interrupted=...`.

Настройки Supertonic:

```ini
SUPERTONIC_PYTHON=supertonic-venv/Scripts/python.exe
SUPERTONIC_SCRIPT=supertonic_worker.py
SUPERTONIC_VOICE=M3      # M1–M5 мужские, F1–F5 женские
SUPERTONIC_LANG=ru
SUPERTONIC_SPEED=1.0
SUPERTONIC_STEPS=8       # 5 быстрее, 10–12 качественнее
```

Ошибки handshake/синтеза Supertonic и Silero включают последние строки stderr
Python-воркера, поэтому причина падения видна прямо в консоли. Фоновые
helper-процессы (`sp.cmd`, Piper, воркеры, `cmd /C start`) на Windows
запускаются без окна консоли.

Установка Supertonic (один раз):

```powershell
python -m venv supertonic-venv
.\supertonic-venv\Scripts\python.exe -m pip install supertonic
```

Модель Supertonic 3 — OpenRAIL-M, код MIT. Проект архивирован в 2026 году, но
веса и Python-пакет продолжают работать; для более «живого» и поддерживаемого
варианта смотри Qwen3-TTS ниже.

Сравнить голоса можно на готовых WAV:
`C:\Users\YourName\Music\jarvis-tts-samples` — `silero_baya_*.wav`,
`piper_irina_*.wav`, `supertonic_M1_*.wav`, `supertonic_M2_*.wav`,
`supertonic_M3_*.wav`, `supertonic_M4_*.wav`, `supertonic_M5_*.wav`,
`supertonic_F1_*.wav`.

Если Supertonic не установлен или упал, JARVIS автоматически откатывается на
Silero, а потом на Piper.

### Что ещё есть под <1 ГБ

- **Supertonic 3** — 99M, CPU, ~0.4–0.55 ГБ RAM, 31 язык, 10 голосов; выбран
  сейчас.
- **Kokoro-RU** — 82M, CPU, ~0.56 ГБ RAM, 3 русских голоса; звучит живее Piper,
  но stress/ударения иногда ошибаются, весит ~310 МБ.
- **Tiny Vanya** — 36M, 150 МБ на голос, CPU, русский + английский, очень
  быстрый; качество ниже Kokoro, зато почти не ест ресурсы.
- **Qwen3-TTS 0.6B Q5** — ~0.99 ГБ VRAM в GGUF-сборке speech.cpp, Apache 2.0,
  русский, 9 готовых голосов, streaming; звучит наиболее «живо» из этого
  списка, но требует отдельный C++/GGUF-рантайм.
- **Chatterbox Multilingual V3** — 0.5B, очень выразительный, MIT, но ~3–4 ГБ
  VRAM; под лимит «меньше гига» не проходит.
- **Qwen3-TTS 1.7B** — ~4–6 ГБ VRAM, ещё качественнее, но уже другой класс.

Если нужен максимально живой голос при ~1 ГБ VRAM — следующим шагом можно
подключить Qwen3-TTS 0.6B через speech.cpp; если важнее не трогать GPU —
Supertonic остаётся лучшим практичным вариантом.

## Микрофон и языки

Запись проверяется по RMS, а не по одиночному пику: щелчок клавиши или шум
комнаты больше не считается речью. Тихий, но реальный голос мягко
нормализуется (не более x6), тишина не усиливается никогда.

И wake word, и команды идут через **GigaAM-v4 e2e RNN-T** (ru/en, Q8_0
GGUF, 258 МБ): WebRTC VAD режет поток по паузе, и готовый 16 кГц WAV целиком
уходит в `audiocpp_cli`. Потокового распознавания нет — текст появляется только
после закрытия сегмента. Модель отдаёт текст с пунктуацией и заглавными, хорошо
слышит русские имена и работает ~0.25 с на фразу. Whisper не используется;
Qwen3-ASR остаётся только fallback'ом (`STT_FALLBACK_QWEN=1`).
`QWEN_ASR_LANGUAGE=Russian` — язык fallback'а по умолчанию; пустое значение
включает автоопределение.

Qwen3-ASR и `sherpa-onnx` можно не собирать вообще — feature `qwen-fallback`
включена по умолчанию, поэтому обычная сборка ничего не меняет:

```powershell
cargo check --no-default-features
cargo build --release --no-default-features
```

Без feature GigaAM работает как обычно; если она недоступна, STT вернёт ошибку
с подсказкой пересобрать с `qwen-fallback`. Это ускоряет сборку и убирает
зависимость от `sherpa-onnx`.

Если нужен не только ru/en, а 21 язык (kk, ky, uz, be, de, fr, es и т.д.) —
можно переключиться на GigaAM Multilingual-v2 e2e RNN-T Q8 (828 МБ, примерно
в 3 раза медленнее). Для текущего сценария ru/en v4 — лучший баланс.

Хотwords отключены: на тишине и шуме Qwen иногда декодировал сам список
вместо речи. Универсальные ослышки техники исправляет regex-фильтр `fix_asr`;
личные имена и алиасы берутся из необязательного `aliases.json` (см. ниже).
WebRTC VAD + RMS-порог `WAKE_MIN_RMS` не пускают в модель тишину, тихую музыку
и короткие блипы, а `stt.rs` фильтрует известные стоковые фразы и зацикливания.

Если уровень микрофона стоит на нуле — проверь входы:

```powershell
jarvis-rs --scan 1
jarvis-rs --monitor 15
```

`--monitor` показывает живой уровень: говори и смотри, двигаются ли полоски.
Устройство с сигналом помечается `<-- signal`. Выбор микрофона — по части имени
в `.env`:

```ini
JARVIS_INPUT_DEVICE=your_microphone
```

GigaAM-v4 сам различает русский и английский; `GIGAAM_LANGUAGE=auto` (можно
жёстко задать `ru` или `en`). Язык Qwen-fallback'а — `QWEN_ASR_LANGUAGE=Russian`.
Для проверки файла:

```powershell
jarvis-rs --wav file.wav
```

Модель видит только VAD-сегмент с реальной речью, поэтому шум и тишина не
попадают в декодер.

## Режимы

```powershell
jarvis-rs --config                # показать, что реально загрузилось из .env
jarvis-rs --ask "вопрос"          # текстовый ответ, без микрофона и озвучки
jarvis-rs --stt test.wav          # только распознать файл (GigaAM-v4)
jarvis-rs --stt-bench a.wav b.wav # распознать несколько WAV и показать время каждого
jarvis-rs --wake-test test.wav    # проверить VAD + wake word на WAV, без микрофона
jarvis-rs --wav test.wav          # распознать файл и ответить
jarvis-rs --say "текст"           # проверить синтез и воспроизведение
jarvis-rs --tts-bench "фраза 1" "фраза 2" # проверить префетч TTS на нескольких фразах
jarvis-rs --tool-search "запрос"  # проверить веб-поиск
```

## Что под капотом

| Слой | Решение |
|---|---|
| Запись | `cpal`, 16 кГц моно WAV, VAD-гейт и мягкая нормализация только реальной речи |
| Wake word | фоновая запись + WebRTC VAD + **GigaAM-v4 e2e RNN-T** для детекта любой фразы из `WAKE_WORDS` |
| Распознавание | **GigaAM-v4 e2e RNN-T** (ru/en, Q8 GGUF) через `audiocpp_cli`; Qwen3-ASR — только fallback; Whisper не используется |
| Мозг | любой OpenAI-совместимый endpoint (по умолчанию DeepSeek V4.1 Flash через OpenCode Go) |
| Синтез | **Supertonic 3**, голос **M3**, CPU-only (~0.5 ГБ RAM); Silero/Piper — запасной |
| Воспроизведение | `rodio`, префетч синтеза следующей фразы во время звучания текущей; прерывание по Enter/Space/Esc за ~50 мс |
| Поиск | Bright Data SERP (Google, зона `serp_api1`) → DuckDuckGo + Bing + Wikipedia/Google News; версии нормализуются (`7.42а` → `7.42a`); свежие факты, патчи и игровые запросы идут через `web_search` |
| Погода | Open-Meteo (без ключа, точные данные) |
| Инструменты | до 2 поисков на вопрос, повторные запросы отсекаются, финальный ответ генерируется всегда |
| История | только реплики диалога; дампы поиска не переносятся в следующие ходы |
| Память | SQLite (`JARVIS_DB_PATH`): долговременные факты, заметки, таймеры/напоминания; WAL, база в `.gitignore` |
| Программы | `open_app`: `apps.json` (приоритетные алиасы) + автообнаружение меню Пуск и Windows App Paths, fuzzy-поиск; пустой запрос — список |
| Окна | `window_control`: active/list/focus/minimize/maximize/restore/close по части заголовка или имени процесса |
| Буфер обмена | `clipboard`: read/write UTF-8 текста через `arboard` |
| Система | `system_info`: CPU %, ядра, RAM, свободное место по дискам, топ-5 процессов по памяти/CPU (`sysinfo`) |
| Музыка | `sp.cmd`: play, очередь, плейлисты (свои/публичные), треки из плейлиста (включая локальные), альбомы с порогом уверенности, пауза/next/volume/shuffle/repeat/seek, устройства. Подборки: `play_set` → `sp build-set` (кандидаты проверяются, artist-сеты по альбомам). AI DJ: реальные промпты через `spotify_ai_dj_prompt` (ADB + Android-эмулятор/телефон), fallback — `spotify_dj` |
| Агент | `read_file`, `write_file`, `list_dir`, `run_command` (30 с, блок-лист опасных), `open_url`; корень — `JARVIS_TOOL_ROOT` |
| Звук | `audio_output`: список устройств, `system` или отдельное приложение → наушники/колонки через SoundVolumeView |
| Ducking | WASAPI: активные сессии приложения (кроме JARVIS и system sounds) приглушаются на время голосового хода и восстанавливаются до точных исходных значений |
| Медиа | Windows SMTC: `media_control` (`now_playing`, play/pause/toggle/next/previous); Spotify-команды сначала идут через SMTC, при отсутствии Spotify-сессии — через `sp.cmd` |
| Зрение | `see_screen`: захват активного окна/экрана, downscale до 1280 px, JPEG → vision LLM (`VISION_*`, fallback на LLM); только по просьбе пользователя |
| Веб-страницы | `fetch_page`: полный текст http/https-страницы (10 с, 512 КБ, без script/style) вместо одних сниппетов |
| MCP | официальный `rmcp 3.x`, stdio-серверы из локального `mcp.json` (пример — `mcp.example.json`); инструменты `mcp__server__tool` |

`open_app` больше не требует вручную прописывать каждое приложение: алиасы из
`apps.json` имеют приоритет, затем сканируются ярлыки меню Пуск и ветки
`App Paths` реестра, а частичные имена сопоставляются нечётко. Для окон есть
`window_control` (active/list/focus/minimize/maximize/restore/close), для текста —
`clipboard` (read/write), для нагрузки — `system_info` (CPU/RAM/диски/топ
процессов). Все Win32-вызовы выполняются в `spawn_blocking`.

AI DJ — клиентская фича Spotify: публичного API для текстовых промптов нет.
`spotify_dj` эмулирует запрос — подбирает трек/плейлист по настроению, жанру
или артисту через Spotify CLI, а ассистент говорит, что диджей принял запрос.

Альбомы: `play_music` с `album=true`; CLI пробует варианты запроса и требует
уверенного совпадения — иначе честно говорит «не нашёл», а не включает
случайный альбом. Плейлисты: `play_playlist` → `sp playlist` (включая локальные плейлисты).
Для приватных плейлистов добавлен scope `playlist-read-private`; после
`sp login` они тоже будут видны.

Треки из плейлиста: `play_playlist_track(playlist, track)` →
`sp playlist-track`. Для локальных файлов (`spotify:local:...`) используется
`context_uri` + `offset.position`, потому что `offset.uri` API отклоняет.

Подборки: `play_set` → `sp build-set`. LLM передаёт 10–20 реальных кандидатов
`Artist - Title`, инструмент проверяет каждый через Spotify search и
отбрасывает выдуманные. Для `mode=artist` собирает оригиналы с нескольких
альбомов (без live/remix/bonus/skit, если их не просили) и играет через
`PUT /me/player/play {uris}`. `queue_only=true` только добавляет треки в
очередь, не прерывая текущее воспроизведение; `era=old/new` фильтрует по году
релиза. Дубли с уже стоящими в очереди треками пропускаются. Это playable
set/очередь, а не сохранённый плейлист в Spotify; сохранить его можно отдельным
шагом, если понадобится.

Локальные плейлисты подключаются через `aliases.json`: для каждого плейлиста
задаются алиасы, и `play_music` с таким алиасом автоматически перенаправляется
в `play_playlist_track`. Там же задаются STT-исправления имён и произношение
для TTS; без файла работают только универсальные правила.

Если DeepSeek печатает tool-call разметку `<|DSML|...>` текстом, `llm.rs`
парсит её в вызов инструмента, убирает из ответа и не озвучивает.

Звук: `audio_output` (`list`/`set`). `target=system` — на всё устройство,
`target=spotify.exe` — только для приложения. `device` — наушники, колонки
или точное имя из списка. Если «Speakers» несколько, задай
`AUDIO_DEVICE_HEADPHONES` / `AUDIO_DEVICE_SPEAKERS` точным
`Command-Line Friendly ID` из `audio_output list`.

Thinking у модели отключён по умолчанию: `LLM_REASONING_EFFORT=none`, поле
`reasoning_content` в ответе пустое. Пустое значение переменной убирает
`reasoning_effort` из запроса целиком.

## Замеры на этой машине

- GigaAM-v4 e2e RNN-T Q8_0 (CPU, Ryzen 7 7800X3D, 8 потоков): **~0.22–0.31 с** на фразу 1–3 с, включая запуск CLI и mmap модели. Пик RSS ~520 МБ, модель 258 МБ.
- Wake word теперь тоже GigaAM: после паузы `WAKE_SILENCE_MS` (0.7 с) уходит ~0.25 с, итого **~1 с** до «Слушаю…».
- Qwen3-ASR fallback (если GigaAM недоступен): ~0.9–1.2 с на «Джарвис» и ~2.1–3.0 с на фразу 3–5 с, ~4 ГБ RAM.
- Тишина и тихая музыка (RMS ниже `WAKE_MIN_RMS`) вообще не доходят до STT.
- TTS на фразе ~7 с (CPU, без воспроизведения):
  - **Supertonic 3 M3** (текущий): **~1.4 с**, RTF 0.18. Граф прогревается при старте, поэтому первый ответ не платит лишний ~1.6 с.
  - **Silero v5 baya**: **~0.20 с** после прогрева, RTF 0.03. Тоже прогревается при старте.
  - **Piper Irina**: **~0.52 с**, RTF 0.08 (модель грузится на каждую фразу); первый ~1.5 с.
- Supertonic 3 M3: следующая фраза синтезируется, пока звучит текущая — паузы между
  предложениями не слышны. Первая фраза ждёт синтез: ~1.4 с у Supertonic, ~0.2 с у Silero.
- DeepSeek V4.1 Flash: первый токен **~1.2–1.8 с** через шлюз Go.
- Полный цикл «пауза → GigaAM → первый токен ответа»: **~2.5–4 с**.

Скорость Qwen зависит от `QWEN_ASR_THREADS`: на 8 ядрах/16 потоках оптимум — 12;
16 потоков медленнее из-за конкуренции с остальными процессами. Готовые библиотеки
`sherpa-onnx` для Rust собраны только с CPU-провайдером, CUDA требует отдельной
сборки C++ рантайма.

## Настройка

`system_prompt.txt` — системный промпт. Читается на каждом ходу, поэтому правки
применяются без пересборки; `{now}` заменяется на текущие дату и время. Если
файла нет, используется версия, встроенная при сборке.

### Провайдеры LLM

JARVIS говорит с любым OpenAI-совместимым endpoint. `OPENCODE_BASE_URL` — это
базовый URL без `/chat/completions`; итоговый путь собирается автоматически.
`LLM_URL` — алиас с приоритетом, если он задан (удобно для не-OpenCode
провайдеров); `VISION_URL` при отсутствии наследует его.

- OpenCode Go: `https://opencode.ai/inference/go` → `/openai/v1/chat/completions`
- DeepSeek: `https://api.deepseek.com` → `/v1/chat/completions`
- OpenAI: `https://api.openai.com/v1` → `/chat/completions`
- OpenRouter: `https://openrouter.ai/api/v1` → `/chat/completions`
- Ollama: `http://localhost:11434` → `/v1/chat/completions`
- LM Studio: `http://localhost:1234/v1` → `/chat/completions`

`LLM_API_KEY` — основной ключ. Пустое значение отключает заголовок
`Authorization`, поэтому локальные Ollama/LM Studio работают без заглушки.
Если `LLM_API_KEY` вообще не задан, используется старый `OPENCODE_API_KEY`.
`JARVIS_MODEL` — имя модели у выбранного провайдера.

`JARVIS_MAX_TOKENS` (по умолчанию `800`), `LLM_TEMPERATURE` (`0.7`) и
`LLM_REASONING_EFFORT` (`none`) задают параметры генерации. Пустой
`LLM_REASONING_EFFORT` убирает это поле из JSON-запроса — так удобнее для
локальных серверов, которые не знают такой параметр. Заголовок
`x-opencode-session` отправляется только на URL, содержащий `opencode`.

Multimodal-модель для `see_screen` настраивается отдельно:
`VISION_URL` (иначе `LLM_URL`/`OPENCODE_BASE_URL`), `VISION_MODEL` (иначе
`JARVIS_MODEL`) и `VISION_API_KEY` (иначе основной LLM-ключ; в `--config`
показывается только `<set>`/`<unset>`). `see_screen` вызывается только по
просьбе «что на экране/в окне»; снимок уходит на указанный vision-endpoint.
`fetch_page` читает полный текст http/https-страницы (10 с, до 512 КБ, без
script/style) для случаев, когда сниппетов поиска мало.

`.env`:

```ini
LLM_API_KEY=your_llm_api_key
OPENCODE_BASE_URL=https://opencode.ai/inference/go
JARVIS_MODEL=deepseek-v4.1-flash
JARVIS_MAX_TOKENS=800
LLM_TEMPERATURE=0.7
LLM_REASONING_EFFORT=none
VISION_URL=
VISION_MODEL=
VISION_API_KEY=
STT_ENGINE=gigaam
STT_FALLBACK_QWEN=1
GIGAAM_BIN=tools/audio-cpp/audiocpp_cli.exe
GIGAAM_MODEL=models/gigaam-v4-audiocpp/gigaam-v4-rnnt-q8_0.gguf
GIGAAM_THREADS=8
GIGAAM_LANGUAGE=auto
QWEN_ASR_DIR=models/qwen3-asr-1.7b-int8
QWEN_ASR_PROVIDER=cpu
QWEN_ASR_THREADS=8
QWEN_ASR_MAX_NEW_TOKENS=256
QWEN_ASR_LANGUAGE=Russian
QWEN_ASR_DEBUG=0
WAKE_ENABLED=1
CONTINUOUS_CHAT=1
BARGE_IN=1
WAKE_WORDS=джарвис,jarvis
WAKE_BEEP=0
WAKE_SILENCE_MS=700
WAKE_TIMEOUT_SECS=8
WAKE_MIN_RMS=0.01
WAKE_DEBUG=0
TTS_ENGINE=supertonic
TTS_MAX_SENTENCES=2
TTS_MAX_CHARS=300
SUPERTONIC_PYTHON=supertonic-venv/Scripts/python.exe
SUPERTONIC_SCRIPT=supertonic_worker.py
SUPERTONIC_VOICE=M3
SUPERTONIC_LANG=ru
SUPERTONIC_SPEED=1.0
SUPERTONIC_STEPS=8
PIPER_VOICE=models/ru_RU-irina-medium.onnx
PIPER_LENGTH_SCALE=0.85
PIPER_SENTENCE_SILENCE=0.05
JARVIS_INPUT_DEVICE=your_microphone
JARVIS_TOOL_ROOT=C:/Users/YourName
JARVIS_DB_PATH=data/jarvis.db
ADB_BIN=adb
ADB_SERIAL=
SOUNDVOLUMEVIEW_BIN=tools/soundvolumeview/SoundVolumeView.exe
AUDIO_DEVICE_HEADPHONES=
AUDIO_DEVICE_SPEAKERS=
AUDIO_DUCK_ENABLED=1
AUDIO_DUCK_LEVEL=0.25
BRIGHTDATA_API_KEY=
BRIGHTDATA_ZONE=serp_api1
```

Голоса Piper можно заменить на `ru_RU-dmitri-medium` (мужской) или
`ru_RU-ruslan-medium`. Скачивать сюда: `models/`.

Важно: в `.env` пути пиши через прямой слэш (`C:/Users/YourName`) или в
кавычках. Одиночный обратный слэш (`C:\Users\...`) ломает парсер dotenvy —
строки после него молча не загружаются, и JARVIS остаётся на дефолтном TTS.
Проверка: `jarvis-rs --config` должен показать `TTS_ENGINE=supertonic` и
`SUPERTONIC_VOICE=M3`.

`--config` печатает только загруженные значения, а секреты — как `<set>` или
`<unset>`: `LLM_API_KEY`, `BRIGHTDATA_API_KEY` и `ADB_SERIAL` никогда не
выводятся в открытом виде.

`AUDIO_DUCK_ENABLED=1` приглушает активные аудиосессии (Spotify, браузер, игры)
на время голосового хода; `AUDIO_DUCK_LEVEL=0.25` задаёт множитель громкости
(0.0–1.0). JARVIS и системные звуки не затрагиваются, исходные громкости
восстанавливаются после ответа или прерывания. Команды Spotify pause/resume/
next/prev/current и общий инструмент `media_control` используют Windows SMTC,
поэтому срабатывают мгновенно; если Spotify-сессии нет, Spotify-команды
откатываются на `sp.cmd`.

Долговременная память, заметки и напоминания хранятся в SQLite по
`JARVIS_DB_PATH` (по умолчанию `data/jarvis.db`, WAL). Папка `data/` и файлы
`*.db`, `*.db-wal`, `*.db-shm` добавлены в `.gitignore` — личные записи не
попадают в репозиторий. Инструменты `memory`, `notes`, `timers` доступны и в
`--ask`. Фоновый планировщик напоминаний работает только в голосовом режиме:
раз в секунду он забирает наступившие напоминания и озвучивает
`Напоминание: <label>`, приглушая фон и временно останавливая wake-listener.
Одноразовый `--ask` завершается сразу, не дожидаясь таймеров.

`.env`, `system_prompt.txt`, `apps.json`, `mcp.json`, `aliases.json` и
`user_context.txt` ищутся сначала в текущем каталоге, затем рядом с
`jarvis-rs.exe`, затем в корне репозитория (если бинарник лежит в `target\debug`
или `target\release`). Встроенный при сборке путь — только последний fallback для
разработки, поэтому готовый бинарник можно запускать не из каталога сборки.
Относительные пути из `.env` (`GIGAAM_BIN`, `JARVIS_APPS` и т. п.) резолвятся по
тому же порядку.

### Личные настройки: aliases.json и user_context.txt

Оба файла необязательны и в git не попадают; шаблоны лежат рядом:
`aliases.example.json` и `user_context.example.txt`.

- `aliases.json`:
  - `asr_replacements` — список `{"pattern": "<regex>", "replacement": "<text>",
    "requires_any": ["..."]}`. Исправляет личные имена и термины после STT;
    `requires_any` применяет правило только если в тексте есть одно из слов.
  - `local_playlists` — список `{"playlist": "<имя>", "aliases": ["..."]}`.
    Если фраза содержит алиас, `play_music` идёт в `play_playlist_track` для
    этого плейлиста.
  - `tts_words` — `{"<слово>": "<произношение>"}`; `tts_text.py` накладывает
    этот словарь поверх встроенных технических сокращений.
- `user_context.txt` — произвольный текст, который добавляется в конец
  системного промпта на каждом ходу: локальные плейлисты, алиасы, правила
  поиска и личные предпочтения.

Без этих файлов JARVIS работает с универсальными правилами; некорректный
`aliases.json` игнорируется с предупреждением.

`apps.json` — что разрешено открывать:

```json
{
  "spotify": "spotify:",
  "notepad": "notepad.exe",
  "calculator": "calc.exe",
  "browser": "https://ya.ru",
  "telegram": "tg://"
}
```

## MCP

`mcp.json` — stdio-серверы MCP. При старте ассистент поднимает их через
официальный Rust SDK **`rmcp 3.x`**, читает `tools/list` и добавляет инструменты
к LLM с префиксом `mcp__server__tool` (например,
`mcp__filesystem__list_directory`). Вызовы идут через `rmcp` (JSON-RPC 2.0),
с таймаутами 45 с на старт и 30 с на вызов (настраиваются в `mcp.json`).

`mcp.json` — локальный файл и в git не попадает. Скопируй пример и поправь путь:

```powershell
copy mcp.example.json mcp.json
```

```json
{
  "servers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "C:\\Users\\YourName\\Documents"],
      "startupTimeoutSecs": 45,
      "callTimeoutSecs": 30,
      "allowedTools": ["read_text_file", "list_directory", "search_files"]
    }
  }
}
```

Поддерживаются ключи `servers` и `mcpServers`, `env` (с `${VAR}`),
`allowedTools`, `disabled`, `startupTimeoutSecs`, `callTimeoutSecs`.
`npx` на Windows запускается через `npx.cmd` без лишнего окна консоли,
stderr серверов подавляется. Сервер работает с правами пользователя —
добавляй только проверенные серверы. `mcp_test_server.py` — минимальный
тестовый сервер (эхо), в `mcp.json` он отключён.

## AI DJ через Android-эмулятор

Spotify отдаёт текстовые запросы AI DJ только мобильному клиенту, поэтому
JARVIS поднимает фоновый Android-эмулятор и отправляет промпты через
ADB + UIAutomator (`src/android_dj.rs`).

1. Установи Android SDK Platform-Tools + Emulator, создай AVD `jarvis_spotify`
   на Android 14/15 x86_64 с Google Play.
2. Поставь в эмулятор Spotify, войди в Premium-аккаунт (регион с AI DJ),
   проверь, что по поиску `DJ` открывается DJ и есть кнопка запросов.
3. Запускай без окна:
   `emulator -avd jarvis_spotify -no-window -no-boot-anim -gpu swiftshader_indirect`
   (без `-no-audio`, если хочешь слышать голос диджея).
4. В `.env`: `ADB_BIN` (если adb не в PATH) и `ADB_SERIAL` (если устройств
   несколько).
5. Если кнопки не находятся, сними разметку:
   `adb shell uiautomator dump /sdcard/ui.xml; adb exec-out cat /sdcard/ui.xml`
   и добавь `resource-id`/`content-desc` в `android_dj.rs`.

`spotify_ai_dj_prompt` сам переводит запрос на английский ASCII, находит
`EditText`, кнопку DJ и Send. Если эмулятор не запущен, инструмент логирует
ошибку и откатывается на `spotify_dj` — подбор музыки по настроению.

## Структура

```
jarvis-rs/
├── src/
│   ├── main.rs      # цикл диалога, режимы
│   ├── config.rs    # .env
│   ├── audio.rs     # запись, ресемплинг, WAV
│   ├── stt.rs       # GigaAM-v4 + Qwen3-ASR fallback
│   ├── tts.rs       # Supertonic/Silero/Piper + префетч и очередь воспроизведения
│   ├── llm.rs       # стриминг, tool calls, разбиение на фразы
│   ├── mcp.rs       # MCP-клиент (rmcp)
│   ├── memory.rs    # SQLite: память, заметки, таймеры
│   ├── pc_control.rs # приложения, окна, буфер обмена, система
│   ├── vision.rs    # захват окна/экрана + JPEG для vision LLM
│   ├── windows_media.rs # WASAPI ducking + SMTC
│   ├── android_dj.rs # ADB-мост к AI DJ
│   ├── audio_output.rs # смена устройства вывода (SoundVolumeView)
│   ├── wake.rs      # фоновый wake word (VAD + GigaAM-v4)
│   └── tools.rs     # поиск, погода, программы, музыка
├── data/            # jarvis.db и WAL (gitignored)
├── tools/audio-cpp/ # audiocpp_cli + DLL для GigaAM
├── tools/piper/     # Piper + espeak-ng-data
├── tools/soundvolumeview/ # SoundVolumeView.exe
├── models/          # gigaam-v4-audiocpp/, qwen3-asr-1.7b-int8/, ru_RU-irina-medium.onnx
├── tts_text.py      # общая нормализация текста для TTS
├── silero_worker.py # Silero TTS worker
├── supertonic_worker.py # Supertonic 3 worker
├── supertonic-venv/ # Python-окружение Supertonic
├── apps.json
├── mcp.example.json # шаблон; локальный mcp.json в .gitignore
├── mcp_test_server.py
├── system_prompt.txt
├── .env
└── run.cmd
```

## Разработка с агентом

- `AGENTS.md` — правила для локального кодинг-агента: архитектура, запреты,
  ветки, тесты, PR.
- `scripts/agent-check.ps1` — `cargo fmt`, `cargo test --release`,
  `cargo build --release` и `--config`, если есть `.env`.
- `.github/workflows/ci.yml` — те же проверки на `windows-latest` для push/PR.
- `.github/pull_request_template.md` — чеклист PR.
- `docs/TESTING.md` — ручной тест голосового цикла.

Рабочий цикл: агент делает ветку `agent/<topic>`, коммитит, пушит и открывает
PR; `main` защищён и принимает изменения только через PR. `.env`, `mcp.json`,
модели, `tools/`, venv'ы и WAV в git не попадают.

## Что дальше

- Полноценный echo cancellation, чтобы barge-in работал даже на громких колонках.
- Постоянный in-process GigaAM через `transcribe-cpp` Rust binding: сейчас CLI грузит mmap-модель на каждый вызов (~0.25 с), но этого уже хватает.
- CUDA/Vulkan-бэкенд для GigaAM, если захочется ещё быстрее; CPU уже ~22–30× realtime.
- Потоковый TTS уже есть: ответ озвучивается по фразам, а префетч синтезирует
  следующую фразу во время звучания текущей.
