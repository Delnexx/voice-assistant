#!/usr/bin/env node
/**
 * Spotify CLI — оптимизированный инструмент поиска и воспроизведения через Spotify Web API.
 * Хранится глобально в ~/.spotify-cli
 */
import { createHash, randomBytes } from 'node:crypto';
import { createServer } from 'node:http';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { exec } from 'node:child_process';

const CONFIG_DIR = join(process.env.APPDATA || process.env.HOME || '.', 'spotify-cli');
const CONFIG_FILE = join(CONFIG_DIR, 'config.json');
const TOKEN_FILE = join(CONFIG_DIR, 'tokens.json');
const MUTE_FILE = join(CONFIG_DIR, 'mute.json');
const RECENT_FILE = join(CONFIG_DIR, 'recent.json');
const MIX_STATE_FILE = join(CONFIG_DIR, 'jarvis_mix.json');
const PORT = Number(process.env.SPOTIFY_REDIRECT_PORT || 8890);
const REDIRECT_URI = `http://127.0.0.1:${PORT}/callback`;
const SCOPES = [
  'user-read-private',
  'user-read-playback-state',
  'user-modify-playback-state',
  'user-read-currently-playing',
  'user-library-read',
  'user-read-recently-played',
  'playlist-read-private',
  'playlist-read-collaborative',
  'playlist-modify-private',
].join(' ');

const API = 'https://api.spotify.com/v1';

// ---------- Утилиты ----------
const readJson = (f) => { try { return JSON.parse(readFileSync(f, 'utf8')); } catch { return null; } };
const writeJson = (f, v) => { mkdirSync(CONFIG_DIR, { recursive: true }); writeFileSync(f, JSON.stringify(v, null, 2)); };
const b64url = (buf) => Buffer.from(buf).toString('base64url');
const sha256 = (s) => createHash('sha256').update(s).digest('base64url');
const die = (msg) => { console.error('✖ ' + msg); process.exit(1); };
const fmtMs = (ms) => `${Math.floor(ms / 60000)}:${String(Math.floor((ms % 60000) / 1000)).padStart(2, '0')}`;
const artists = (t) => (t.artists || []).map((a) => a.name).join(', ');
const clamp = (n, lo, hi) => Math.max(lo, Math.min(hi, n));

// Недавно игравшее: нужно для «включи другую песню» — повторять трек нельзя.
function recentUris() {
  const r = readJson(RECENT_FILE);
  return Array.isArray(r) ? r.filter((x) => typeof x === 'string') : [];
}

function markRecent(uri) {
  if (!uri) return;
  try {
    writeJson(RECENT_FILE, [uri, ...recentUris().filter((u) => u !== uri)].slice(0, 40));
  } catch {}
}

// Позиция перемотки: «1:20», «+20s», «-15s», «80000ms», «start», «end», «50%».
// Возвращает { ms, relative } или null.
function parseSeek(raw, currentMs, durationMs) {
  const s = String(raw || '').trim().toLowerCase().replace(/\s+/g, ' ');
  if (!s) return null;
  if (/^(start|начало|в начало|с начала|0)$/.test(s)) return { ms: 0, relative: false };
  if (/^(end|конец|в конец|конца)$/.test(s)) return { ms: Math.max(0, durationMs - 1000), relative: false };
  if (/^(middle|середина|на середину|половина)$/.test(s)) return { ms: Math.round(durationMs / 2), relative: false };
  if (s.endsWith('%')) {
    const n = parseFloat(s);
    if (Number.isFinite(n)) return { ms: Math.round(durationMs * n / 100), relative: false };
  }

  const sign = s.startsWith('+') ? 1 : s.startsWith('-') ? -1 : 0;
  const backwards = /\b(назад|back)\b/.test(s);
  const forwards = /\b(вперёд|вперед|forward)\b/.test(s);
  const relativeWord = backwards || forwards;
  const body = s.replace(/^[+-]/, '');

  // 1:20, 01:02:03
  const tc = body.match(/^(\d+):(\d{1,2})(?::(\d{1,2}))?$/);
  if (tc) {
    const ms = tc[3] !== undefined
      ? (+tc[1] * 3600 + +tc[2] * 60 + +tc[3]) * 1000
      : (+tc[1] * 60 + +tc[2]) * 1000;
    const relative = sign !== 0 || relativeWord;
    return { ms: (sign || (backwards ? -1 : 1)) * ms, relative };
  }

  // «20s», «1 min 20 sec», «80000ms», «20»
  const re = /(\d+(?:[.,]\d+)?)\s*(ms|мс|s|sec|сек[а-я]*|m|min|мин[а-я]*|h|ч|час[а-я]*)?/g;
  let total = 0;
  let found = false;
  let m;
  while ((m = re.exec(body))) {
    const n = parseFloat(m[1].replace(',', '.'));
    if (!Number.isFinite(n)) continue;
    const u = m[2] || '';
    let mult = 1000;                       // без единицы — секунды
    if (/^(ms|мс)$/.test(u)) mult = 1;
    else if (/^(m|min|мин)/.test(u)) mult = 60000;
    else if (/^(h|ч|час)/.test(u)) mult = 3600000;
    total += n * mult;
    found = true;
  }
  if (!found) return null;
  const rel = sign !== 0 || relativeWord;
  if (!rel) return { ms: Math.round(total), relative: false };
  const dir = sign || (backwards ? -1 : 1);
  return { ms: dir * Math.round(total), relative: true };
}

// Громкость: «50», «+10», «-10», «up», «down», «mute», «unmute».
function parseVolume(raw, current) {
  const s = String(raw || '').trim().toLowerCase().replace(/%|процент\w*/g, '').trim();
  if (!s) return null;
  if (/^(mute|off|тишина|без звука|выкл)$/.test(s)) return { mute: true };
  if (/^(unmute|on|вкл|верни)$/.test(s)) return { unmute: true };
  if (/^(max|макс\w*|full|всё|все|на всю)$/.test(s)) return { value: 100 };
  if (/^(min|мин\w*|ноль|нуль|0)$/.test(s)) return { value: 0 };
  if (/^(up|громче|\+)$/.test(s)) return { value: clamp(current + 10, 0, 100) };
  if (/^(down|тише|тише на|-)$/.test(s)) return { value: clamp(current - 10, 0, 100) };
  const n = parseFloat(s.replace(/[^\d.,+-]/g, '').replace(',', '.'));
  if (!Number.isFinite(n)) return null;
  if (s.startsWith('+')) return { value: clamp(current + n, 0, 100) };
  if (s.startsWith('-')) return { value: clamp(current - n, 0, 100) };
  return { value: clamp(n, 0, 100) };
}

function parseArgs(argv) {
  const opts = { _: [] };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a.startsWith('--')) {
      const key = a.slice(2);
      const next = argv[i + 1];
      if (next && !next.startsWith('--')) { opts[key] = next; i++; }
      else opts[key] = true;
    } else opts._.push(a);
  }
  return opts;
}

function openLocal(uri) {
  const cmd = process.platform === 'win32' ? `start "" "${uri}"`
    : process.platform === 'darwin' ? `open "${uri}"` : `xdg-open "${uri}"`;
  exec(cmd, { windowsHide: true });
}

// ---------- OAuth ----------
function getClientId() {
  // config.json is the runtime source (synced from .env by JARVIS), while
  // SPOTIFY_CLIENT_ID keeps standalone `node spotify_cli/spotify.mjs` usable.
  const cfg = readJson(CONFIG_FILE);
  return String(cfg?.clientId || process.env.SPOTIFY_CLIENT_ID || '').trim() || null;
}

async function tokenRequest(params) {
  const res = await fetch('https://accounts.spotify.com/api/token', {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams(params),
  });
  const text = await res.text();
  if (!res.ok) die(`Не удалось получить токен (${res.status}): ${text}`);
  const data = JSON.parse(text);
  const prev = readJson(TOKEN_FILE);
  if (!data.refresh_token && prev?.refresh_token) data.refresh_token = prev.refresh_token;
  data.expires_at = Date.now() + (data.expires_in ?? 3600) * 1000;
  writeJson(TOKEN_FILE, data);
  return data;
}

