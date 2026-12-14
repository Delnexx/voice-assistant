#!/usr/bin/env node
/**
 * MCP (stdio) server for the local Spotify CLI integration.
 *
 * Zero npm dependencies: uses only Node.js built-ins and JSON-RPC line
 * framing, which is what the Rust `rmcp` stdio client speaks.
 *
 * Search/playback goes straight to the Spotify Web API using the OAuth token
 * stored by the local Spotify CLI (~/.spotify-cli + %APPDATA%/spotify-cli):
 * - every search passes `market=from_token`;
 * - matching tracks are ranked by Spotify `popularity` (highest first);
 * - the user's library / Liked Songs / recently played tracks and playlists
 *   are checked before the global catalog;
 * - universal resolution order: track -> artist/album -> playlist (playlist
 *   is searched directly when the user explicitly says "плейлист"/"playlist").
 *
 * Control/status/device commands reuse the local CLI so token refresh and
 * playback-device behavior stay compatible with the existing `sp` tool.
 */
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

const IS_WINDOWS = process.platform === 'win32';
const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);
const DEFAULT_MARKET = 'from_token';
const API_BASE = 'https://api.spotify.com/v1';
const CONFIG_DIR = join(process.env.APPDATA || process.env.HOME || homedir(), 'spotify-cli');
const CONFIG_FILE = join(CONFIG_DIR, 'config.json');
const TOKEN_FILE = join(CONFIG_DIR, 'tokens.json');
const RECENT_FILE = join(CONFIG_DIR, 'recent.json');

// ---------------------------------------------------------------------------
// Local Spotify CLI wrapper (status / transport / devices / auth checks)
// ---------------------------------------------------------------------------

function resolveCliScript() {
  const env = process.env.SPOTIFY_CLI_JS || process.env.SPOTIFY_CLI_PATH;
  if (env && existsSync(env)) return env;
  const home = process.env.USERPROFILE || homedir();
  const candidates = [
    join(home, '.spotify-cli', 'spotify.mjs'),
    join(__dirname, 'spotify.mjs'),
  ];
  if (process.env.APPDATA) {
    candidates.push(join(process.env.APPDATA, 'spotify-cli', 'spotify.mjs'));
  }
  return candidates.find((candidate) => existsSync(candidate)) || null;
}

function stripAnsi(text) {
  return String(text || '').replace(/\u001b\[[0-9;]*m/g, '');
}

function runCli(args, { timeoutMs = 45000 } = {}) {
  return new Promise((resolve) => {
    const script = resolveCliScript();
    let command;
    let commandArgs;
    if (script) {
      command = process.execPath;
      commandArgs = [script, ...args];
    } else if (IS_WINDOWS) {
      command = process.env.ComSpec || 'cmd.exe';
      commandArgs = ['/d', '/s', '/c', 'sp.cmd', ...args];
    } else {
      command = 'sp';
      commandArgs = args;
    }

    let child;
    try {
      child = spawn(command, commandArgs, {
        windowsHide: true,
        stdio: ['ignore', 'pipe', 'pipe'],
      });
    } catch (error) {
      resolve({ ok: false, code: -1, stdout: '', stderr: String(error?.message || error) });
      return;
    }

    let stdout = '';
    let stderr = '';
    let finished = false;
    const finish = (result) => {
      if (finished) return;
      finished = true;
      clearTimeout(timer);
      resolve(result);
    };
    const timer = setTimeout(() => {
      try {
        child.kill();
      } catch {}
      finish({
        ok: false,
        code: -1,
        stdout,
        stderr: stderr || `Spotify CLI: таймаут ${Math.round(timeoutMs / 1000)} с`,
      });
    }, timeoutMs);

    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    child.on('error', (error) => {
      finish({ ok: false, code: -1, stdout, stderr: String(error?.message || error) });
    });
    child.on('close', (code) => {
      finish({
        ok: code === 0,
        code,
        stdout: stripAnsi(stdout).trim(),
        stderr: stripAnsi(stderr).trim(),
      });
    });
  });
}

function cliError(result, action) {
  const text = [result?.stdout, result?.stderr]
    .filter(Boolean)
    .join(' ')
    .replace(/^[▶⏸⏹✖?]\s*/u, '')
    .trim();
  return `Spotify CLI (${action}): ${text || 'не удалось выполнить команду'}`;
}

async function runCliChecked(args, options) {
  const result = await runCli(args, options);
  if (!result.ok) throw new Error(cliError(result, args[0] || 'command'));
  return result;
}

// ---------------------------------------------------------------------------
// Spotify Web API client (uses the token saved by the local CLI)
// ---------------------------------------------------------------------------

function readJson(file) {
  try {
    return JSON.parse(readFileSync(file, 'utf8'));
  } catch {
    return null;
  }
}

function writeJson(file, value) {
  try {
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, JSON.stringify(value, null, 2));
  } catch {}
}

function readRecentUris() {
  const recent = readJson(RECENT_FILE);
  return Array.isArray(recent) ? recent.filter((uri) => typeof uri === 'string') : [];
}

function markRecent(uri) {
  if (!uri) return;
  try {
    writeJson(RECENT_FILE, [uri, ...readRecentUris().filter((item) => item !== uri)].slice(0, 40));
  } catch {}
}

function delay(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function fetchWithTimeout(url, options = {}, timeoutMs = 15000) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    return await fetch(url, { ...options, signal: controller.signal });
  } finally {
    clearTimeout(timer);
  }
}

let refreshPromise = null;

async function refreshAccessToken() {
  if (refreshPromise) return refreshPromise;
  refreshPromise = (async () => {
    const tokens = readJson(TOKEN_FILE);
    if (!tokens?.refresh_token) {
      throw new Error('Spotify CLI не авторизован: выполни `sp login --client-id <ID>`');
    }
    const clientId = process.env.SPOTIFY_CLIENT_ID || readJson(CONFIG_FILE)?.clientId;
    if (!clientId) {
      throw new Error('Spotify CLI: не найден clientId (выполни `sp login --client-id <ID>`)');
    }
    const response = await fetchWithTimeout('https://accounts.spotify.com/api/token', {
      method: 'POST',
      headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
      body: new URLSearchParams({
        grant_type: 'refresh_token',
        refresh_token: tokens.refresh_token,
        client_id: clientId,
      }),
    });
    const text = await response.text();
    if (!response.ok) {
      throw new Error(`Spotify token refresh HTTP ${response.status}: ${text.slice(0, 200)}`);
    }
    const data = JSON.parse(text);
    const next = {
      ...tokens,
      ...data,
      refresh_token: data.refresh_token || tokens.refresh_token,
      expires_at: Date.now() + (data.expires_in ?? 3600) * 1000,
    };
    writeJson(TOKEN_FILE, next);
    return next.access_token;
  })().finally(() => {
    refreshPromise = null;
  });
  return refreshPromise;
}

async function getAccessToken() {
  const tokens = readJson(TOKEN_FILE);
  if (tokens?.access_token && tokens.expires_at && Date.now() < tokens.expires_at - 60000) {
    return tokens.access_token;
  }
  if (!tokens?.access_token && !tokens?.refresh_token) {
    throw new Error('Spotify CLI не авторизован: выполни `sp login --client-id <ID>`');
  }
  return refreshAccessToken();
}

function tokenScopes() {
  const tokens = readJson(TOKEN_FILE);
  return String(tokens?.scope || '')
    .split(/\s+/)
    .filter(Boolean);
}

function hasScope(scope) {
  return tokenScopes().includes(scope);
}