function waitForCode(state) {
  return new Promise((resolve, reject) => {
    const server = createServer((req, res) => {
      const url = new URL(req.url, `http://127.0.0.1:${PORT}`);
      if (url.pathname !== '/callback') { res.writeHead(404).end(); return; }
      const err = url.searchParams.get('error');
      const code = url.searchParams.get('code');
      const gotState = url.searchParams.get('state');
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
      if (err) {
        res.end(`<h2>Ошибка авторизации: ${err}</h2>`);
        server.close(); reject(new Error(err)); return;
      }
      if (gotState !== state) {
        res.end('<h2>Неверный state</h2>');
        server.close(); reject(new Error('state mismatch')); return;
      }
      res.end('<h2>✅ Готово, можно закрыть вкладку и вернуться в терминал.</h2>');
      server.close();
      resolve(code);
    });
    server.on('error', reject);
    server.listen(PORT, '127.0.0.1');
    setTimeout(() => { server.close(); reject(new Error('timeout')); }, 180000).unref();
  });
}

async function login(clientId) {
  if (!clientId) die('Укажи Client ID: node spotify.mjs login --client-id <ID>');
  writeJson(CONFIG_FILE, { clientId });

  const verifier = b64url(randomBytes(64));
  const challenge = sha256(verifier);
  const state = b64url(randomBytes(16));

  const auth = new URL('https://accounts.spotify.com/authorize');
  auth.searchParams.set('client_id', clientId);
  auth.searchParams.set('response_type', 'code');
  auth.searchParams.set('redirect_uri', REDIRECT_URI);
  auth.searchParams.set('code_challenge_method', 'S256');
  auth.searchParams.set('code_challenge', challenge);
  auth.searchParams.set('scope', SCOPES);
  auth.searchParams.set('state', state);

  const pending = waitForCode(state);
  console.log('Открываю браузер для авторизации Spotify...');
  console.log('Ссылка авторизации:\n' + auth.toString() + '\n');
  openLocal(auth.toString());

  const code = await pending;
  await tokenRequest({
    grant_type: 'authorization_code',
    code,
    redirect_uri: REDIRECT_URI,
    client_id: clientId,
    code_verifier: verifier,
  });
  console.log('✅ Авторизация сохранена в ' + TOKEN_FILE);
}

async function accessToken() {
  const tok = readJson(TOKEN_FILE);
  if (!tok?.access_token) die('Нет токена. Выполни: sp login --client-id <ID>');
  if (tok.expires_at && Date.now() < tok.expires_at - 60000) return tok.access_token;
  const refreshed = await tokenRequest({
    grant_type: 'refresh_token',
    refresh_token: tok.refresh_token,
    client_id: getClientId(),
  });
  return refreshed.access_token;
}

// ---------- Web API ----------
async function api(path, { method = 'GET', body } = {}) {
  const token = await accessToken();
  const res = await fetch(API + path, {
    method,
    headers: {
      Authorization: `Bearer ${token}`,
      ...(body ? { 'Content-Type': 'application/json' } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  if (res.status === 204) return null;
  const text = await res.text();
  if (!res.ok) {
    let reason = text;
    try { reason = JSON.parse(text)?.error?.message ?? text; } catch {}
    const err = new Error(`API ${res.status}: ${reason}`);
    err.status = res.status;
    throw err;
  }
  if (!text) return null;
  try { return JSON.parse(text); } catch { return text; }
}

// Умный поиск с приоритизацией оригиналов
async function searchTracks(q, limit = 8) {
  const want = Math.max(1, Math.min(Number(limit) || 8, 50));
  const items = [];
  const seen = new Set();
  // Spotify rejects track search limits above 10 with "Invalid limit",
  // so fetch results in pages of at most 10.
  for (let offset = 0; offset < want; offset += 10) {
    const pageSize = Math.min(10, want - offset);
    const data = await api(
      `/search?q=${encodeURIComponent(q)}&type=track&limit=${pageSize}&offset=${offset}`
    );
    const batch = data?.tracks?.items ?? [];
    for (const item of batch) {
      if (!item?.uri || seen.has(item.uri)) continue;
      seen.add(item.uri);
      items.push(item);
    }
    if (batch.length < pageSize) break;
  }
  if (!items.length) return [];

  const lowerQ = q.toLowerCase();
  const words = lowerQ.split(/\s+/).filter(w => w.length > 2);

  // Сортировка: оригиналы выше каверов/трибьютов (если в запросе нет слова cover)
  const isLookingForCover = lowerQ.includes('cover') || lowerQ.includes('кавер');

  items.sort((a, b) => {
    const aName = (a.name + ' ' + artists(a)).toLowerCase();
    const bName = (b.name + ' ' + artists(b)).toLowerCase();

    if (!isLookingForCover) {
      const aIsCover = aName.includes('cover') || aName.includes('кавер') || aName.includes('tribute');
      const bIsCover = bName.includes('cover') || bName.includes('кавер') || bName.includes('tribute');
      if (aIsCover && !bIsCover) return 1;
      if (!aIsCover && bIsCover) return -1;
    }

    // Совпадение слов запроса
    const aMatches = words.filter(w => aName.includes(w)).length;
    const bMatches = words.filter(w => bName.includes(w)).length;
    if (bMatches !== aMatches) return bMatches - aMatches;

    return 0;
  });

  return items.slice(0, want);
}

// --- Нечёткое сопоставление: слова запроса против названия/исполнителя/альбома ---
const STOP_WORDS = new Set([
  'включи', 'врубай', 'поставь', 'запусти', 'песня', 'песню', 'песни', 'трек', 'трека',
  'альбом', 'альбома', 'album', 'track', 'song', 'playlist', 'плейлист', 'музыка', 'музыку',
  'какую', 'какой', 'нибудь', 'что', 'мне', 'пожалуйста', 'плиз', 'the', 'a', 'an', 'of',
  'в', 'на', 'и', 'с', 'по', 'для',
]);

function significantWords(q) {
  return q.toLowerCase()
    .split(/[^\p{L}\p{N}]+/u)
    .filter(w => w && !STOP_WORDS.has(w));
}

// Название без уточнений: «Cristal & МОЁТ (feat. …) - Remix» → «Cristal & МОЁТ»
function baseTitle(name) {
  return String(name || '')
    .replace(/[([][^)\]]*[)\]]/g, ' ')
    .replace(/\s*[-–—]\s*(?:remix|rmx|remaster\w*|live|version|edit|sped\s*up|slowed|nightcore).*$/i, ' ')
    .trim();
}

// Версии, которые НЕ оригинал: ремиксы, фиты, каверы, ускоренные…
const VERSION_TAGS = [
  [/\b(remix|rmx|remixed|mashup|bootleg)\b/i, /ремикс|remix|rmx/i, 0.55],
  [/\b(sped\s*up|slowed|reverb|nightcore|8d|bass\s*boost)\b/i, /sped|slowed|nightcore|реверб|ускорен/i, 0.5],
  [/\b(cover|tribute|karaoke|instrumental)\b|\(минус\)/i, /cover|кавер|instrumental|минус|karaoke/i, 0.6],
];

function versionPenalty(t, q) {
  const text = `${t.name || ''} ${artists(t)} ${t.album?.name ?? ''}`;
  let penalty = 0;
  for (const [re, askedRe, weight] of VERSION_TAGS) {
    if (re.test(text) && !askedRe.test(q)) penalty += weight;
  }
  return penalty;
}

function tokenize(text) {
  return String(text || '').toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);
}

// Взвешенное совпадение: слово в названии/основном исполнителе важнее, чем в фите или альбоме
function matchScoreParts(q, parts) {
  const words = significantWords(q);
  if (!words.length) return 0;
  let hit = 0;
  for (const w of words) {
    let best = 0;
    for (const p of parts) {
      if (!p.text) continue;
      if (tokenize(p.text).some((t) => fuzzyWord(w, t))) best = Math.max(best, p.weight);
    }
    hit += best;
  }
  return hit / words.length + (hit >= words.length - 0.001 ? 0.4 : 0);
}

function matchScore(q, text) {
  return matchScoreParts(q, [{ text, weight: 1 }]);
}

function trackParts(t) {
  return [
    { text: baseTitle(t.name), weight: 1.25 },                         // название важнее исполнителя
    { text: t.artists?.[0]?.name ?? '', weight: 1.0 },                 // основной исполнитель
    { text: (t.artists || []).slice(1).map((a) => a.name).join(' '), weight: 0.55 }, // фиты
    { text: t.album?.name ?? '', weight: 0.45 },                       // альбом
  ];
}

function hasWord(word, text) {
  return word ? tokenize(text).some((t) => fuzzyWord(word, t)) : false;
}

function trackScore(q, t) {
  let score = matchScoreParts(q, trackParts(t)) - versionPenalty(t, q);
  // «the weeknd холод», «моргенштерн айс»: исполнитель назван первым — это сильный признак
  const first = significantWords(q)[0];
  if (hasWord(first, t.artists?.[0]?.name ?? '')) score += 0.35;
  return score;
}

function albumParts(a) {
  return [
    { text: a.name, weight: 1.2 },
    { text: baseTitle(a.name), weight: 1.0 },
    { text: (a.artists || []).map((x) => x.name).join(' '), weight: 1.0 },
  ];
}

function albumScore(q, a) {
  return matchScoreParts(q, albumParts(a)) - versionPenalty({ name: a.name, artists: a.artists }, q);
}

function levenshtein(a, b) {
  if (a === b) return 0;
  if (!a.length) return b.length;
  if (!b.length) return a.length;
  let prev = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const cur = [i];
    for (let j = 1; j <= b.length; j++) {
      cur[j] = Math.min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
    }
    prev = cur;
  }
  return prev[b.length];
}

const TRANSLIT = { а: 'a', б: 'b', в: 'v', г: 'g', д: 'd', е: 'e', ё: 'e', ж: 'zh', з: 'z', и: 'i',
  й: 'y', к: 'k', л: 'l', м: 'm', н: 'n', о: 'o', п: 'p', р: 'r', с: 's', т: 't', у: 'u',
  ф: 'f', х: 'h', ц: 'ts', ч: 'ch', ш: 'sh', щ: 'sch', ъ: '', ы: 'y', ь: '', э: 'e', ю: 'yu', я: 'ya' };
const translit = (s) => s.toLowerCase().replace(/[а-яё]/g, (ch) => TRANSLIT[ch] ?? ch);

// «alive» ≈ «live», «моргенштерн» ≈ «morgenshtern» при опечатках
function fuzzyWord(w, token) {
  if (token === w) return true;
  // вхождение слова в более длинное — только если длины близки («live»⊂«alive»),
  // иначе «кристалл» цепляется за исполнителя «кристаллносец»
  if (token.includes(w) && (w.length < 4 ? token.length <= w.length + 2 : token.length <= w.length + 3)) {
    return true;
  }
  const wl = translit(w);
  const tl = translit(token);
  if (wl === tl) return true;
  const maxd = w.length >= 8 ? 2 : w.length >= 5 ? 1 : 0;
  return maxd > 0 && levenshtein(wl, tl) <= maxd;
}

async function searchAlbums(q, limit = 8) {
  const data = await api(`/search?q=${encodeURIComponent(q)}&type=album&limit=${limit}`);
  return data?.albums?.items ?? [];
}

// Spotify плохо ищет, если артист стоит в конце через запятую.
// Пробуем несколько вариантов: как есть, «артист + первый кусок», без запятых.
async function searchAlbumVariants(q, limit = 8) {
  const variants = new Set([q]);
  const parts = q.split(',').map((s) => s.trim()).filter(Boolean);
  if (parts.length > 1) {
    variants.add(`${parts[parts.length - 1]} ${parts[0]}`.trim());
    variants.add(parts.join(' ').trim());
  }
  const all = [];
  for (const variant of [...variants].slice(0, 3)) {
    const items = await searchAlbums(variant, limit).catch(() => []);
    all.push(...items);
  }
  return [...new Map(all.map((a) => [a.uri, a])).values()];
}

async function searchPlaylists(q, limit = 10) {
  const data = await api(`/search?q=${encodeURIComponent(q)}&type=playlist&limit=${limit}`);
  return data?.playlists?.items ?? [];
}

const albumText = (a) => `${a.name} ${a.artists.map((x) => x.name).join(' ')}`;
const trackText = (t) => `${t.name} ${artists(t)} ${t.album?.name ?? ''}`;

// Ищем исполнителя, которого назвали в начале запроса (если Spotify не подмешал его в выдачу)
async function resolveArtist(q) {
  const words = significantWords(q);
  const norm = (s) => translit(s).replace(/[^a-z0-9]/g, '');
  for (let n = Math.min(3, words.length); n >= 1; n--) {
    const cand = words.slice(0, n).join(' ');
    const nc = norm(cand);
    if (nc.length < 3) continue;
    const data = await api(`/search?q=${encodeURIComponent(cand)}&type=artist&limit=5`).catch(() => null);
    let best = null;
    let bestBase = 0;
    let bestLen = Infinity;
    for (const a of data?.artists?.items ?? []) {
      const na = norm(a.name);
      const base = na === nc ? 3 : na.includes(nc) ? 2 : nc.includes(na) ? 1 : 0;
      // при равном совпадении выбираем имя, ближайшее по длине (MORGENSHTERN, а не «Никита Моргенштерн»)
      if (base > bestBase || (base === bestBase && base && Math.abs(na.length - nc.length) < bestLen)) {
        best = a;
        bestBase = base;
        bestLen = Math.abs(na.length - nc.length);
      }
    }
    if (best) return best;
  }
  return null;
}

async function artistTopTrack(artist, q, exclude = null) {
  // top-tracks у многих приложений отдаёт 403 — берём выдачу по фильтру artist:
  const data = await api(`/search?q=${encodeURIComponent('artist:' + artist.name)}&type=track&limit=10`)
    .catch((e) => {
      if (process.env.SP_DEBUG) console.error('[dbg] artist search:', e.message);
      return null;
    });
  let tracks = (data?.tracks?.items ?? [])
    .filter((t) => artists(t).toLowerCase().includes(artist.name.toLowerCase()));
  if (exclude) {
    const fresh = tracks.filter((t) => !exclude.has(t.uri));
    if (fresh.length) tracks = fresh;
  }
  if (!tracks.length) return null;
  let best = tracks[0];
  let bestScore = -1;
  for (const t of tracks) {
    const s = matchScore(q, trackText(t));
    if (s > bestScore) { best = t; bestScore = s; }
  }
  return best;
}