async function api(path, { method = 'GET', body, retry = true } = {}) {
  const token = await getAccessToken();
  const url = path.startsWith('http') ? path : `${API_BASE}${path}`;
  const response = await fetchWithTimeout(url, {
    method,
    headers: {
      Authorization: `Bearer ${token}`,
      ...(body ? { 'Content-Type': 'application/json' } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  if (response.status === 401 && retry) {
    await refreshAccessToken();
    return api(path, { method, body, retry: false });
  }
  if (response.status === 204) return null;
  const text = await response.text();
  if (!response.ok) {
    let reason = text;
    try {
      reason = JSON.parse(text)?.error?.message ?? text;
    } catch {}
    if (response.status === 429) {
      reason = 'слишком много запросов, повтори чуть позже';
    }
    const error = new Error(`Spotify API ${response.status}: ${reason}`);
    error.status = response.status;
    throw error;
  }
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

async function safeApi(path) {
  try {
    return await api(path);
  } catch (error) {
    if (process.env.SPOTIFY_MCP_DEBUG) {
      console.error(`[spotify-mcp] optional ${path}: ${error.message}`);
    }
    return null;
  }
}

function buildSearchPath(type, query, { limit = 10, market = DEFAULT_MARKET } = {}) {
  const params = new URLSearchParams({
    q: query,
    type,
    limit: String(limit),
    market,
  });
  return `/search?${params.toString()}`;
}

let marketPromise = null;
let fromTokenUnsupported = false;

async function resolveUserMarket() {
  const configured = String(process.env.SPOTIFY_MARKET || '').trim();
  if (/^[A-Za-z]{2}$/.test(configured)) return configured.toUpperCase();
  if (!marketPromise) {
    marketPromise = (async () => {
      if (hasScope('user-read-private')) {
        try {
          const profile = await api('/me');
          if (/^[A-Z]{2}$/.test(profile?.country || '')) return profile.country;
        } catch {}
      }
      try {
        const locale = Intl.DateTimeFormat().resolvedOptions().locale || '';
        const match = locale.match(/-([A-Z]{2})\b/i);
        if (match) return match[1].toUpperCase();
      } catch {}
      return 'US';
    })().finally(() => {
      marketPromise = null;
    });
  }
  return marketPromise;
}

const searchCache = new Map();

/**
 * Search always includes a market parameter: `market=from_token` first. Older
 * saved OAuth tokens may lack the `user-read-private` scope required for
 * `from_token`; in that case retry with the authorized user's market code
 * (env SPOTIFY_MARKET, profile country or system locale) instead of dropping
 * the market parameter.
 */
async function searchSpotify(type, query, { limit = 10, market = DEFAULT_MARKET } = {}) {
  const requestedMarket =
    market === DEFAULT_MARKET && fromTokenUnsupported ? await resolveUserMarket() : market;
  const cacheKey = `${type}|${query}|${limit}|${requestedMarket}`;
  const cached = searchCache.get(cacheKey);
  if (cached && Date.now() - cached.at < 60000) return cached.value;
  let result;
  try {
    result = await api(buildSearchPath(type, query, { limit, market: requestedMarket }));
  } catch (error) {
    if (
      requestedMarket === DEFAULT_MARKET &&
      error.status === 403 &&
      /scope/i.test(error.message)
    ) {
      fromTokenUnsupported = true;
      const fallback = await resolveUserMarket();
      if (process.env.SPOTIFY_MCP_DEBUG) {
        console.error(
          `[spotify-mcp] from_token requires user-read-private; using market=${fallback}`,
        );
      }
      result = await api(buildSearchPath(type, query, { limit, market: fallback }));
    } else {
      throw error;
    }
  }
  searchCache.set(cacheKey, { at: Date.now(), value: result });
  if (searchCache.size > 100) {
    const oldest = searchCache.keys().next().value;
    if (oldest) searchCache.delete(oldest);
  }
  return result;
}

function fmtMs(ms) {
  const total = Math.max(0, Math.round((Number(ms) || 0) / 1000));
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, '0')}`;
}

function trackArtists(entity) {
  const artists = entity?.artists || entity?.album?.artists || [];
  return artists
    .map((artist) => (typeof artist === 'string' ? artist : artist?.name))
    .filter(Boolean)
    .join(', ');
}

// ---------------------------------------------------------------------------
// Text normalization, matching and intent parsing
// ---------------------------------------------------------------------------

const CYRILLIC_LATIN = {
  а: 'a', б: 'b', в: 'v', г: 'g', д: 'd', е: 'e', ё: 'e', ж: 'zh', з: 'z', и: 'i',
  й: 'y', к: 'k', л: 'l', м: 'm', н: 'n', о: 'o', п: 'p', р: 'r', с: 's', т: 't',
  у: 'u', ф: 'f', х: 'h', ц: 'ts', ч: 'ch', ш: 'sh', щ: 'sch', ъ: '', ы: 'y', ь: '',
  э: 'e', ю: 'yu', я: 'ya',
};

function fold(text) {
  const lower = String(text || '')
    .toLowerCase()
    .replace(/ё/g, 'е');
  // Keep Cyrillic letters intact (NFD would turn й into и); only fold
  // combining accents for Latin text.
  return /[а-я]/.test(lower)
    ? lower
    : lower.normalize('NFD').replace(/[\u0300-\u036f]/g, '');
}

function leetToLatin(text) {
  return text
    .replace(/1/g, 'i')
    .replace(/0/g, 'o')
    .replace(/3/g, 'e')
    .replace(/4/g, 'a')
    .replace(/5/g, 's')
    .replace(/7/g, 't')
    .replace(/@/g, 'a')
    .replace(/\$/g, 's');
}

function latinForm(text) {
  let out = '';
  for (const ch of fold(text)) {
    if (CYRILLIC_LATIN[ch] !== undefined) out += CYRILLIC_LATIN[ch];
    else out += ch;
  }
  return leetToLatin(out).replace(/[^a-z0-9]+/g, '');
}

function transliterate(text) {
  let out = '';
  for (const ch of String(text || '')) {
    const lower = ch.toLowerCase();
    if (CYRILLIC_LATIN[lower] !== undefined) out += CYRILLIC_LATIN[lower];
    else out += lower;
  }
  return out.trim();
}

function tokenize(text) {
  return fold(text)
    .split(/[^\p{L}\p{N}]+/u)
    .filter(Boolean);
}

const STOP_WORDS = new Set([
  'включи', 'включай', 'включить', 'вруби', 'поставь', 'поставить', 'сыграй', 'запусти',
  'играй', 'найди', 'поищи', 'спой', 'песню', 'песни', 'песня', 'трек', 'трека', 'треки',
  'композиция', 'композицию', 'музыку', 'музыка', 'пожалуйста', 'плиз', 'мне', 'меня',
  'на', 'по', 'с', 'и', 'в', 'во', 'для', 'от', 'до', 'из', 'как', 'что', 'это', 'ну',
  'давай', 'можно', 'артист', 'артиста', 'исполнитель', 'исполнителя', 'плейлист',
  'playlist', 'альбом', 'album', 'song', 'track', 'music', 'play', 'put', 'please', 'the',
  'a', 'an', 'of', 'and', 'feat', 'ft', 'with', 'by', 'artist', 'start', 'on',
]);

function significantTokens(text) {
  return tokenize(text).filter(
    (token) => token.length >= 2 && !STOP_WORDS.has(token) && !/^\d+$/.test(token),
  );
}

function levenshtein(a, b) {
  if (a === b) return 0;
  if (!a.length) return b.length;
  if (!b.length) return a.length;
  let previous = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const current = [i];
    for (let j = 1; j <= b.length; j++) {
      current[j] = Math.min(
        previous[j] + 1,
        current[j - 1] + 1,
        previous[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1),
      );
    }
    previous = current;
  }
  return previous[b.length];
}

function tokenMatch(queryToken, candidateToken) {
  const q = fold(queryToken);
  const c = fold(candidateToken);
  if (!q || !c) return 0;
  if (q === c) return 1;
  const ql = latinForm(q);
  const cl = latinForm(c);
  if (!ql || !cl) return 0;
  if (ql === cl) return 1;
  const shorterLength = Math.min(ql.length, cl.length);
  const maxDistance = shorterLength >= 8 ? 2 : shorterLength >= 5 ? 1 : 0;
  if (maxDistance > 0 && levenshtein(ql, cl) <= maxDistance) return 0.78;
  const shorter = Math.min(ql.length, cl.length);
  const longer = Math.max(ql.length, cl.length);
  if (shorter >= 4 && longer - shorter <= 3 && (ql.includes(cl) || cl.includes(ql))) {
    return 0.62;
  }
  return 0;
}

function bestTokenMatch(queryToken, candidateTokens) {
  let best = 0;
  for (const token of candidateTokens) {
    const score = tokenMatch(queryToken, token);
    if (score > best) best = score;
  }
  return best;
}

function compactText(text) {
  return fold(text).replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
}

function compactLatin(text) {
  return latinForm(text);
}

function phraseMatchScore(queryText, candidateText) {
  const qTokens = significantTokens(queryText);
  const qCompact = compactText(queryText);
  if (!qTokens.length || !qCompact) return 0;
  const cCompact = compactText(candidateText);
  const qLatin = compactLatin(queryText);
  const cLatin = compactLatin(candidateText);
  if (cCompact === qCompact || (qLatin && cLatin === qLatin)) return 1;
  const candidateTokens = tokenize(candidateText);
  let hit = 0;
  for (const token of qTokens) hit += bestTokenMatch(token, candidateTokens);
  const coverage = hit / qTokens.length;
  if (coverage >= 0.75) return 0.85 + 0.15 * coverage;
  return coverage * 0.75;
}

function cleanQuotes(text) {
  return String(text || '')
    .replace(/[«»"“”„']/g, ' ')
    .replace(/\s+/g, ' ')
    .replace(/^[\s.,!?;:—–-]+|[\s.,!?;:—–-]+$/g, '')
    .trim();
}

function stripLeadingCommand(text) {
  return String(text || '')
    .trim()
    .replace(
      /^(?:джарвис[\s,!—–-]+)?(?:включи|включай|включить|вруби|поставь|поставить|сыграй|запусти|играй|найди|поищи|play|put on|start)(?:\s+|$|[,.:;!?—–-]+)/iu,
      '',
    )
    .trim();
}

function parseTitleArtist(text) {
  let match = text.match(/^(.+?)\s*(?:—|–|-)?\s*это(?:\s+есть)?\s+(.+)$/iu);
  if (match) {
    return { title: cleanQuotes(match[1]), artist: cleanQuotes(match[2]) };
  }
  match = text.match(/^(.+?)\s+(?:артиста|исполнителя|от|by)\s+(.+)$/iu);
  if (match) {
    return { title: cleanQuotes(match[1]), artist: cleanQuotes(match[2]) };
  }
  match = text.match(/^[«"“']([^«»"”']+)[»"”']\s+(.+)$/u);
  if (match) {
    return { title: cleanQuotes(match[1]), artist: cleanQuotes(match[2]) };
  }
  return { title: cleanQuotes(text), artist: '' };
}

/**
 * Parse a music request into title/artist/explicit flags. Works for generic
 * phrases in Russian and English, without any hardcoded song/artist names:
 *   "включи песню X" / "включи трек X артиста Y" / "X — это Y" /
 *   "X by Y" / "включи плейлист X" / "включи альбом X".
 */
function parseMusicIntent(input) {
  const raw = String(input || '').trim();
  let text = raw.replace(/[.!?]+$/u, '').trim();
  let lower = fold(text);
  const explicitPlaylist = lower.includes('плейлист') || lower.includes('playlist');
  const explicitAlbum = lower.includes('альбом') || /\balbum\b/.test(lower);

  text = stripLeadingCommand(text);
  lower = fold(text);

  if (explicitPlaylist) {
    const name = cleanQuotes(
      text
        .replace(/плейлист\p{L}*/giu, ' ')
        .replace(/\bplaylist\b/gi, ' '),
    );
    return { raw, title: name, artist: '', explicitPlaylist: true, explicitAlbum: false };
  }

  if (explicitAlbum) {
    const rest = text
      .replace(/альбом\p{L}*/giu, ' ')
      .replace(/\balbum\b/gi, ' ')
      .trim();
    const parsed = parseTitleArtist(
      rest.replace(/^(?:трек|песня|песню|композиция|композицию|song|track)(?:\s+|$)/iu, ''),
    );
    return { raw, ...parsed, explicitPlaylist: false, explicitAlbum: true };
  }

  text = text.replace(
    /^(?:трек|песня|песню|композиция|композицию|song|track)(?:\s+|$)/iu,
    '',
  );
  const parsed = parseTitleArtist(text);
  return { raw, ...parsed, explicitPlaylist: false, explicitAlbum: false };
}

function buildIntent(args = {}) {
  const query = String(args.query ?? '').trim();
  const userQuery = String(args.user_query ?? args.userQuery ?? '').trim();
  const argIntent = parseMusicIntent(query);
  const userIntent = userQuery ? parseMusicIntent(userQuery) : null;
  const explicitPlaylist = Boolean(argIntent.explicitPlaylist || userIntent?.explicitPlaylist);
  const explicitAlbum = Boolean(args.album) || argIntent.explicitAlbum || Boolean(userIntent?.explicitAlbum);

  if (explicitPlaylist) {
    let name = '';
    if (argIntent.explicitPlaylist && argIntent.title) name = argIntent.title;
    else if (query && !argIntent.explicitPlaylist) name = cleanQuotes(query);
    else if (userIntent?.explicitPlaylist && userIntent.title) name = userIntent.title;
    if (!name) name = userIntent?.title || cleanQuotes(query);
    return {
      mode: 'playlist',
      title: name,
      artist: '',
      query,
      explicitPlaylist: true,
      explicitAlbum: false,
      userQuery,
    };
  }

  let title = argIntent.title;
  let artist = argIntent.artist;
  const structuredArtist = cleanQuotes(args.artist ?? '');
  if (!artist && userIntent) {
    if (userIntent.artist) {
      artist = userIntent.artist;
      if (userIntent.title) title = userIntent.title;
    } else if (!title && userIntent.title) {
      title = userIntent.title;
    }
  }
  if (structuredArtist) artist = structuredArtist;
  if (argIntent.explicitAlbum && argIntent.title) title = argIntent.title;
  title = cleanQuotes(title || query);
  artist = cleanQuotes(artist);

  return {
    mode: explicitAlbum ? 'album' : 'auto',
    title,
    artist,
    query: query || title,
    explicitPlaylist: false,
    explicitAlbum: Boolean(explicitAlbum),
    userQuery,
  };
}

// ---------------------------------------------------------------------------
// Resolution: library priority -> track -> artist/album -> playlist
// ---------------------------------------------------------------------------

function evaluateTrack(intent, track, orderIndex = 0) {
  const titleText = intent.title || intent.query;
  const queryTokens = significantTokens(titleText);
  const titleTokens = significantTokens(track?.name || '');
  const artistTokens = significantTokens(trackArtists(track));
  const queryCompact = compactText(titleText);
  const queryLatin = compactLatin(titleText);
  const trackName = track?.name || '';
  const compactExact =
    compactText(trackName) === queryCompact ||
    Boolean(queryLatin) && compactLatin(trackName) === queryLatin;

  let titleHitCount = 0;
  let titleMatched = 0;
  let totalMatched = 0;
  for (const queryToken of queryTokens) {
    const titleMatch = bestTokenMatch(queryToken, titleTokens);
    const artistMatch = bestTokenMatch(queryToken, artistTokens);
    if (titleMatch >= 0.5) {
      titleHitCount += 1;
      titleMatched += titleMatch;
    }
    totalMatched += Math.max(titleMatch, artistMatch);
  }
  const titleCoverage = queryTokens.length ? titleMatched / queryTokens.length : 0;
  const totalCoverage = queryTokens.length ? totalMatched / queryTokens.length : 0;
  // Candidate title words that are not in the user's request (remix, feat,
  // karaoke, live, slowed, etc.) mean this is not an exact title match unless
  // the user actually asked for those words.
  const extraTitleTokens = titleTokens.filter(
    (token) => bestTokenMatch(token, queryTokens) < 0.5,
  ).length;

  let artistScore = 1;
  let artistOk = true;
  if (intent.artist) {
    artistScore = phraseMatchScore(intent.artist, trackArtists(track));
    artistOk = artistScore >= 0.5;
  }

  const titleOk = intent.artist
    ? titleCoverage >= 0.75 && extraTitleTokens === 0
    : compactExact ||
      (titleHitCount > 0 &&
        totalCoverage >= 0.75 &&
        extraTitleTokens === 0 &&
        (titleCoverage >= 0.25 || titleHitCount === queryTokens.length));

  return {
    titleScore: compactExact ? 1 : totalCoverage,
    titleCoverage,
    totalCoverage,
    artistScore,
    artistOk,
    titleOk,
    popularity: Number(track?.popularity) || 0,
    orderIndex,
  };
}

function chooseBestTrack(intent, tracks, { requireArtist = false } = {}) {
  const evaluated = (tracks || [])
    .filter((track) => track?.uri && String(track.uri).startsWith('spotify:track:'))
    .map((track, index) => ({ track, ...evaluateTrack(intent, track, index) }))
    .filter((item) => item.titleOk && (!intent.artist || item.artistOk));
  if (!evaluated.length) {
    if (!requireArtist || !intent.artist) return null;
    return null;
  }
  evaluated.sort(
    (a, b) =>
      b.popularity - a.popularity ||
      b.titleScore - a.titleScore ||
      a.orderIndex - b.orderIndex,
  );
  return evaluated[0];
}

function trackSearchQueries(intent) {
  const queries = [];
  const add = (value) => {
    const query = String(value || '').trim();
    if (query && !queries.includes(query)) queries.push(query);
  };
  const title = intent.title.trim();
  const artist = intent.artist.trim();
  const titleTokens = significantTokens(title);
  if (title && artist) {
    add(`track:${title} artist:${artist}`);
    const latinArtist = transliterate(artist);
    if (latinArtist && fold(latinArtist) !== fold(artist)) add(`${title} ${latinArtist}`);
    else add(`${title} ${artist}`);
    add(`track:${title}`);
    if (titleTokens.length > 1) {
      for (const token of titleTokens) add(token);
    }
  } else if (title) {
    add(title);
    if (titleTokens.length > 1) {
      for (const token of [...titleTokens].sort((a, b) => b.length - a.length)) {
        add(token);
      }
    }
    const latinTitle = transliterate(title);
    if (latinTitle && fold(latinTitle) !== fold(title)) add(latinTitle);
  }
  return queries;
}

async function resolveTrack(intent, deps) {
  const library = await deps.library().catch(() => ({
    tracks: [],
    likedTracks: [],
    albums: [],
    playlists: [],
  }));
  const fromLibrary = chooseBestTrack(intent, library.tracks || [], {
    requireArtist: Boolean(intent.artist),
  });
  if (fromLibrary) {
    return { kind: 'track', item: fromLibrary.track, source: 'library' };
  }

  const tracks = [];
  const seen = new Set();
  for (const query of trackSearchQueries(intent)) {
    const data = await deps.search('track', query, {
      limit: 10,
      market: deps.market || DEFAULT_MARKET,
    });
    for (const track of data?.tracks?.items || []) {
      if (!track?.uri || seen.has(track.uri)) continue;
      seen.add(track.uri);
      tracks.push(track);
    }
    const strict = chooseBestTrack(intent, tracks);
    if (strict) return { kind: 'track', item: strict.track, source: 'catalog' };
  }
  const fallback = chooseBestTrack(intent, tracks);
  if (fallback) return { kind: 'track', item: fallback.track, source: 'catalog' };
  return null;
}

function scoreAlbum(intent, album, index) {
  const titleText = intent.title || intent.query;
  return {
    album,
    titleScore: phraseMatchScore(titleText, album?.name || ''),
    artistScore: intent.artist ? phraseMatchScore(intent.artist, trackArtists(album)) : 1,
    popularity: Number(album?.popularity) || 0,
    orderIndex: index,
  };
}

function chooseBestAlbum(intent, albums, { requireArtist = false } = {}) {
  const evaluated = (albums || [])
    .filter((album) => album?.uri && String(album.uri).startsWith('spotify:album:'))
    .map((album, index) => scoreAlbum(intent, album, index))
    .filter((item) => item.titleScore >= 0.75);
  if (!evaluated.length) return null;
  let pool = evaluated;
  if (intent.artist) {
    const matchingArtist = evaluated.filter((item) => item.artistScore >= 0.5);
    if (matchingArtist.length) pool = matchingArtist;
    else if (requireArtist) return null;
  }
  pool.sort(
    (a, b) =>
      b.popularity - a.popularity ||
      b.titleScore - a.titleScore ||
      a.orderIndex - b.orderIndex,
  );
  return pool[0];
}

async function resolveArtistOrAlbum(intent, deps) {
  const library = await deps.library().catch(() => ({
    tracks: [],
    likedTracks: [],
    albums: [],
    playlists: [],
  }));
  if (intent.explicitAlbum) {
    const libraryAlbum = chooseBestAlbum(intent, library.albums || [], {
      requireArtist: Boolean(intent.artist),
    });
    if (libraryAlbum) {
      return { kind: 'album', item: libraryAlbum.album, source: 'library' };
    }
  }

  const queryText = intent.explicitAlbum
    ? [intent.title, intent.artist].filter(Boolean).join(' ').trim()
    : (intent.title || intent.query || '').trim();
  if (!queryText) return null;

  // Step 2: artist and album search; `market=from_token` is passed by deps.search.
  const data = await deps.search('artist,album', queryText, {
    limit: 10,
    market: deps.market || DEFAULT_MARKET,
  });
  const targetTitle = intent.title || intent.query;

  const rankedArtists = (data?.artists?.items || [])
    .filter((artist) => artist?.uri)
    .map((artist, index) => ({
      artist,
      titleScore: phraseMatchScore(targetTitle, artist.name || ''),
      popularity: Number(artist.popularity) || 0,
      orderIndex: index,
    }))
    .filter((item) => item.titleScore >= 0.75);

  const rankedAlbums = (data?.albums?.items || [])
    .filter((album) => album?.uri)
    .map((album, index) => scoreAlbum(intent, album, index))
    .filter((item) => item.titleScore >= 0.75);

  if (intent.explicitAlbum) {
    const matchingAlbums = intent.artist
      ? rankedAlbums.filter((item) => item.artistScore >= 0.5)
      : rankedAlbums;
    const pool = matchingAlbums.length ? matchingAlbums : rankedAlbums;
    if (!pool.length) return null;
    pool.sort(
      (a, b) =>
        b.popularity - a.popularity ||
        b.titleScore - a.titleScore ||
        a.orderIndex - b.orderIndex,
    );
    return { kind: 'album', item: pool[0].album, source: 'catalog' };
  }

  const candidates = [
    ...rankedArtists.map((item) => ({
      kind: 'artist',
      item: item.artist,
      score: item.titleScore * 10 + item.popularity / 1000,
      popularity: item.popularity,
      orderIndex: item.orderIndex,
    })),
    ...rankedAlbums.map((item) => ({
      kind: 'album',
      item: item.album,
      score: item.titleScore * 10 + item.popularity / 1000,
      popularity: item.popularity,
      orderIndex: item.orderIndex,
    })),
  ];
  if (!candidates.length) return null;
  candidates.sort(
    (a, b) =>
      b.score - a.score ||
      b.popularity - a.popularity ||
      a.orderIndex - b.orderIndex,
  );
  const best = candidates[0];
  return { kind: best.kind, item: best.item, source: 'catalog' };
}

function isLikedCollectionQuery(name) {
  const compact = compactText(name);
  return (
    compact === 'liked songs' ||
    compact === 'мне нравится' ||
    compact === 'понравившиеся' ||
    compact === 'любимое' ||
    compact === 'любимые треки' ||
    compact === 'любимые песни' ||
    compact.startsWith('любимые трек') ||
    compact.startsWith('любимые песн')
  );
}

function scorePlaylist(name, playlist, index) {
  return {
    playlist,
    match: phraseMatchScore(name, playlist?.name || ''),
    followers: Number(playlist?.followers?.total) || 0,
    orderIndex: index,
  };
}

async function resolvePlaylist(name, intent, deps) {
  const cleanedName = cleanQuotes(name || intent?.title || intent?.query || '');
  if (!cleanedName) return null;

  if (isLikedCollectionQuery(cleanedName)) {
    const library = await deps
      .library()
      .catch(() => ({ likedTracks: [], playlists: [], tracks: [], albums: [] }));
    const liked = library.likedTracks || [];
    if (liked.length) return { kind: 'liked', tracks: liked, source: 'library' };
  }

  const library = await deps
    .library()
    .catch(() => ({ likedTracks: [], playlists: [], tracks: [], albums: [] }));
  const libraryMatches = (library.playlists || [])
    .filter((playlist) => playlist?.uri)
    .map((playlist, index) => scorePlaylist(cleanedName, playlist, index))
    .filter((item) => item.match >= 0.75)
    .sort(
      (a, b) =>
        b.match - a.match ||
        b.followers - a.followers ||
        a.orderIndex - b.orderIndex,
    );
  if (libraryMatches.length) {
    return {
      kind: 'playlist',
      item: libraryMatches[0].playlist,
      source: 'library',
    };
  }

  const data = await deps.search('playlist', cleanedName, {
    limit: 10,
    market: deps.market || DEFAULT_MARKET,
  });
  const items = (data?.playlists?.items || []).filter((playlist) => playlist?.uri);
  if (!items.length) return null;
  const strong = items
    .map((playlist, index) => scorePlaylist(cleanedName, playlist, index))
    .filter((item) => item.match >= 0.6)
    .sort(
      (a, b) =>
        b.match - a.match ||
        b.followers - a.followers ||
        a.orderIndex - b.orderIndex,
    );
  if (strong.length) {
    return { kind: 'playlist', item: strong[0].playlist, source: 'catalog' };
  }
  // Genuine playlist search results without a literal name match: pick the
  // most followed item instead of a random entry.
  items.sort((a, b) => {
    const diff = (Number(b.followers?.total) || 0) - (Number(a.followers?.total) || 0);
    if (diff !== 0) return diff;
    return (Number(a.popularity) || 0) - (Number(b.popularity) || 0);
  });
  return { kind: 'playlist', item: items[0], source: 'catalog' };
}

async function resolveMusicIntent(args = {}, deps = defaultDeps()) {
  const intent = buildIntent(args);

  // Explicit "плейлист"/"playlist" goes straight to Step 3.
  if (intent.explicitPlaylist) {
    const playlist = await resolvePlaylist(intent.title, intent, deps);
    return (
      playlist || {
        kind: 'none',
        reason: `Не нашёл плейлист «${intent.title}» в Spotify.`,
      }
    );
  }

  if (intent.explicitAlbum) {
    const album = await resolveArtistOrAlbum(intent, deps);
    if (album) return album;
    const playlist = await resolvePlaylist(intent.title, intent, deps);
    return (
      playlist || {
        kind: 'none',
        reason: `Не нашёл альбом «${intent.title}» в Spotify.`,
      }
    );
  }

  // Step 1: exact track match (library first, then catalog).
  const track = await resolveTrack(intent, deps);
  if (track) return track;

  // Step 2: artist or album.
  const artistOrAlbum = await resolveArtistOrAlbum(intent, deps);
  if (artistOrAlbum) return artistOrAlbum;

  // Step 3: playlist fallback when nothing else matched.
  const playlist = await resolvePlaylist(intent.title || intent.query, intent, deps);
  return (
    playlist || {
      kind: 'none',
      reason: `Не нашёл «${intent.title || intent.query}» в Spotify (ни трек, ни артист/альбом, ни плейлист).`,
    }
  );
}

// ---------------------------------------------------------------------------
// Playback and library loading
// ---------------------------------------------------------------------------

function openLocalUri(uri) {
  return new Promise((resolve) => {
    let command;
    let args;
    if (IS_WINDOWS) {
      command = process.env.ComSpec || 'cmd.exe';
      args = ['/d', '/s', '/c', 'start', '', uri];
    } else if (process.platform === 'darwin') {
      command = 'open';
      args = [uri];
    } else {
      command = 'xdg-open';
      args = [uri];
    }
    let done = false;
    const finish = () => {
      if (done) return;
      done = true;
      resolve();
    };
    try {
      const child = spawn(command, args, { windowsHide: true, stdio: 'ignore' });
      child.on('error', finish);
      child.on('close', finish);
      setTimeout(finish, 1500);
    } catch {
      finish();
    }
  });
}

async function activeDeviceId() {
  try {
    const player = await api('/me/player');
    if (player?.device?.id && !player.device.is_restricted) return player.device.id;
  } catch {}
  try {
    const data = await api('/me/player/devices');
    const devices = (data?.devices || []).filter((device) => !device.is_restricted);
    const active = devices.find((device) => device.is_active) || devices[0];
    return active?.id || null;
  } catch {
    return null;
  }
}

async function apiPlay(body, fallbackUri) {
  let deviceId = await activeDeviceId();
  if (!deviceId) {
    await openLocalUri(fallbackUri || 'spotify:');
    await delay(1500);
    deviceId = await activeDeviceId();
  }
  if (!deviceId) {
    throw new Error('Нет активного устройства Spotify: открой Spotify на ПК и повтори');
  }
  try {
    await api(`/me/player/play?device_id=${encodeURIComponent(deviceId)}`, {
      method: 'PUT',
      body,
    });
  } catch (error) {
    if (error.status === 403 || error.status === 404) {
      await openLocalUri(fallbackUri || 'spotify:');
      return;
    }
    throw error;
  }
}

let libraryCache = null;
let libraryLoading = null;

async function loadLibrary({ force = false } = {}) {
  if (!force && libraryCache && Date.now() - libraryCache.at < 30000) {
    return libraryCache.value;
  }
  if (libraryLoading) return libraryLoading;
  libraryLoading = (async () => {
    const tracks = [];
    const likedTracks = [];
    const albums = [];
    const playlists = [];
    const seenTracks = new Set();
    const seenAlbums = new Set();
    const seenPlaylists = new Set();

    const addTrack = (track, source) => {
      if (!track?.uri || !String(track.uri).startsWith('spotify:track:')) return;
      if (seenTracks.has(track.uri)) return;
      seenTracks.add(track.uri);
      tracks.push({ ...track, _librarySource: source });
    };
    const addAlbum = (album) => {
      if (!album?.uri || seenAlbums.has(album.uri)) return;
      seenAlbums.add(album.uri);
      albums.push({ ...album, _librarySource: 'library' });
    };
    const addPlaylist = (playlist) => {
      if (!playlist?.uri || seenPlaylists.has(playlist.uri)) return;
      seenPlaylists.add(playlist.uri);
      playlists.push({ ...playlist, _librarySource: 'library' });
    };

    const recentIds = readRecentUris()
      .map((uri) => uri.split(':').pop())
      .filter(Boolean)
      .slice(0, 50);
    const canReadLibrary = hasScope('user-library-read');
    const canReadRecent = hasScope('user-read-recently-played');
    const canReadPlaylists =
      hasScope('playlist-read-private') || hasScope('playlist-read-collaborative');
    const libraryMarket = await resolveUserMarket().catch(() => 'US');

    const [recentTracksRes, likedRes, recentlyPlayedRes, playlistsRes, albumsRes] =
      await Promise.all([
        recentIds.length
          ? safeApi(
              `/tracks?ids=${recentIds
                .map((id) => encodeURIComponent(id))
                .join(',')}&market=${encodeURIComponent(libraryMarket)}`,
            )
          : null,
        canReadLibrary
          ? safeApi(`/me/tracks?limit=50&market=${encodeURIComponent(libraryMarket)}`)
          : null,
        canReadRecent ? safeApi('/me/player/recently-played?limit=50') : null,
        canReadPlaylists ? safeApi('/me/playlists?limit=50') : null,
        canReadLibrary
          ? safeApi(`/me/albums?limit=50&market=${encodeURIComponent(libraryMarket)}`)
          : null,
      ]);

    for (const entry of likedRes?.items || []) {
      const track = entry?.track || entry;
      if (!track) continue;
      addTrack(track, 'liked');
      if (track.uri && !likedTracks.some((item) => item.uri === track.uri)) {
        likedTracks.push(track);
      }
    }
    for (const entry of recentlyPlayedRes?.items || []) {
      if (entry?.track) addTrack(entry.track, 'recent');
    }
    for (const track of recentTracksRes?.tracks || []) {
      if (track) addTrack(track, 'recent');
    }
    for (const playlist of playlistsRes?.items || []) addPlaylist(playlist);
    for (const entry of albumsRes?.items || []) {
      if (entry?.album) addAlbum(entry.album);
    }

    return { tracks, likedTracks, albums, playlists };
  })()
    .then((value) => {
      libraryCache = { at: Date.now(), value };
      return value;
    })
    .catch((error) => {
      if (process.env.SPOTIFY_MCP_DEBUG) {
        console.error(`[spotify-mcp] library: ${error.message}`);
      }
      return { tracks: [], likedTracks: [], albums: [], playlists: [] };
    })
    .finally(() => {
      libraryLoading = null;
    });
  return libraryLoading;
}

function defaultDeps() {
  return {
    market: DEFAULT_MARKET,
    search: (type, query, { limit = 10, market = DEFAULT_MARKET } = {}) =>
      searchSpotify(type, query, { limit, market }),
    library: () => loadLibrary(),
    playTrack: async (track) => {
      await apiPlay({ uris: [track.uri] }, track.uri);
      markRecent(track.uri);
    },
    playAlbum: async (album) => {
      await apiPlay({ context_uri: album.uri }, album.uri);
      markRecent(album.uri);
    },
    playArtist: async (artist) => {
      const data = await api(
        `/artists/${encodeURIComponent(artist.id)}/top-tracks?market=${DEFAULT_MARKET}`,
      );
      const tracks = (data?.tracks || []).filter((track) => track?.uri).slice(0, 10);
      if (!tracks.length) throw new Error(`У артиста «${artist.name}» нет доступных треков.`);
      await apiPlay(
        { uris: tracks.map((track) => track.uri) },
        `spotify:artist:${artist.id}`,
      );
      markRecent(tracks[0].uri);
    },
    playPlaylist: async (playlist) => {
      await apiPlay({ context_uri: playlist.uri }, playlist.uri);
      markRecent(playlist.uri);
    },
    playLiked: async (tracks) => {
      const uris = (tracks || [])
        .filter((track) => track?.uri)
        .slice(0, 50)
        .map((track) => track.uri);
      if (!uris.length) throw new Error('В Liked Songs нет доступных треков.');
      await apiPlay({ uris }, uris[0]);
      markRecent(uris[0]);
    },
  };
}

async function performResolution(resolution, deps = defaultDeps()) {
  switch (resolution.kind) {
    case 'track':
      await deps.playTrack(resolution.item);
      break;
    case 'album':
      await deps.playAlbum(resolution.item);
      break;
    case 'artist':
      await deps.playArtist(resolution.item);
      break;
    case 'playlist':
      await deps.playPlaylist(resolution.item);
      break;
    case 'liked':
      await deps.playLiked(resolution.tracks || []);
      break;
    default:
      throw new Error(resolution.reason || 'Ничего не найдено');
  }
}

// ---------------------------------------------------------------------------
// Tool implementations
// ---------------------------------------------------------------------------

function formatStatusText(info) {
  if (!info || !info.track) return 'Сейчас в Spotify ничего не играет.';
  const icon = info.playing ? '▶' : '⏸';
  const lines = [`${icon} ${info.artists || 'Неизвестный исполнитель'} — ${info.track}`];
  if (info.album) lines.push(`Альбом: ${info.album}`);
  const parts = [];
  if (info.progress || info.duration) {
    parts.push(`${info.progress || '0:00'} / ${info.duration || '0:00'}`);
  }
  if (info.volume != null) parts.push(`громкость ${info.volume}%`);
  if (info.device) parts.push(`устройство ${info.device}`);
  if (parts.length) lines.push(parts.join(' · '));
  lines.push(`shuffle ${info.shuffle ? 'on' : 'off'} · repeat ${info.repeat || 'off'}`);
  return lines.join('\n');
}

async function statusInfo() {
  const result = await runCliChecked(['status', '--json']);
  try {
    return JSON.parse(result.stdout);
  } catch {
    throw new Error(`Spotify CLI (status): некорректный JSON: ${result.stdout.slice(0, 200)}`);
  }
}

async function toolStatus() {
  return { text: formatStatusText(await statusInfo()), isError: false };
}

async function toolSearch(args) {
  const query = String(args.query || '').trim();
  if (!query) throw new Error('query обязателен');
  const limit = Math.max(1, Math.min(10, Number(args.limit) || 8));
  const intent = buildIntent({ query });
  const deps = defaultDeps();

  if (intent.explicitPlaylist) {
    const playlist = await resolvePlaylist(intent.title, intent, deps);
    if (!playlist) {
      return { text: `По запросу «${query}» плейлисты не найдены.`, isError: false };
    }
    if (playlist.kind === 'liked') {
      return {
        text: `Liked Songs — ${playlist.tracks.length} треков (из вашей библиотеки)`,
        isError: false,
      };
    }
    return {
      text: `1. ${playlist.item.name} (${playlist.item.uri})`,
      isError: false,
    };
  }

  const primaryQuery =
    intent.title && intent.artist
      ? `track:${intent.title} artist:${intent.artist}`
      : query;
  let data = await deps.search('track,artist,album', primaryQuery, {
    limit,
    market: deps.market,
  });
  const count = (response) =>
    (response?.tracks?.items?.length || 0) +
    (response?.artists?.items?.length || 0) +
    (response?.albums?.items?.length || 0);
  if (!count(data) && primaryQuery !== query) {
    data = await deps.search('track,artist,album', query, {
      limit,
      market: deps.market,
    });
  }

  const titleText = intent.title || query;
  const rankedTracks = (data?.tracks?.items || [])
    .filter((track) => track?.uri)
    .map((track, index) => ({
      track,
      titleScore: phraseMatchScore(titleText, track.name || ''),
      popularity: Number(track.popularity) || 0,
      index,
    }))
    .filter((item) => item.titleScore >= 0.5)
    .sort(
      (a, b) =>
        b.popularity - a.popularity ||
        b.titleScore - a.titleScore ||
        a.index - b.index,
    )
    .slice(0, limit);
  const artists = (data?.artists?.items || [])
    .filter((artist) => artist?.uri)
    .sort((a, b) => (Number(b.popularity) || 0) - (Number(a.popularity) || 0))
    .slice(0, 5);
  const albums = (data?.albums?.items || [])
    .filter((album) => album?.uri)
    .sort((a, b) => (Number(b.popularity) || 0) - (Number(a.popularity) || 0))
    .slice(0, 5);

  const lines = rankedTracks.map(
    (item, index) =>
      `${index + 1}. ${trackArtists(item.track)} — ${item.track.name} [${fmtMs(
        item.track.duration_ms,
      )}] (${item.track.uri})`,
  );
  if (artists.length) {
    lines.push(`Артисты: ${artists.map((artist) => `${artist.name} (${artist.uri})`).join('; ')}`);
  }
  if (albums.length) {
    lines.push(
      `Альбомы: ${albums
        .map((album) => `${trackArtists(album)} — ${album.name} (${album.uri})`)
        .join('; ')}`,
    );
  }
  return {
    text: lines.length ? lines.join('\n') : `По запросу «${query}» ничего не найдено.`,
    isError: false,
  };
}

async function toolPlay(args) {
  const deps = defaultDeps();
  const resolution = await resolveMusicIntent(args, deps);
  if (resolution.kind === 'none') {
    return { text: resolution.reason, isError: true };
  }
  await performResolution(resolution, deps);
  const item = resolution.item || {};
  const fromLibrary = resolution.source === 'library' ? ' (из вашей библиотеки)' : '';
  switch (resolution.kind) {
    case 'track':
      return {
        text: `Включено${fromLibrary}: ${trackArtists(item)} — ${item.name}`,
        isError: false,
      };
    case 'album':
      return {
        text: `Включён альбом${fromLibrary}: ${trackArtists(item)} — ${item.name}`,
        isError: false,
      };
    case 'artist':
      return { text: `Включён артист: ${item.name}`, isError: false };
    case 'playlist':
      return {
        text: `Включён плейлист${fromLibrary}: ${item.name}`,
        isError: false,
      };
    case 'liked':
      return {
        text: `Включены любимые треки (${(resolution.tracks || []).length}).`,
        isError: false,
      };
    default:
      return { text: 'Готово.', isError: false };
  }
}

async function toolControl(args) {
  const command = String(args.command || '').trim().toLowerCase();
  const rawValue = args.value;
  if (!command) throw new Error('command обязателен');
  const value = rawValue == null ? '' : String(rawValue).trim();

  if (command === 'current' || command === 'status') return toolStatus();

  const map = {
    pause: ['pause'],
    resume: ['resume'],
    next: ['next'],
    prev: ['prev'],
    previous: ['prev'],
  };
  let cliArgs;
  if (map[command]) {
    cliArgs = map[command];
  } else if (command === 'volume') {
    if (!value) throw new Error('для volume нужен value: 0..100, +10, -10, up, down, mute, unmute');
    cliArgs = ['volume', value];
  } else if (command === 'shuffle') {
    cliArgs = value ? ['shuffle', value] : ['shuffle'];
  } else if (command === 'repeat') {
    cliArgs = value ? ['repeat', value] : ['repeat'];
  } else if (command === 'seek') {
    if (!value) throw new Error('для seek нужен value: 1:20, +20s, -15s, 50% или start/end');
    cliArgs = ['seek', value];
  } else {
    throw new Error(`неизвестная команда: ${command}`);
  }
  const result = await runCliChecked(cliArgs);
  return { text: result.stdout || 'Готово.', isError: false };
}

async function toolQueue(args) {
  const action = String(args.action || 'add').trim().toLowerCase();
  if (action === 'list') {
    const result = await runCliChecked(['queue-list']);
    return { text: result.stdout || 'Очередь пуста.', isError: false };
  }
  if (action !== 'add') throw new Error(`неизвестное действие queue: ${action}`);
  const query = String(args.query || '').trim();
  if (!query) throw new Error('query обязателен для action=add');
  if (/^spotify:track:[A-Za-z0-9]+$/.test(query)) {
    await api(`/me/player/queue?uri=${encodeURIComponent(query)}`, { method: 'POST' });
    return { text: `Добавлено в очередь: ${query}`, isError: false };
  }
  const deps = defaultDeps();
  const intent = buildIntent(args);
  const resolution = await resolveTrack(intent, deps);
  if (!resolution) {
    return {
      text: `Не нашёл трек «${intent.title || query}» в Spotify для очереди.`,
      isError: true,
    };
  }
  const track = resolution.item;
  const deviceId = await activeDeviceId();
  const devicePart = deviceId ? `&device_id=${encodeURIComponent(deviceId)}` : '';
  await api(
    `/me/player/queue?uri=${encodeURIComponent(track.uri)}${devicePart}`,
    { method: 'POST' },
  );
  markRecent(track.uri);
  const fromLibrary = resolution.source === 'library' ? ' (из вашей библиотеки)' : '';
  return {
    text: `Добавлено в очередь${fromLibrary}: ${trackArtists(track)} — ${track.name}`,
    isError: false,
  };
}

async function toolPlaylists() {
  const result = await runCliChecked(['playlists']);
  return { text: result.stdout || 'Плейлистов не найдено.', isError: false };
}

async function toolPlaylist(args) {
  const name = cleanQuotes(args.name || args.query || '');
  if (!name) throw new Error('name обязателен');
  const trackQuery = cleanQuotes(args.track || '');
  const deps = defaultDeps();
  const intent = buildIntent({ query: name, user_query: args.user_query || `плейлист ${name}` });
  const playlist = await resolvePlaylist(name, intent, deps);
  if (!playlist) {
    return { text: `Не нашёл плейлист «${name}» в Spotify.`, isError: true };
  }
  if (playlist.kind === 'liked') {
    await deps.playLiked(playlist.tracks);
    return {
      text: `Включены любимые треки (${playlist.tracks.length}).`,
      isError: false,
    };
  }
  const item = playlist.item;
  const fromLibrary = playlist.source === 'library' ? ' (из вашей библиотеки)' : '';
  if (!trackQuery) {
    await deps.playPlaylist(item);
    return { text: `Включён плейлист${fromLibrary}: ${item.name}`, isError: false };
  }

  const id = item.id || String(item.uri || '').split(':').pop();
  const entries = [];
  if (id) {
    const data =
      (await safeApi(
        `/playlists/${encodeURIComponent(id)}/items?limit=100&market=${DEFAULT_MARKET}`,
      )) ||
      (await safeApi(
        `/playlists/${encodeURIComponent(id)}/tracks?limit=100&market=${DEFAULT_MARKET}`,
      ));
    for (const entry of data?.items || []) {
      entries.push(entry?.track || entry?.item || entry);
    }
  }
  const scored = entries
    .map((track, index) => ({
      track,
      index,
      titleScore: phraseMatchScore(trackQuery, track?.name || ''),
    }))
    .filter((entry) => entry.track?.uri && entry.titleScore >= 0.75)
    .sort(
      (a, b) =>
        b.titleScore - a.titleScore ||
        (Number(b.track.popularity) || 0) - (Number(a.track.popularity) || 0) ||
        a.index - b.index,
    );
  if (!scored.length) {
    return {
      text: `В плейлисте «${item.name}» не нашёл трек «${trackQuery}».`,
      isError: true,
    };
  }
  const chosen = scored[0];
  const deviceId = await activeDeviceId();
  if (!deviceId) {
    await openLocalUri(item.uri || 'spotify:');
    return {
      text: `Открыл плейлист «${item.name}» в Spotify: нет активного устройства для точного запуска.`,
      isError: false,
    };
  }
  try {
    await api(`/me/player/play?device_id=${encodeURIComponent(deviceId)}`, {
      method: 'PUT',
      body: { context_uri: item.uri, offset: { position: chosen.index } },
    });
    markRecent(chosen.track.uri);
  } catch (error) {
    if (error.status === 403 || error.status === 404) {
      await openLocalUri(item.uri || 'spotify:');
      return {
        text: `Открыл плейлист «${item.name}» в Spotify (API не дал запустить трек).`,
        isError: false,
      };
    }
    throw error;
  }
  return {
    text: `Включён трек «${chosen.track.name}» из плейлиста «${item.name}».`,
    isError: false,
  };
}

async function toolDevices(args) {
  const action = String(args.action || 'list').trim().toLowerCase();
  if (action === 'list') {
    const result = await runCliChecked(['devices', '--json']);
    let text = result.stdout || 'Устройства не найдены.';
    try {
      const devices = JSON.parse(result.stdout);
      if (Array.isArray(devices)) {
        text = devices.length
          ? devices
              .map(
                (device) =>
                  `${device.is_active ? '● ' : '○ '}${device.name} [${device.type}]${
                    device.id ? ` (${device.id})` : ''
                  }`,
              )
              .join('\n')
          : 'Устройства Spotify не найдены.';
      }
    } catch {}
    return { text, isError: false };
  }
  if (action === 'transfer') {
    const target = String(args.target || '').trim();
    if (!target) throw new Error('target обязателен для action=transfer');
    const result = await runCliChecked(['transfer', target]);
    return { text: result.stdout || 'Готово.', isError: false };
  }
  throw new Error(`неизвестное действие devices: ${action}`);
}

async function toolWhoami() {
  const result = await runCliChecked(['whoami']);
  return { text: result.stdout || 'Не удалось определить аккаунт Spotify.', isError: false };
}

const TOOLS = [
  {
    name: 'status',
    description:
      'Показать, что сейчас играет в Spotify: трек, исполнитель, альбом, прогресс, громкость, устройство, shuffle/repeat.',
    inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  },
  {
    name: 'search',
    description:
      'Найти треки, артистов и альбомы в Spotify через Web API (market=from_token). Возвращает список с URI.',
    inputSchema: {
      type: 'object',
      properties: {
        query: { type: 'string', description: 'Название трека, исполнитель или запрос' },
        limit: {
          type: 'integer',
          minimum: 1,
          maximum: 10,
          description: 'Сколько треков вернуть (по умолчанию 8)',
        },
      },
      required: ['query'],
      additionalProperties: false,
    },
  },
  {
    name: 'play',
    description:
      'Универсальное воспроизведение Spotify по названию: ищет трек (type=track, market=from_token, ' +
      'сортировка по popularity), затем артиста/альбом, и только при явном слове «плейлист» или если ничего ' +
      'не нашлось — плейлист. Сначала проверяет библиотеку/Liked Songs/недавние. Передавай название из ' +
      'просьбы в query, отдельно названного исполнителя — в artist (или исходную фразу в user_query).',
    inputSchema: {
      type: 'object',
      properties: {
        query: { type: 'string', description: 'Название трека/исполнителя/альбома из просьбы' },
        artist: { type: 'string', description: 'Исполнитель, если назван отдельно' },
        album: { type: 'boolean', description: 'true, если пользователь просит альбом целиком' },
        index: { type: 'integer', minimum: 1, description: 'Необязательный номер результата' },
        user_query: { type: 'string', description: 'Исходная фраза пользователя (необязательно)' },
      },
      required: ['query'],
      additionalProperties: false,
    },
  },
  {
    name: 'control',
    description:
      'Управление воспроизведением Spotify: pause, resume, next, prev, current, volume (value: 0..100, +10, -10, up, down, mute, unmute), shuffle (on/off), repeat (track/context/off), seek (1:20, +20s, -15s, 50%, start, end).',
    inputSchema: {
      type: 'object',
      properties: {
        command: {
          type: 'string',
          enum: ['pause', 'resume', 'next', 'prev', 'current', 'volume', 'shuffle', 'repeat', 'seek'],
        },
        value: { type: 'string', description: 'Значение для volume/shuffle/repeat/seek' },
      },
      required: ['command'],
      additionalProperties: false,
    },
  },
  {
    name: 'queue',
    description:
      'Добавить трек в очередь Spotify (action=add, query) или показать очередь (action=list). Не запускает воспроизведение сразу.',
    inputSchema: {
      type: 'object',
      properties: {
        action: { type: 'string', enum: ['add', 'list'], description: 'add по умолчанию' },
        query: { type: 'string', description: 'Трек и исполнитель для action=add' },
        artist: { type: 'string', description: 'Исполнитель, если назван отдельно' },
        user_query: { type: 'string', description: 'Исходная фраза пользователя (необязательно)' },
      },
      additionalProperties: false,
    },
  },
  {
    name: 'playlists',
    description: 'Показать плейлисты пользователя в Spotify.',
    inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  },
  {
    name: 'playlist',
    description:
      'Включить плейлист Spotify по названию или конкретный трек из него (укажи track). ' +
      'Используй для явного слова «плейлист»/«playlist» или локального плейлиста; ' +
      'для обычного названия трека используй play.',
    inputSchema: {
      type: 'object',
      properties: {
        name: { type: 'string', description: 'Название плейлиста' },
        track: { type: 'string', description: 'Необязательный трек из этого плейлиста' },
        user_query: { type: 'string', description: 'Исходная фраза пользователя (необязательно)' },
      },
      required: ['name'],
      additionalProperties: false,
    },
  },
  {
    name: 'devices',
    description:
      'Показать устройства Spotify Connect или перенести воспроизведение (action=transfer, target=pc/phone/имя).',
    inputSchema: {
      type: 'object',
      properties: {
        action: { type: 'string', enum: ['list', 'transfer'], description: 'list по умолчанию' },
        target: { type: 'string', description: 'pc, phone или имя устройства для transfer' },
      },
      additionalProperties: false,
    },
  },
  {
    name: 'whoami',
    description: 'Показать авторизованный аккаунт Spotify (проверка авторизации CLI).',
    inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  },
];

const HANDLERS = {
  status: () => toolStatus(),
  search: (args) => toolSearch(args),
  play: (args) => toolPlay(args),
  control: (args) => toolControl(args),
  queue: (args) => toolQueue(args),
  playlists: () => toolPlaylists(),
  playlist: (args) => toolPlaylist(args),
  devices: (args) => toolDevices(args),
  whoami: () => toolWhoami(),
};

async function callTool(name, args) {
  const handler = HANDLERS[name];
  if (!handler) throw new Error(`неизвестный инструмент Spotify: ${name}`);
  try {
    const result = await handler(args && typeof args === 'object' ? args : {});
    return {
      content: [{ type: 'text', text: String(result.text || '') }],
      isError: Boolean(result.isError),
    };
  } catch (error) {
    const message = String(error?.message || error);
    return {
      content: [{ type: 'text', text: message }],
      isError: true,
    };
  }
}

// ---------------------------------------------------------------------------
// MCP stdio JSON-RPC server
// ---------------------------------------------------------------------------

function send(message) {
  process.stdout.write(`${JSON.stringify(message)}\n`);
}

function reply(id, result) {
  send({ jsonrpc: '2.0', id, result });
}

function replyError(id, code, message) {
  send({ jsonrpc: '2.0', id, error: { code, message } });
}

async function handleMessage(message) {
  if (!message || typeof message !== 'object') return;
  const { id, method, params } = message;
  // Notifications have no id and must not receive a response.
  if (id == null) return;

  try {
    switch (method) {
      case 'initialize':
        reply(id, {
          protocolVersion: params?.protocolVersion || '2024-11-05',
          capabilities: { tools: {} },
          serverInfo: { name: 'jarvis-spotify-cli', version: '0.2.0' },
        });
        break;
      case 'ping':
        reply(id, {});
        break;
      case 'tools/list':
        reply(id, { tools: TOOLS });
        break;
      case 'tools/call': {
        const name = params?.name;
        if (!HANDLERS[name]) {
          replyError(id, -32602, `Unknown tool: ${name}`);
          break;
        }
        const result = await callTool(name, params?.arguments || {});
        reply(id, result);
        break;
      }
      case 'resources/list':
        reply(id, { resources: [] });
        break;
      case 'prompts/list':
        reply(id, { prompts: [] });
        break;
      default:
        replyError(id, -32601, `Method not found: ${method}`);
    }
  } catch (error) {
    replyError(id, -32603, String(error?.message || error));
  }
}

function startServer() {
  const pending = new Set();
  const input = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  const track = (promise) => {
    const tracked = Promise.resolve(promise).finally(() => pending.delete(tracked));
    pending.add(tracked);
  };
  input.on('line', (line) => {
    const trimmed = line.trim();
    if (!trimmed) return;
    if (/^content-length:/i.test(trimmed)) return;
    let message;
    try {
      message = JSON.parse(trimmed);
    } catch {
      return;
    }
    if (Array.isArray(message)) {
      for (const item of message) track(handleMessage(item));
    } else {
      track(handleMessage(message));
    }
  });
  input.on('close', () => {
    Promise.allSettled([...pending]).finally(() => process.exit(0));
  });
}

// ---------------------------------------------------------------------------
// Offline self-test (abstract fixtures) and live picker probe
// ---------------------------------------------------------------------------

function assert(condition, message) {
  if (!condition) throw new Error(`SELF-TEST FAILED: ${message}`);
}

function makeFakeDeps({
  tracks = [],
  artists = [],
  albums = [],
  playlists = [],
  library = { tracks: [], likedTracks: [], albums: [], playlists: [] },
} = {}) {
  const calls = [];
  const resolveItems = (value, query) => (typeof value === 'function' ? value(query) : value);
  return {
    market: DEFAULT_MARKET,
    calls,
    async search(type, query, options = {}) {
      calls.push({ type, query, options });
      if (type === 'track') {
        return {
          tracks: { items: resolveItems(tracks, query) },
          artists: { items: [] },
          albums: { items: [] },
        };
      }
      if (type === 'playlist') {
        return { playlists: { items: resolveItems(playlists, query) } };
      }
      return {
        artists: { items: resolveItems(artists, query) },
        albums: { items: resolveItems(albums, query) },
        tracks: { items: [] },
      };
    },
    async library() {
      return library;
    },
    async playTrack(item) {
      calls.push({ play: 'track', item });
    },
    async playAlbum(item) {
      calls.push({ play: 'album', item });
    },
    async playArtist(item) {
      calls.push({ play: 'artist', item });
    },
    async playPlaylist(item) {
      calls.push({ play: 'playlist', item });
    },
    async playLiked(items) {
      calls.push({ play: 'liked', items });
    },
  };
}

async function selfTest() {
  // 1. Intent parsing: Cyrillic/Latin titles, artist hints, playlists, albums.
  const cyrillic = parseMusicIntent('Включи песню «Тестовый ветер»');
  assert(cyrillic.title === 'Тестовый ветер', 'Cyrillic title parsed');
  assert(!cyrillic.artist && !cyrillic.explicitPlaylist, 'Cyrillic title has no artist');

  const cyrArtistPhrase = parseMusicIntent('«Тестовый ветер» — это Пример Исполнитель');
  assert(cyrArtistPhrase.title === 'Тестовый ветер', 'em-dash phrase title');
  assert(cyrArtistPhrase.artist === 'Пример Исполнитель', 'em-dash phrase artist');

  const cyrArtistNoun = parseMusicIntent('Включи трек «Тестовый ветер» артиста Пример Исполнитель');
  assert(cyrArtistNoun.title === 'Тестовый ветер', 'artist-noun phrase title');
  assert(cyrArtistNoun.artist === 'Пример Исполнитель', 'artist-noun phrase artist');

  const latinArtist = parseMusicIntent('play Sample Track by Demo Artist');
  assert(latinArtist.title === 'Sample Track', 'Latin phrase title');
  assert(latinArtist.artist === 'Demo Artist', 'Latin phrase artist');

  const playlistIntent = parseMusicIntent('Включи плейлист «Утренний кофе»');
  assert(playlistIntent.explicitPlaylist, 'playlist flag');
  assert(playlistIntent.title === 'Утренний кофе', 'playlist name');

  const albumIntent = parseMusicIntent('Включи альбом «Первый снег»');
  assert(albumIntent.explicitAlbum, 'album flag');
  assert(albumIntent.title === 'Первый снег', 'album name');

  const combined = buildIntent({
    query: 'Тестовый ветер',
    user_query: 'Включи «Тестовый ветер» — это Demo Artist',
  });
  assert(combined.title === 'Тестовый ветер', 'buildIntent keeps title');
  assert(combined.artist === 'Demo Artist', 'buildIntent extracts artist from user phrase');

  // 2. Search URL always carries market=from_token.
  const searchPath = buildSearchPath('track', 'track:Тестовый ветер artist:Пример Исполнитель', {
    limit: 10,
  });
  const searchParams = new URL(searchPath, 'https://api.spotify.com').searchParams;
  assert(searchParams.get('market') === 'from_token', 'search URL has market');
  assert(searchParams.get('type') === 'track', 'search URL has type');
  assert(searchParams.get('limit') === '10', 'search URL has limit');
  assert(
    searchParams.get('q') === 'track:Тестовый ветер artist:Пример Исполнитель',
    'search URL keeps field-filter query',
  );

  // 3. Highest popularity wins (not the first array item).
  const popularityTracks = [
    {
      uri: 'spotify:track:low',
      name: 'Sample Track',
      artists: [{ name: 'Demo Artist' }],
      popularity: 20,
    },
    {
      uri: 'spotify:track:high',
      name: 'Sample Track',
      artists: [{ name: 'Demo Artist' }],
      popularity: 85,
    },
  ];
  const popularityDeps = makeFakeDeps({ tracks: popularityTracks });
  const popularPick = await resolveMusicIntent({ query: 'Sample Track' }, popularityDeps);
  assert(popularPick.kind === 'track', 'popularity pick kind');
  assert(popularPick.item.uri === 'spotify:track:high', 'highest popularity selected');
  assert(
    popularityDeps.calls.some(
      (call) => call.type === 'track' && call.options?.market === 'from_token',
    ),
    'track search uses market=from_token',
  );

  // 4. Cyrillic catalog query filters unrelated results and picks the match.
  const cyrillicDeps = makeFakeDeps({
    tracks: [
      {
        uri: 'spotify:track:other',
        name: 'Другой результат',
        artists: [{ name: 'Другой Исполнитель' }],
        popularity: 99,
      },
      {
        uri: 'spotify:track:match',
        name: 'Тестовый ветер',
        artists: [{ name: 'Пример Исполнитель' }],
        popularity: 40,
      },
    ],
  });
  const cyrillicPick = await resolveMusicIntent({ query: 'Тестовый ветер' }, cyrillicDeps);
  assert(cyrillicPick.kind === 'track', 'Cyrillic pick kind');
  assert(cyrillicPick.item.uri === 'spotify:track:match', 'Cyrillic exact match selected');
  assert(
    cyrillicDeps.calls.some(
      (call) => call.type === 'track' && call.options?.market === 'from_token',
    ),
    'Cyrillic search uses market=from_token',
  );

  // 4b. Combined "artist + title" query matches tokens spread across title and
  //     artist fields, and a remix variant does not beat the exact original.
  const comboDeps = makeFakeDeps({
    tracks: [
      {
        uri: 'spotify:track:junk',
        name: 'Unrelated Track',
        artists: [{ name: 'Other Artist' }],
        popularity: 99,
      },
      {
        uri: 'spotify:track:combo',
        name: 'Sample Track',
        artists: [{ name: 'Demo Artist' }],
        popularity: 40,
      },
    ],
  });
  const comboPick = await resolveMusicIntent({ query: 'Demo Artist Sample Track' }, comboDeps);
  assert(comboPick.kind === 'track', 'combined query pick kind');
  assert(comboPick.item.uri === 'spotify:track:combo', 'combined artist+title match');

  const variantDeps = makeFakeDeps({
    tracks: [
      {
        uri: 'spotify:track:remix',
        name: 'Sample Track - Remix',
        artists: [{ name: 'Demo Artist' }],
        popularity: 99,
      },
      {
        uri: 'spotify:track:original',
        name: 'Sample Track',
        artists: [{ name: 'Demo Artist' }],
        popularity: 50,
      },
    ],
  });
  const originalPick = await resolveMusicIntent({ query: 'Sample Track' }, variantDeps);
  assert(originalPick.kind === 'track', 'variant query pick kind');
  assert(originalPick.item.uri === 'spotify:track:original', 'original beats remix variant');

  // 4c. Multi-word Cyrillic query falls back to per-token catalog search when
  //     the full phrase returns noise (all searches keep market=from_token).
  const tokenFallbackDeps = makeFakeDeps({
    tracks: (query) => {
      if (query === 'Пример Ветер') {
        return [
          {
            uri: 'spotify:track:noise',
            name: 'Посторонний результат',
            artists: [{ name: 'Другой' }],
            popularity: 99,
          },
        ];
      }
      if (fold(query) === 'ветер') {
        return [
          {
            uri: 'spotify:track:fallback',
            name: 'Ветер',
            artists: [{ name: 'Пример' }],
            popularity: 10,
          },
        ];
      }
      return [];
    },
  });
  const tokenFallbackPick = await resolveMusicIntent(
    { query: 'Пример Ветер' },
    tokenFallbackDeps,
  );
  assert(tokenFallbackPick.kind === 'track', 'token fallback pick kind');
  assert(
    tokenFallbackPick.item.uri === 'spotify:track:fallback',
    'per-token search resolves multi-word Cyrillic query',
  );

  // 5. Artist hint builds `track:<title> artist:<artist>` and falls back to
  //    transliterated plain query when field-filter search returns nothing.
  const artistCalls = [];
  const artistDeps = makeFakeDeps({
    tracks: (query) => {
      artistCalls.push(query);
      if (query.startsWith('track:')) return [];
      return [
        {
          uri: 'spotify:track:artist-match',
          name: 'Тестовый ветер',
          artists: [{ name: 'Primer' }],
          popularity: 15,
        },
      ];
    },
  });
  const artistIntent = buildIntent({
    query: 'Тестовый ветер',
    user_query: 'Включи «Тестовый ветер» — это Пример',
  });
  const artistPick = await resolveMusicIntent(
    { query: 'Тестовый ветер', user_query: 'Включи «Тестовый ветер» — это Пример' },
    artistDeps,
  );
  assert(artistIntent.artist === 'Пример', 'artist hint from phrase');
  assert(
    artistCalls.some((query) => query === 'track:Тестовый ветер artist:Пример'),
    'field-filter query used first',
  );
  assert(
    artistCalls.some((query) => query.includes('primer')),
    'transliterated plain query used as fallback',
  );
  assert(artistPick.kind === 'track', 'artist hint pick kind');
  assert(artistPick.item.uri === 'spotify:track:artist-match', 'artist hint match selected');

  // 6. Library/Liked/recent tracks take priority over global catalog.
  const libraryDeps = makeFakeDeps({
    tracks: [
      {
        uri: 'spotify:track:global',
        name: 'Sample Track',
        artists: [{ name: 'Demo Artist' }],
        popularity: 99,
      },
    ],
    library: {
      tracks: [
        {
          uri: 'spotify:track:library',
          name: 'Sample Track',
          artists: [{ name: 'Demo Artist' }],
          popularity: 1,
        },
      ],
      likedTracks: [],
      albums: [],
      playlists: [],
    },
  });
  const libraryPick = await resolveMusicIntent({ query: 'Sample Track' }, libraryDeps);
  assert(libraryPick.kind === 'track', 'library pick kind');
  assert(libraryPick.item.uri === 'spotify:track:library', 'library track wins');
  assert(libraryPick.source === 'library', 'library source marker');
  assert(
    libraryDeps.calls.filter((call) => call.type === 'track').length === 0,
    'global track search skipped when library matches',
  );

  // 7. Step 2: empty track search falls back to artist/album search.
  const stepTwoDeps = makeFakeDeps({
    tracks: [],
    artists: [{ uri: 'spotify:artist:1', name: 'Sample Artist', popularity: 70 }],
  });
  const artistFallback = await resolveMusicIntent({ query: 'Sample Artist' }, stepTwoDeps);
  assert(artistFallback.kind === 'artist', 'artist fallback kind');
  assert(artistFallback.item.name === 'Sample Artist', 'artist fallback item');
  assert(
    stepTwoDeps.calls.some(
      (call) => call.type === 'artist,album' && call.options?.market === 'from_token',
    ),
    'artist/album search uses market=from_token',
  );

  // 8. Step 3: nothing found -> playlist search (market=from_token).
  const stepThreeDeps = makeFakeDeps({
    tracks: [],
    artists: [],
    albums: [],
    playlists: [{ uri: 'spotify:playlist:1', name: 'Sample Mix', followers: { total: 12 } }],
  });
  const playlistFallback = await resolveMusicIntent({ query: 'Sample Mix' }, stepThreeDeps);
  assert(playlistFallback.kind === 'playlist', 'playlist fallback kind');
  assert(playlistFallback.item.name === 'Sample Mix', 'playlist fallback item');
  assert(
    stepThreeDeps.calls.some(
      (call) => call.type === 'playlist' && call.options?.market === 'from_token',
    ),
    'playlist search uses market=from_token',
  );

  // 9. Explicit playlist skips track/artist stages and prefers user's library.
  const explicitDeps = makeFakeDeps({
    playlists: [{ uri: 'spotify:playlist:global', name: 'Утренний кофе', followers: { total: 999 } }],
    library: {
      tracks: [],
      likedTracks: [],
      albums: [],
      playlists: [{ uri: 'spotify:playlist:library', name: 'Утренний кофе' }],
    },
  });
  const explicitPick = await resolveMusicIntent(
    { query: 'Включи плейлист «Утренний кофе»' },
    explicitDeps,
  );
  assert(explicitPick.kind === 'playlist', 'explicit playlist kind');
  assert(explicitPick.source === 'library', 'library playlist priority');
  assert(explicitPick.item.uri === 'spotify:playlist:library', 'library playlist selected');
  assert(explicitDeps.calls.length === 0, 'explicit playlist skips catalog search');

  // 10. Explicit album routes to album result (and uses market=from_token).
  const albumDeps = makeFakeDeps({
    albums: [{ uri: 'spotify:album:1', name: 'Первый снег', artists: [{ name: 'Пример Исполнитель' }], popularity: 30 }],
  });
  const albumPick = await resolveMusicIntent(
    { query: 'Включи альбом «Первый снег»' },
    albumDeps,
  );
  assert(albumPick.kind === 'album', 'explicit album kind');
  assert(albumPick.item.uri === 'spotify:album:1', 'explicit album item');
  assert(
    albumDeps.calls.some(
      (call) => call.type === 'artist,album' && call.options?.market === 'from_token',
    ),
    'album search uses market=from_token',
  );

  // 11. Performance helper: playback dispatch reaches the resolved track.
  const playDeps = makeFakeDeps({ tracks: popularityTracks });
  const playResolution = await resolveMusicIntent({ query: 'Sample Track' }, playDeps);
  await performResolution(playResolution, playDeps);
  assert(
    playDeps.calls.some(
      (call) => call.play === 'track' && call.item.uri === 'spotify:track:high',
    ),
    'resolution plays selected track',
  );
  return true;
}

async function livePick(query) {
  const resolution = await resolveMusicIntent({ query }, defaultDeps());
  if (resolution.kind === 'none') {
    console.log(`PICK NONE: ${resolution.reason}`);
    process.exitCode = 1;
    return;
  }
  const source = resolution.source ? ` [${resolution.source}]` : '';
  if (resolution.kind === 'track') {
    console.log(
      `PICK TRACK${source}: ${trackArtists(resolution.item)} — ${resolution.item.name} (${resolution.item.uri})`,
    );
  } else if (resolution.kind === 'album') {
    console.log(
      `PICK ALBUM${source}: ${trackArtists(resolution.item)} — ${resolution.item.name} (${resolution.item.uri})`,
    );
  } else if (resolution.kind === 'artist') {
    console.log(`PICK ARTIST: ${resolution.item.name} (${resolution.item.uri})`);
  } else if (resolution.kind === 'playlist') {
    console.log(`PICK PLAYLIST${source}: ${resolution.item.name} (${resolution.item.uri})`);
  } else if (resolution.kind === 'liked') {
    console.log(`PICK LIKED: ${(resolution.tracks || []).length} tracks`);
  }
}

const entry = process.argv[1] || '';
if (process.argv[2] === '--self-test') {
  selfTest()
    .then(() => console.log('mcp_spotify self-test: OK'))
    .catch((error) => {
      console.error(error?.message || error);
      process.exit(1);
    });
} else if (process.argv[2] === '--test-pick') {
  livePick(process.argv.slice(3).join(' ')).catch((error) => {
    console.error(`PICK ERROR: ${error?.message || error}`);
    process.exit(1);
  });
} else if (entry === __filename || entry.endsWith('mcp_spotify.mjs')) {
  startServer();
}