// Выбор лучшего результата: трек или альбом, с учётом слов запроса и их порядка в выдаче
async function smartPick(q, { forceAlbum = false, different = false } = {}) {
  const recent = different ? new Set(recentUris()) : null;
  const [rawTracks, rawAlbums] = await Promise.all([
    searchTracks(q, 10).catch(() => []),
    searchAlbumVariants(q.replace(/\b(?:альбом\w*|album)\b/gi, ' ').trim() || q, 8).catch(() => []),
  ]);
  // «другую песню» — прошлые треки из выдачи убираем
  const freshTracks = recent ? rawTracks.filter((t) => !recent.has(t.uri)) : rawTracks;
  const freshAlbums = recent ? rawAlbums.filter((a) => !recent.has(a.uri)) : rawAlbums;
  const tracks = freshTracks.length ? freshTracks : rawTracks;
  const albums = freshAlbums.length ? freshAlbums : rawAlbums;
  const wantAlbum = forceAlbum || /\b(альбом|album)\b/i.test(q);

  let bestTrack = null;
  tracks.forEach((t, i) => {
    const s = trackScore(q, t) - i * 0.01;
    if (!bestTrack || s > bestTrack.score) bestTrack = { item: t, kind: 'track', score: s };
  });
  let bestAlbum = null;
  albums.forEach((a, i) => {
    const s = albumScore(q, a) - i * 0.01;
    const titleHits = matchScore(q, baseTitle(a.name));
    if (!bestAlbum || s > bestAlbum.score) bestAlbum = { item: a, kind: 'album', score: s, titleHits };
  });

  const wantsLive = /\b(live|лайв|концерт\w*)\b/i.test(q);

  if (wantAlbum && bestAlbum && bestAlbum.score >= 0.6) return bestAlbum;
  if (wantAlbum) return null;
  if (bestAlbum && !bestTrack) return bestAlbum;
  if (bestAlbum) {
    // альбом выигрывает, если он заметно лучше трека, либо это явно «live»-релиз
    if (bestAlbum.score > bestTrack.score + 0.05) return bestAlbum;
    if (wantsLive && bestAlbum.score >= bestTrack.score) return bestAlbum;
  }

  if (process.env.SP_DEBUG) {
    console.error('[dbg] tracks:', tracks.slice(0, 5).map((t) => `[${trackScore(q, t).toFixed(2)}] ${artists(t)} — ${t.name}`));
  }
  // Если исполнитель назван первым, а Spotify его выбросил из выдачи — берём его трек
  const named = await resolveArtist(q);
  if (process.env.SP_DEBUG) console.error('[dbg] named:', named?.name, '| track:', bestTrack?.item?.name, bestTrack?.score);

  // «Включи другую песню Викенда»: нужен ДРУГОЙ трек этого исполнителя,
  // а не тот же самый — берём следующий по популярности из его выдачи.
  if (different && named) {
    const top = await artistTopTrack(named, q, recent);
    if (top) {
      bestTrack = { item: top, kind: 'track', score: Math.max(bestTrack?.score ?? -1, trackScore(q, top)) };
      if (process.env.SP_DEBUG) console.error('[dbg] different →', artists(top), '—', top.name);
    }
  }

  // Подменять найденный трек артистом можно, только если артист назван ПЕРВЫМ:
  // «the weeknd холод» → The Weeknd, но «кристалл майот» остаётся оригиналом
  // Cristal & МОЁТ (MAYOT здесь — совпадение поиска по артистам, а не ведущий).
  const firstWord = significantWords(q)[0];
  const namedIsLead = Boolean(named && firstWord && hasWord(firstWord, named.name));
  if (namedIsLead && bestTrack && !artists(bestTrack.item).toLowerCase().includes(named.name.toLowerCase())) {
    // Подменяем трек, только если исполнитель закрывает слово запроса, которое
    // найденный трек вообще не покрывает: «the weeknd холод» → The Weeknd,
    // но «кристалл майот» не превращается в «Малый Кристалл».
    const missing = significantWords(q).filter((w) => !hasWord(w, trackText(bestTrack.item)));
    const adds = missing.filter((w) => hasWord(w, named.name));
    if (adds.length) {
      const top = await artistTopTrack(named, q);
      if (top) {
        bestTrack = { item: top, kind: 'track', score: Math.max(bestTrack.score, trackScore(q, top)) };
      }
    }
  }

  if (bestAlbum && bestTrack && bestAlbum.score >= bestTrack.score && bestAlbum.titleHits >= 1.5) {
    return bestAlbum;
  }
  return bestTrack;
}

async function playContext(album) {
  let deviceId;
  try {
    deviceId = await activeDeviceId();
  } catch {
    openLocal(album.uri);
    return;
  }
  try {
    await api(`/me/player/play?device_id=${encodeURIComponent(deviceId)}`, {
      method: 'PUT',
      body: { context_uri: album.uri },
    });
  } catch (e) {
    if (e.status === 403 || e.status === 404) return openLocal(album.uri);
    throw e;
  }
}

// Update (or create once) a private "JARVIS Mix" playlist and return its id.
// Playing a playlist context lets Spotify continue with autoplay/radio after
// the last track instead of stopping at the end of an explicit URI list.
async function ensureMixPlaylist(uris) {
  const me = await api('/me');
  if (!me?.id) throw new Error('NO_USER');
  const replaceTracks = async (playlistId) => {
    const path = `/playlists/${encodeURIComponent(playlistId)}`;
    try {
      await api(`${path}/items`, { method: 'PUT', body: { uris } });
    } catch (error) {
      if (error.status !== 403 && error.status !== 404) throw error;
      await api(`${path}/tracks`, { method: 'PUT', body: { uris } });
    }
  };

  let state = readJson(MIX_STATE_FILE);
  let playlistId = state?.userId === me.id && state?.playlistId ? state.playlistId : null;
  if (playlistId) {
    try {
      await replaceTracks(playlistId);
      return playlistId;
    } catch (error) {
      if (error.status !== 403 && error.status !== 404) throw error;
      playlistId = null;
    }
  }

  const created = await api(`/users/${encodeURIComponent(me.id)}/playlists`, {
    method: 'POST',
    body: {
      name: 'JARVIS Mix',
      public: false,
      description: 'Auto-generated mix from JARVIS. Updated on every new set.',
    },
  });
  if (!created?.id) throw new Error('PLAYLIST_CREATE_FAILED');
  playlistId = created.id;
  await replaceTracks(playlistId);
  try {
    writeJson(MIX_STATE_FILE, { userId: me.id, playlistId });
  } catch {}
  return playlistId;
}

async function activeDeviceId() {
  try {
    const p = await api('/me/player');
    if (p?.device?.id && !p.device.is_restricted) return p.device.id;
  } catch {}

  const d = await api('/me/player/devices');
  const list = (d?.devices ?? []).filter((x) => !x.is_restricted);
  if (!list.length) throw new Error('NO_DEVICE');
  const pick = list.find((x) => x.is_active) ?? list[0];
  return pick.id;
}

// Устройство для изменения громкости: id + текущий уровень.
async function activeDevice() {
  try {
    const p = await api('/me/player');
    if (p?.device) return p.device;
  } catch {}
  const d = await api('/me/player/devices');
  const list = (d?.devices ?? []).filter((x) => !x.is_restricted);
  return list.find((x) => x.is_active) ?? list[0] ?? null;
}

const deviceQuery = (dev) => (dev?.id ? `?device_id=${encodeURIComponent(dev.id)}` : '');

// Быстрый запуск воспроизведения без лишних ожиданий
async function playTrack(track) {
  let deviceId;
  try {
    deviceId = await activeDeviceId();
  } catch {
    // Десктопный клиент выключен или недоступен — запускаем по протоколу
    openLocal(track.uri);
    return;
  }

  const path = `/me/player/play?device_id=${encodeURIComponent(deviceId)}`;

  // Пробуем context_uri (самый стабильный для десктопа)
  if (track.album?.uri) {
    try {
      await api(path, { method: 'PUT', body: { context_uri: track.album.uri, offset: { uri: track.uri } } });
      return;
    } catch (e) {
      if (e.status === 403) {
        // Fallback при отсутствии Premium
        openLocal(track.uri);
        return;
      }
    }
  }

  // Запасной API вариант (список uris)
  try {
    await api(path, { method: 'PUT', body: { uris: [track.uri] } });
  } catch {
    openLocal(track.uri);
  }
}

function shuffleInPlace(items) {
  for (let i = items.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [items[i], items[j]] = [items[j], items[i]];
  }
  return items;
}

async function mapLimit(items, concurrency, worker) {
  const results = new Array(items.length);
  let cursor = 0;
  const runners = Array.from({ length: Math.min(concurrency, items.length) }, async () => {
    while (true) {
      const index = cursor++;
      if (index >= items.length) return;
      try {
        results[index] = await worker(items[index], index);
      } catch {
        results[index] = null;
      }
    }
  });
  await Promise.all(runners);
  return results;
}

function splitArtistNames(raw) {
  return String(raw || '')
    .split(/\s*[,;+&]\s*|\s+(?:и|and)\s+/i)
    .map((name) => name.trim().replace(/^["'«»]+|["'«»]+$/g, '').trim())
    .filter(Boolean);
}

// Explicit artists for a set: `artists` array wins, then comma/"и"-joined
// `artist`, then the legacy mode=artist fallback to brief.
function requestedArtists(spec) {
  const names = [];
  if (Array.isArray(spec.artists)) {
    for (const item of spec.artists) {
      if (typeof item === 'string') names.push(...splitArtistNames(item));
    }
  }
  if (!names.length && typeof spec.artist === 'string' && spec.artist.trim()) {
    names.push(...splitArtistNames(spec.artist));
  }
  if (!names.length && spec.mode === 'artist' && typeof spec.brief === 'string' && spec.brief.trim()) {
    names.push(spec.brief.trim());
  }
  const seen = new Set();
  return names.filter((name) => {
    const key = name.toLowerCase().replace(/\s+/g, ' ').trim();
    if (!key || seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function trackMatchesArtist(track, artist) {
  const targetId = artist?.id ? String(artist.id) : '';
  const targetName = String(artist?.name || '').toLowerCase().replace(/\s+/g, ' ').trim();
  return (track?.artists || []).some((item) => {
    if (targetId && item?.id && String(item.id) === targetId) return true;
    const name = String(item?.name || '').toLowerCase().replace(/\s+/g, ' ').trim();
    return Boolean(targetName && name === targetName);
  });
}

function artistTextMatches(wantedArtist, track) {
  const wanted = significantWords(wantedArtist);
  if (!wanted.length) return true;
  const haystack = (track?.artists || []).map((item) => item?.name || '').join(' ');
  const matched = wanted.filter((word) => hasWord(word, haystack)).length;
  return matched >= Math.max(1, wanted.length - 1);
}

async function resolveCandidate(text) {
  const tracks = await searchTracks(text, 6).catch(() => []);
  if (!tracks.length) return null;
  // "Artist - Title" candidates must keep the requested artist; otherwise a
  // hallucinated title can silently resolve to an unrelated artist's song.
  const separator = text.match(/\s+[-–—]\s+/);
  const wantedArtist = separator ? text.slice(0, separator.index).trim() : '';
  let best = null;
  let bestScore = -Infinity;
  for (const track of tracks) {
    if (wantedArtist && !artistTextMatches(wantedArtist, track)) continue;
    const score = trackScore(text, track);
    if (score > bestScore) {
      best = track;
      bestScore = score;
    }
  }
  if (!best || bestScore < 0.8) return null;
  return best;
}

function releaseYear(entity) {
  const date = entity?.release_date || entity?.album?.release_date || '';
  const year = Number(String(date).slice(0, 4));
  return Number.isFinite(year) && year > 1900 ? year : null;
}

function eraAllows(track, era, yearMax = null) {
  if (!era || era === 'any') return true;
  const year = releaseYear(track);
  if (!year) return false;
  const now = new Date().getFullYear();
  if (era === 'old') return year <= (Number(yearMax) || now - 3);
  if (era === 'new') return year >= (Number(yearMax) || now - 1);
  return true;
}

async function artistCatalog(artistName, wanted, brief = '', era = 'any', yearMax = null) {
  const artist = await resolveArtist(artistName);
  if (!artist) {
    if (process.env.SP_DEBUG) console.error('[dbg] artist not resolved:', artistName);
    return { artist: null, tracks: [] };
  }
  if (process.env.SP_DEBUG) console.error('[dbg] artist:', artist.name, artist.id);

  // Track search in pages of 10 is fast and does not hit the strict
  // /albums/{id}/tracks rate limit. Every result is checked against the
  // resolved artist id/name, so lookalike artists ("MORGENSHTERN" by someone
  // else, "Badshah" for "Badcurt") are discarded.
  const pagesNeeded = Math.min(5, Math.max(1, Math.ceil(wanted / 7)));
  const offsets = Array.from({ length: pagesNeeded }, (_, index) => index * 10);
  const wantsVersion = /live|remix|rmx|bonus|instrumental|karaoke|sped\s*up|slowed/i.test(brief);
  const badVersion = /live|remix|rmx|bonus|commentary|instrumental|karaoke|sped\s*up|slowed|skit|interlude|intro/i;
  const seen = new Set();
  const seenTitles = new Set();

  const pageBuckets = await mapLimit(offsets, 2, async (offset) => {
    const data = await api(
      `/search?q=${encodeURIComponent(artist.name)}&type=track&limit=10&offset=${offset}`
    ).catch((error) => {
      if (process.env.SP_DEBUG) console.error('[dbg] artist tracks:', error.message);
      return null;
    });
    const bucket = [];
    for (const item of data?.tracks?.items ?? []) {
      if (!item?.uri || seen.has(item.uri)) continue;
      if ((item.duration_ms ?? 0) < 45000) continue;
      if (!wantsVersion && badVersion.test(`${item.name} ${item.album?.name ?? ''}`)) continue;
      if (!eraAllows(item, era, yearMax)) continue;
      if (!trackMatchesArtist(item, artist)) continue;
      const titleKey = String(item.name || '').toLowerCase().replace(/\s+/g, ' ').trim();
      if (!titleKey || seenTitles.has(titleKey)) continue;
      seen.add(item.uri);
      seenTitles.add(titleKey);
      bucket.push(item);
    }
    return bucket.length ? shuffleInPlace(bucket) : null;
  });

  const buckets = pageBuckets.filter(Boolean);
  // Round-robin across pages so one page's ranking cannot dominate the set.
  const tracks = [];
  let progress = true;
  while (tracks.length < wanted && progress) {
    progress = false;
    for (const bucket of buckets) {
      const item = bucket.shift();
      if (!item) continue;
      progress = true;
      tracks.push(item);
      if (tracks.length >= wanted) break;
    }
  }
  return { artist, tracks };
}

// Build a playable set from an LLM brief.
//
// Explicit artists (one or several) are built strictly from those artists'
// catalogs; LLM-provided candidates and raw brief searches are ignored in that
// mode so a hallucinated title/artist can never add an unrelated song.
// Mood/auto sets use candidate "Artist - Title" strings validated through
// Spotify search, then fall back to a brief search.
async function buildSet(spec) {
  const count = clamp(Number(spec.count) || 12, 3, 50);
  const era = String(spec.era || 'any').toLowerCase();
  const yearMax = Number(spec.year_max) || null;
  const queueOnly = spec.queue_only === true;
  const chosen = [];
  const seen = new Set();
  const add = (track) => {
    if (!track?.uri || !track.uri.startsWith('spotify:track:') || seen.has(track.uri)) return;
    if ((track.duration_ms ?? 0) < 45000) return;
    if (!eraAllows(track, era, yearMax)) return;
    seen.add(track.uri);
    chosen.push(track);
  };

  const explicitArtists = requestedArtists(spec);
  let resultArtist = explicitArtists.length
    ? explicitArtists.join(', ')
    : (spec.artist || null);
  let resultArtists = explicitArtists;

  if (explicitArtists.length) {
    const perArtist = Math.min(30, Math.max(4, Math.ceil(count / explicitArtists.length) + 3));
    const catalogs = await Promise.all(
      explicitArtists.map((name) =>
        artistCatalog(name, perArtist, spec.brief || '', era, yearMax).catch(() => ({
          artist: null,
          tracks: [],
        }))
      )
    );
    const missing = explicitArtists.filter((_, index) => !catalogs[index].artist);
    if (missing.length) {
      return { ok: false, error: `Could not find artist: ${missing.join(', ')}` };
    }
    resultArtist = catalogs.map((catalog) => catalog.artist.name).join(', ');
    resultArtists = catalogs.map((catalog) => catalog.artist.name);

    // Balanced round-robin across the requested artists, then shuffle.
    const queues = catalogs.map((catalog) => catalog.tracks.slice());
    let progress = true;
    while (chosen.length < count && progress) {
      progress = false;
      for (const queue of queues) {
        while (queue.length && chosen.length < count) {
          const before = chosen.length;
          add(queue.shift());
          if (chosen.length > before) {
            progress = true;
            break;
          }
        }
        if (chosen.length >= count) break;
      }
    }
    if (!chosen.length) {
      return {
        ok: false,
        error: `No matching tracks found for: ${explicitArtists.join(', ')}`,
      };
    }
  } else {
    const candidates = (spec.candidates ?? [])
      .slice(0, 40)
      .filter((query) => typeof query === 'string' && query.trim())
      .map((query) => query.trim());
    const resolved = await mapLimit(candidates, 4, (query) => resolveCandidate(query));
    for (const track of resolved) {
      if (chosen.length >= count) break;
      if (track) add(track);
    }

    const fallbackQueries = [spec.brief, ...(spec.queries ?? [])]
      .map((query) => String(query || '').trim())
      .filter(Boolean);
    for (const query of fallbackQueries) {
      if (chosen.length >= count) break;
      const tracks = await searchTracks(query, Math.min(10, count)).catch(() => []);
      for (const track of tracks) {
        if (chosen.length >= count) break;
        if (/karaoke|instrumental|cover/i.test(`${track.name} ${track.album?.name ?? ''}`)) continue;
        add(track);
      }
    }
  }

  if (!chosen.length) {
    return { ok: false, error: 'No tracks found for this request' };
  }
  if (spec.shuffle !== false) shuffleInPlace(chosen);
  const finalTracks = chosen.slice(0, count);
  const resultTracks = finalTracks.map((track) => ({
    uri: track.uri,
    name: track.name,
    artists: artists(track),
    album: track.album?.name ?? '',
    year: releaseYear(track),
  }));

  if (spec.dry_run === true) {
    return {
      ok: true,
      count: finalTracks.length,
      dry_run: true,
      artist: resultArtist,
      artists: resultArtists,
      tracks: resultTracks,
    };
  }

  if (queueOnly) {
    let queued = 0;
    const existing = new Set();
    try {
      const queue = await api('/me/player/queue');
      if (queue?.currently_playing?.uri) existing.add(queue.currently_playing.uri);
      for (const item of queue?.queue ?? []) {
        const uri = item?.uri || item?.track?.uri;
        if (uri) existing.add(uri);
      }
    } catch {}
    for (const track of finalTracks) {
      if (existing.has(track.uri)) continue;
      try {
        await api(`/me/player/queue?uri=${encodeURIComponent(track.uri)}`, {
          method: 'POST',
        });
        queued += 1;
        existing.add(track.uri);
        markRecent(track.uri);
      } catch (error) {
        if (process.env.SP_DEBUG) console.error('[dbg] queue:', error.message);
      }
    }
    if (!queued) {
      return { ok: false, error: 'Could not add tracks to the queue' };
    }
    return {
      ok: true,
      count: queued,
      queued: true,
      artist: resultArtist,
      artists: resultArtists,
      tracks: resultTracks,
    };
  }

  let deviceId;
  try {
    deviceId = await activeDeviceId();
  } catch {
    return { ok: false, error: 'No active Spotify device' };
  }

  const uris = finalTracks.map((track) => track.uri);
  let playback = 'tracks';
  let playlistUri = null;
  try {
    const playlistId = await ensureMixPlaylist(uris);
    await api(`/me/player/play?device_id=${encodeURIComponent(deviceId)}`, {
      method: 'PUT',
      body: { context_uri: `spotify:playlist:${playlistId}` },
    });
    playback = 'playlist';
    playlistUri = `spotify:playlist:${playlistId}`;
  } catch (error) {
    if (process.env.SP_DEBUG) console.error('[dbg] mix playlist fallback:', error.message);
    // Fallback for tokens without playlist-modify-private (old behavior).
    await api(`/me/player/play?device_id=${encodeURIComponent(deviceId)}`, {
      method: 'PUT',
      body: { uris },
    });
  }
  for (const track of finalTracks) markRecent(track.uri);

  return {
    ok: true,
    count: finalTracks.length,
    artist: resultArtist,
    artists: resultArtists,
    tracks: resultTracks,
    playback,
    playlist: playlistUri,
  };
}

// ---------- Команды ----------
const opts = parseArgs(process.argv.slice(2));
const cmd = opts._[0];
const arg = opts._.slice(1).join(' ');

const commands = {
  async login() { await login(opts['client-id'] || getClientId()); },

  async search() {
    if (!arg) die('Укажи запрос: sp search "запрос"');
    const [tracks, albums] = await Promise.all([
      searchTracks(arg, Number(opts.limit ?? 8)),
      searchAlbums(arg, 5),
    ]);
    if (!tracks.length && !albums.length) return console.log('Ничего не найдено.');
    tracks.forEach((t, i) => {
      console.log(`${i + 1}. ${artists(t)} — ${t.name} [${fmtMs(t.duration_ms)}]`);
      console.log(`   ${t.uri}`);
    });
    albums.forEach((a) => {
      console.log(`   альбом: ${artists(a)} — ${a.name}`);
      console.log(`   ${a.uri}`);
    });
  },

  async play() {
    if (!arg) die('Укажи запрос: sp play "artist - title"');
    const different = Boolean(opts.different);
    if (opts.index) {
      // явный выбор номера — прежнее поведение по списку треков
      const tracks = await searchTracks(arg, Math.max(Number(opts.index), 8));
      if (!tracks.length) die('Ничего не найдено.');
      const t = tracks[Math.max(1, Number(opts.index)) - 1];
      if (!t) die(`Нет результата №${opts.index}`);
      await playTrack(t);
      markRecent(t.uri);
      return console.log(`▶ ${artists(t)} — ${t.name}`);
    }
    const pick = await smartPick(arg, { forceAlbum: Boolean(opts.album), different });
    if (!pick) die('Ничего не найдено.');
    if (pick.kind === 'album') {
      await playContext(pick.item);
      markRecent(pick.item.uri);
      return console.log(`▶ альбом: ${artists(pick.item)} — ${pick.item.name}`);
    }
    await playTrack(pick.item);
    markRecent(pick.item.uri);
    console.log(`▶ ${artists(pick.item)} — ${pick.item.name}`);
  },

  async pick() {
    // только выбор без запуска — для проверок
    if (!arg) die('Укажи запрос: sp pick "запрос"');
    const pick = await smartPick(arg, { forceAlbum: Boolean(opts.album), different: Boolean(opts.different) });
    if (!pick) return console.log('Ничего не найдено.');
    console.log(pick.kind === 'album'
      ? `альбом: ${artists(pick.item)} — ${pick.item.name}`
      : `${artists(pick.item)} — ${pick.item.name}`);
  },

  async 'play-uri'() {
    if (!arg) die('Укажи URI: sp play-uri spotify:<track|album>:<id>');
    if (arg.startsWith('spotify:album:')) {
      const id = arg.replace(/^spotify:album:/, '');
      try {
        const a = await api(`/albums/${encodeURIComponent(id)}`);
        await playContext(a);
        markRecent(a.uri);
        return console.log(`▶ альбом: ${artists(a)} — ${a.name}`);
      } catch {
        openLocal(arg);
        return console.log('▶ ' + arg);
      }
    }
    const id = arg.replace(/^spotify:track:/, '');
    let t;
    try {
      t = await api(`/tracks/${encodeURIComponent(id)}`);
      await playTrack(t);
      markRecent(t.uri);
    } catch {
      openLocal(arg);
    }
    console.log('▶ ' + (t ? `${artists(t)} — ${t.name}` : arg));
  },

  async 'play-tracks'() {
    const uris = opts._.slice(1).filter((value) => /^spotify:track:[A-Za-z0-9]+$/.test(value));
    if (!uris.length) die('Укажи треки: sp play-tracks spotify:track:<id> ...');
    let deviceId;
    try {
      deviceId = await activeDeviceId();
    } catch {
      die('Нет активного устройства Spotify.');
    }
    await api(`/me/player/play?device_id=${encodeURIComponent(deviceId)}`, {
      method: 'PUT',
      body: { uris: uris.slice(0, 100) },
    });
    if (opts.json) return console.log(JSON.stringify({ count: uris.length, uris }));
    console.log(`▶ ${uris.length} треков`);
  },

  async 'build-set'() {
    let raw = '';
    try {
      raw = readFileSync(0, 'utf8');
    } catch {}
    let spec = {};
    if (raw.trim()) {
      try {
        spec = JSON.parse(raw);
      } catch {
        return console.log(JSON.stringify({ ok: false, error: 'build-set: bad JSON' }));
      }
    } else {
      spec = {
        brief: arg,
        mode: opts.mode || 'auto',
        artist: opts.artist || '',
        count: Number(opts.count) || 12,
        shuffle: opts.shuffle !== 'false',
      };
    }
    if (!spec.brief && !spec.artist) {
      return console.log(JSON.stringify({ ok: false, error: 'нужен brief или artist' }));
    }
    try {
      const result = await buildSet(spec);
      console.log(JSON.stringify(result));
      if (!result.ok) process.exitCode = 1;
    } catch (error) {
      console.log(JSON.stringify({ ok: false, error: String(error?.message || error) }));
      process.exitCode = 1;
    }
  },

  async pause() {
    try {
      await api('/me/player/pause', { method: 'PUT' });
      console.log('⏸ Пауза');
    } catch {
      // Fallback на глобальную медиа-клавишу, если нет Premium
      exec('powershell -NoProfile -Command "[Win32.Keyboard]::keybd_event(0xB3, 0, 0, [UIntPtr]::Zero); [Win32.Keyboard]::keybd_event(0xB3, 0, 2, [UIntPtr]::Zero)"');
      console.log('⏸ Пауза (media key)');
    }
  },

  async resume() {
    try {
      await api('/me/player/play', { method: 'PUT' });
      console.log('▶ Продолжаю');
    } catch {
      exec('powershell -NoProfile -Command "[Win32.Keyboard]::keybd_event(0xB3, 0, 0, [UIntPtr]::Zero); [Win32.Keyboard]::keybd_event(0xB3, 0, 2, [UIntPtr]::Zero)"');
      console.log('▶ Воспроизведение (media key)');
    }
  },

  async next() {
    try {
      await api('/me/player/next', { method: 'POST' });
      console.log('⏭ Следующий');
    } catch {
      exec('powershell -NoProfile -Command "[Win32.Keyboard]::keybd_event(0xB0, 0, 0, [UIntPtr]::Zero); [Win32.Keyboard]::keybd_event(0xB0, 0, 2, [UIntPtr]::Zero)"');
      console.log('⏭ Следующий (media key)');
    }
  },

  async prev() {
    try {
      await api('/me/player/previous', { method: 'POST' });
      console.log('⏮ Предыдущий');
    } catch {
      exec('powershell -NoProfile -Command "[Win32.Keyboard]::keybd_event(0xB1, 0, 0, [UIntPtr]::Zero); [Win32.Keyboard]::keybd_event(0xB1, 0, 2, [UIntPtr]::Zero)"');
      console.log('⏮ Предыдущий (media key)');
    }
  },

  async current() {
    try {
      const p = await api('/me/player');
      if (!p?.item) return console.log('Ничего не играет.');
      const t = p.item;
      console.log(`${p.is_playing ? '▶' : '⏸'} ${artists(t)} — ${t.name}`);
      console.log(`   ${fmtMs(p.progress_ms)} / ${fmtMs(t.duration_ms)} · ${p.device?.name ?? '?'}`);
    } catch (e) {
      die(e.message);
    }
  },

  async status() {
    const p = await api('/me/player');
    if (!p?.item) {
      if (opts.json) return console.log(JSON.stringify({ playing: false, track: '' }));
      return console.log('Ничего не играет.');
    }
    const t = p.item;
    const info = {
      playing: !!p.is_playing,
      paused: !p.is_playing,
      progress_ms: p.progress_ms ?? 0,
      duration_ms: t.duration_ms ?? 0,
      progress: fmtMs(p.progress_ms ?? 0),
      duration: fmtMs(t.duration_ms ?? 0),
      volume: p.device?.volume_percent ?? null,
      track: t.name ?? '',
      artists: artists(t),
      album: t.album?.name ?? '',
      uri: t.uri ?? '',
      shuffle: !!p.shuffle_state,
      repeat: p.repeat_state ?? 'off',
      device: p.device?.name ?? '',
      device_id: p.device?.id ?? '',
    };
    if (opts.json) return console.log(JSON.stringify(info));
    console.log(`${info.playing ? '▶' : '⏸'} ${info.artists} — ${info.track}`);
    console.log(`   ${info.progress} / ${info.duration} · громкость ${info.volume ?? '?'}% · ${info.device}`);
    console.log(`   shuffle ${info.shuffle ? 'on' : 'off'} · repeat ${info.repeat}`);
  },

  async volume() {
    const dev = await activeDevice();
    if (!dev) die('Нет активного устройства Spotify.');
    const current = Number.isFinite(dev.volume_percent) ? dev.volume_percent : 50;
    const parsed = parseVolume(arg, current);
    if (!parsed) die('Укажи громкость: sp volume 50 | +10 | -10 | up | down | mute | unmute');
    const q = deviceQuery(dev);

    if (parsed.mute) {
      writeJson(MUTE_FILE, { previous: Math.round(current), at: Date.now() });
      await api(`/me/player/volume?volume_percent=0${q ? '&' + q.slice(1) : ''}`, { method: 'PUT' });
      if (opts.json) return console.log(JSON.stringify({ volume: 0, muted: true }));
      return console.log('🔇 Звук выключен');
    }
    if (parsed.unmute) {
      const prev = readJson(MUTE_FILE);
      const target = clamp(Math.round(prev?.previous ?? (current || 50)), 1, 100);
      await api(`/me/player/volume?volume_percent=${target}${q ? '&' + q.slice(1) : ''}`, { method: 'PUT' });
      if (opts.json) return console.log(JSON.stringify({ volume: target, muted: false }));
      return console.log(`🔊 Звук включён: ${target}%`);
    }
    const target = clamp(Math.round(parsed.value), 0, 100);
    await api(`/me/player/volume?volume_percent=${target}${q ? '&' + q.slice(1) : ''}`, { method: 'PUT' });
    if (opts.json) return console.log(JSON.stringify({ volume: target }));
    console.log(`🔊 Громкость: ${target}%`);
  },

  async seek() {
    if (!arg) die('Укажи позицию: sp seek 1:20 | +20s | -15s | 80000ms | start | end | 50%');
    const p = await api('/me/player');
    if (!p?.item) die('Ничего не играет.');
    const cur = p.progress_ms ?? 0;
    const dur = p.item.duration_ms ?? 0;
    const parsed = parseSeek(arg, cur, dur);
    if (!parsed) die('Не понял позицию: ' + arg);
    const wanted = parsed.relative ? cur + parsed.ms : parsed.ms;
    const pos = clamp(Math.round(wanted), 0, dur > 0 ? dur - 1000 : Math.max(0, wanted));
    await api(`/me/player/seek?position_ms=${pos}`, { method: 'PUT' });
    if (opts.json) return console.log(JSON.stringify({ position_ms: pos, position: fmtMs(pos), duration_ms: dur }));
    console.log(`⏩ ${fmtMs(pos)} / ${fmtMs(dur)}`);
  },

  async shuffle() {
    const a = String(arg || '').toLowerCase();
    let state;
    if (/^(on|вкл\w*|да|true|1)$/.test(a)) state = true;
    else if (/^(off|выкл\w*|нет|false|0)$/.test(a)) state = false;
    else {
      const p = await api('/me/player');
      state = !(p?.shuffle_state ?? false);
    }
    await api(`/me/player/shuffle?state=${state}`, { method: 'PUT' });
    if (opts.json) return console.log(JSON.stringify({ shuffle: state }));
    console.log(state ? '🔀 Перемешивание включено' : '➡️ Перемешивание выключено');
  },

  async repeat() {
    let a = String(arg || '').toLowerCase();
    if (!a) {
      const p = await api('/me/player');
      const cur = p?.repeat_state ?? 'off';
      a = cur === 'off' ? 'context' : cur === 'context' ? 'track' : 'off';
    }
    let state = 'off';
    if (/^(track|трек|песн\w*|one|1)$/.test(a)) state = 'track';
    else if (/^(context|album|альбом\w*|плейлист\w*|all|всё|все|\*)$/.test(a)) state = 'context';
    await api(`/me/player/repeat?state=${state}`, { method: 'PUT' });
    const label = state === 'track' ? '🔂 Повтор трека'
      : state === 'context' ? '🔁 Повтор альбома/плейлиста' : '➡️ Повтор выключен';
    if (opts.json) return console.log(JSON.stringify({ repeat: state }));
    console.log(label);
  },

  async queue() {
    if (!arg) die('Укажи трек: sp queue "запрос" | sp queue spotify:track:<id>');
    let uri = arg;
    let label = arg;
    if (!arg.startsWith('spotify:')) {
      const tracks = await searchTracks(arg, 5);
      if (!tracks.length) die('Ничего не найдено.');
      uri = tracks[0].uri;
      label = `${artists(tracks[0])} — ${tracks[0].name}`;
    }
    await api(`/me/player/queue?uri=${encodeURIComponent(uri)}`, { method: 'POST' });
    if (opts.json) return console.log(JSON.stringify({ queued: label, uri }));
    console.log(`＋ В очередь: ${label}`);
  },

  async devices() {
    const d = await api('/me/player/devices');
    const list = d?.devices ?? [];
    if (opts.json) return console.log(JSON.stringify(list));
    if (!list.length) return console.log('Устройств нет.');
    list.forEach((x) => console.log(`${x.is_active ? '●' : '○'} ${x.name} [${x.type}] ${x.id}`));
  },

  async transfer() {
    const d = await api('/me/player/devices');
    const list = (d?.devices ?? []).filter((x) => !x.is_restricted);
    if (!list.length) return console.log('Устройств нет.');
    const q = String(arg || '').trim().toLowerCase();
    if (!q) return console.log('Укажи устройство: sp transfer pc | phone | "имя"');
    let target = null;
    if (['pc', 'computer', 'комп', 'компьютер'].includes(q)) {
      target = list.find((x) => x.type === 'Computer');
    } else if (['phone', 'телефон', 'телефона'].includes(q)) {
      target = list.find((x) => x.type === 'Smartphone');
    } else {
      target = list.find((x) => x.id === arg)
        || list.find((x) => x.name.toLowerCase().includes(q));
    }
    if (!target) {
      return console.log('Не нашёл устройство. Доступны: ' + list.map((x) => x.name).join(', '));
    }
    await api('/me/player', { method: 'PUT', body: { device_ids: [target.id], play: true } });
    if (opts.json) return console.log(JSON.stringify({ device: target.name, id: target.id }));
    console.log(`▶ Переключил на ${target.name}`);
  },

  async 'queue-list'() {
    const q = await api('/me/player/queue');
    const cur = q?.currently_playing;
    if (cur) console.log(`● ${artists(cur)} — ${cur.name}`);
    const list = q?.queue ?? [];
    if (!list.length) return console.log('Очередь пуста.');
    list.slice(0, 15).forEach((t, i) => console.log(`${i + 1}. ${artists(t)} — ${t.name}`));
  },

  async playlists() {
    const data = await api('/me/playlists?limit=50').catch(() => null);
    const items = data?.items ?? [];
    if (!items.length) return console.log('Плейлистов не найдено (для приватных нужен scope playlist-read-private).');
    items.forEach((p, i) => console.log(`${i + 1}. ${p.name} — ${p.owner?.display_name ?? ''} [${p.tracks?.total ?? '?'}]`));
  },

  async playlist() {
    if (!arg) die('Укажи плейлист: sp playlist "badCurt"');
    const [mine, found] = await Promise.all([
      api('/me/playlists?limit=50').catch(() => null),
      searchPlaylists(arg, 10).catch(() => []),
    ]);
    const map = new Map();
    for (const p of [...(mine?.items ?? []), ...found]) {
      if (p?.uri && !map.has(p.uri)) map.set(p.uri, p);
    }
    const items = [...map.values()];
    if (!items.length) die('Плейлист не найден (для приватных нужен scope playlist-read-private).');
    let best = null;
    items.forEach((p, i) => {
      const s = matchScore(arg, `${p.name} ${p.owner?.display_name ?? ''}`) - i * 0.01;
      if (!best || s > best.score) best = { item: p, score: s };
    });
    if (!best || best.score < 0.55) {
      const nearest = items.slice(0, 3).map((p) => p.name).join(', ');
      die(`Плейлист не найден. Ближайшие: ${nearest || '—'}`);
    }
    await playContext({ uri: best.item.uri });
    console.log(`▶ плейлист: ${best.item.name}${best.item.owner?.display_name ? ' — ' + best.item.owner.display_name : ''}`);
  },

  async 'playlist-track'() {
    const trackQuery = arg.trim();
    const playlistQuery = String(opts.playlist || '').trim();
    if (!trackQuery || !playlistQuery) {
      die('sp playlist-track "RN" --playlist "badCurt"');
    }

    const [mine, found] = await Promise.all([
      api('/me/playlists?limit=50').catch(() => null),
      searchPlaylists(playlistQuery, 10).catch(() => []),
    ]);
    const map = new Map();
    for (const p of [...(mine?.items ?? []), ...found]) {
      if (p?.uri && !map.has(p.uri)) map.set(p.uri, p);
    }
    const playlists = [...map.values()];
    let bestPlaylist = null;
    playlists.forEach((p, i) => {
      const s = matchScore(playlistQuery, `${p.name} ${p.owner?.display_name ?? ''}`) - i * 0.01;
      if (!bestPlaylist || s > bestPlaylist.score) bestPlaylist = { item: p, score: s };
    });
    if (!bestPlaylist || bestPlaylist.score < 0.55) {
      die('Плейлист не найден для поиска трека.');
    }

    const playlist = bestPlaylist.item;
    const id = playlist.id || playlist.uri.split(':').pop();
    let entries = [];
    try {
      const data = await api(`/playlists/${encodeURIComponent(id)}/items?limit=100`);
      entries = data?.items ?? [];
    } catch {
      const data = await api(`/playlists/${encodeURIComponent(id)}/tracks?limit=100`).catch(() => null);
      entries = data?.items ?? [];
    }

    let bestTrack = null;
    entries.forEach((entry, i) => {
      const t = entry.track ?? entry.item ?? entry;
      if (!t?.uri) return;
      const s = matchScore(trackQuery, `${t.name} ${artists(t)}`) - i * 0.001;
      if (!bestTrack || s > bestTrack.score) bestTrack = { item: t, score: s, position: i };
    });
    if (!bestTrack || bestTrack.score < 0.35) {
      die(`Трек «${trackQuery}» не найден в плейлисте «${playlist.name}».`);
    }

    try {
      const deviceId = await activeDeviceId();
      // Shuffle would break the position offset.
      await api('/me/player/shuffle?state=false', { method: 'PUT' }).catch(() => {});
      await api(`/me/player/play?device_id=${encodeURIComponent(deviceId)}`, {
        method: 'PUT',
        body: { context_uri: playlist.uri, offset: { position: bestTrack.position } },
      });
    } catch (e) {
      if (e.status === 403 || e.status === 404) {
        openLocal(playlist.uri);
      } else {
        throw e;
      }
    }
    console.log(`▶ ${bestTrack.item.name} — из плейлиста ${playlist.name}`);
  },

  async whoami() {
    const me = await api('/me');
    const plan = me.product ? ` · ${me.product}` : '';
    console.log(`${me.display_name} (${me.id})${plan}`);
  },
};

const help = `Spotify CLI

  sp play "Morgenshtern Новый мерин"
  sp play "альбом Morgenshtern Dead Sea Live"
  sp play "запрос" --album      (всегда играть альбом)
  sp play "запрос" --index 2
  sp play-uri spotify:track:2V3cQLaxZh254KI2L2YeyW
  sp play-uri spotify:album:5dABmDwage8L9rZ4SFpMVM
  sp search "запрос"
  sp pick "запрос"              (какой результат выберется, без запуска)
  sp pause | resume | next | prev
  sp current
  sp status [--json]
  sp volume 50 | +10 | -10 | up | down | mute | unmute [--json]
  sp seek 1:20 | +20s | -15s | 80000ms | start | end | 50%
  sp shuffle [on|off]
  sp repeat [track|context|off]
  sp queue "запрос" | sp queue spotify:track:<id>
  sp queue-list
  sp playlists
  sp playlist "badCurt"
  sp devices [--json]
  sp transfer pc | phone | "имя"
  sp whoami
`;

if (!cmd || cmd === 'help' || cmd === '--help') {
  console.log(help);
} else {
  const fn = commands[cmd];
  if (!fn) die(`Неизвестная команда: ${cmd}\n\n${help}`);
  fn().catch((e) => die(e.message));
}
