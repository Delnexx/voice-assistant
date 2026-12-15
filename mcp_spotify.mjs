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
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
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
    join(__dirname, 'spotify_cli', 'spotify.mjs'),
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

function withTimeout(promise, ms, fallback) {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (value) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(value);
    };
    const timer = setTimeout(() => finish(fallback), ms);
    Promise.resolve(promise).then(
      (value) => finish(value),
      () => finish(fallback),
    );
  });
}

async function mapLimit(items, limit, fn) {
  const results = new Array(items.length);
  let cursor = 0;
  const workers = Array.from(
    { length: Math.min(Math.max(1, limit), Math.max(1, items.length)) },
    async () => {
      for (;;) {
        const index = cursor++;
        if (index >= items.length) return;
        results[index] = await fn(items[index], index);
      }
    },
  );
  await Promise.all(workers);
  return results;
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
    // config.json wins so changes saved in JARVIS Settings apply to the
    // already-running MCP server without a restart; .env keeps the same value.
    const clientId = String(
      readJson(CONFIG_FILE)?.clientId || process.env.SPOTIFY_CLIENT_ID || '',
    ).trim();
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
    if (requestedMarket === DEFAULT_MARKET && error.status === 403) {
      // Older tokens, missing user-read-private scope, or country-restricted
      // market=from_token can all return 403 on search. Retry with a resolved
      // explicit market code instead of surfacing a raw 403 to the caller.
      fromTokenUnsupported = true;
      const fallback = await resolveUserMarket();
      if (process.env.SPOTIFY_MCP_DEBUG) {
        console.error(
          `[spotify-mcp] market=from_token search returned 403; using market=${fallback}`,
        );
      }
      try {
        result = await api(buildSearchPath(type, query, { limit, market: fallback }));
      } catch (fallbackError) {
        throw fallbackError.status === 403 ? error : fallbackError;
      }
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

function decodeUriPart(value) {
  try {
    return decodeURIComponent(String(value || '').replace(/\+/g, ' '));
  } catch {
    return String(value || '');
  }
}

/** Spotify local files use `spotify:local:artist:album:title:duration` URIs. */
function parseLocalUri(uri) {
  const raw = String(uri || '');
  if (!raw.startsWith('spotify:local:')) return null;
  const parts = raw.slice('spotify:local:'.length).split(':');
  let duration = 0;
  if (parts.length >= 4 && /^\d+$/.test(parts[parts.length - 1])) {
    duration = Number(parts.pop());
  }
  const title = parts.length ? decodeUriPart(parts.pop()) : '';
  const album = parts.length ? decodeUriPart(parts.pop()) : '';
  const artist = parts.length ? decodeUriPart(parts.join(':')) : '';
  return { artist, album, title, duration };
}

/**
 * Normalize regular and local-file playlist entries so the rest of the MCP
 * resolver can match/play them uniformly. Local files may have empty
 * `artists`/`name` while the URI still carries artist/album/title metadata.
 */
function normalizeTrack(track, context = {}) {
  if (!track) return null;
  const uri = String(track.uri || '');
  const isLocal = Boolean(track.is_local) || uri.startsWith('spotify:local:');
  let name = String(track.name || '').trim();
  let artistsText = trackArtists(track).trim();
  let album = track.album || null;
  if (isLocal) {
    const parsed = parseLocalUri(uri);
    if (!name && parsed?.title) name = parsed.title;
    if (!artistsText && parsed?.artist) artistsText = parsed.artist;
    if (!album && parsed?.album) {
      album = {
        name: parsed.album,
        uri: null,
        artists: artistsText ? [{ name: artistsText }] : [],
      };
    }
  }
  if (!name) return null;
  return {
    ...track,
    ...context,
    name,
    artists: artistsText
      ? artistsText
          .split(/\s*,\s*/)
          .filter(Boolean)
          .map((artistName) => ({ name: artistName }))
      : [],
    uri,
    album,
    is_local: isLocal,
    duration_ms: Number(track.duration_ms) || Number(parseLocalUri(uri)?.duration) || 0,
  };
}

async function fetchPaged(
  basePath,
  key,
  { limit = 50, maxPages = 10, maxItems = 500, market = '' } = {},
) {
  const items = [];
  let offset = 0;
  for (let page = 0; page < maxPages && items.length < maxItems; page += 1) {
    const separator = basePath.includes('?') ? '&' : '?';
    const marketPart = market ? `&market=${encodeURIComponent(market)}` : '';
    const data = await api(
      `${basePath}${separator}limit=${limit}&offset=${offset}${marketPart}`,
    );
    const pageItems = (data?.[key] || []).filter(Boolean);
    if (!pageItems.length) break;
    items.push(...pageItems);
    offset += pageItems.length;
    const total = Number(data?.total);
    if (!data?.next && !(Number.isFinite(total) && offset < total)) break;
  }
  return items.slice(0, maxItems);
}

function utf8Runs(buffer) {
  const runs = [];
  let start = -1;
  const printable = (byte) =>
    byte === 9 || (byte >= 0x20 && byte <= 0x7e) || byte >= 0x80;
  for (let index = 0; index <= buffer.length; index += 1) {
    const ok = index < buffer.length && printable(buffer[index]);
    if (ok) {
      if (start < 0) start = index;
      continue;
    }
    if (start >= 0) {
      const text = buffer.subarray(start, index).toString('utf8');
      if (!text.includes('\uFFFD')) runs.push({ start, end: index, text });
      start = -1;
    }
  }
  return runs;
}

function cleanBnkMeta(raw) {
  const text = String(raw || '')
    .replace(/^[^ \p{L}\p{N}("«]+/u, '')
    .replace(/[\t\x00-\x1f]+$/g, '')
    .trim();
  if (!text || text.length > 140) return '';
  if (['xx', 'x', 'SPCO', 'LocalFilesStorage'].includes(text)) return '';
  if (/^[A-Za-z]:\\/.test(text)) return '';
  if (!/[\p{L}\p{N}]/u.test(text)) return '';
  return text;
}

/**
 * Parse Spotify Desktop's local-files.bnk heuristic metadata records. The
 * file is a local binary store with repeated UTF-8 strings (title, artist,
 * album, absolute file path); we extract paths and the metadata strings
 * immediately preceding each path. This makes the built-in "Local Files"
 * library discoverable even when the Web API token has no playlist scopes.
 */
function parseLocalFilesFromBnkBuffer(buffer) {
  const runs = utf8Runs(buffer);
  const paths = [];
  for (const run of runs) {
    const regex = /[A-Za-z]:\\[^:*?"<>|\r\n]+?\.(?:mp3|m4a|wav|flac|ogg|aac|wma|opus|mp4)\b/gi;
    for (const match of run.text.matchAll(regex)) {
      const absoluteStart = run.start + match.index;
      paths.push({
        path: match[0],
        start: absoluteStart,
        end: absoluteStart + match[0].length,
        runStart: run.start,
        runEnd: run.end,
      });
    }
  }
  const tracks = [];
  let previousEnd = 0;
  for (const item of paths) {
    const meta = [];
    for (const run of runs) {
      if (run.end <= previousEnd) continue;
      if (run.start >= item.runStart) break;
      const value = cleanBnkMeta(run.text);
      if (
        value &&
        value !== item.path &&
        !/[\\/]/.test(value) &&
        !/\.(?:mp3|m4a|wav|flac|ogg|aac|wma|opus|mp4)$/i.test(value)
      ) {
        meta.push(value);
      }
    }
    previousEnd = item.runEnd;
    const baseName = item.path.split(/[\\/]/).pop() || item.path;
    const withoutExt = baseName.replace(/\.[^.]+$/, '');
    let title = meta[0] || withoutExt;
    let artist = meta[1] || '';
    const album = meta[2] && meta[2] !== meta[1] ? meta[2] : '';
    if (!artist) {
      const separator = title.indexOf(' - ');
      if (separator > 0) {
        artist = title.slice(0, separator).trim();
      } else {
        const fileSeparator = withoutExt.indexOf(' - ');
        if (fileSeparator > 0) {
          artist = withoutExt.slice(0, fileSeparator).trim();
          if (!meta[0]) title = withoutExt.slice(fileSeparator + 3).trim();
        }
      }
    }
    if (!title) continue;
    const fileSeparator = withoutExt.indexOf(' - ');
    const fileArtist =
      fileSeparator > 0 ? withoutExt.slice(0, fileSeparator).trim() : '';
    const fileTitle =
      fileSeparator > 0 ? withoutExt.slice(fileSeparator + 3).trim() : withoutExt.trim();
    tracks.push({ title, artist, album, path: item.path, fileTitle, fileArtist });
  }
  return tracks;
}

function loadLocalFilesBnk() {
  const usersRoot = process.env.APPDATA
    ? join(process.env.APPDATA, 'Spotify', 'Users')
    : '';
  if (!usersRoot || !existsSync(usersRoot)) return [];
  let dirs = [];
  try {
    dirs = readdirSync(usersRoot, { withFileTypes: true })
      .filter((entry) => entry.isDirectory())
      .map((entry) => join(usersRoot, entry.name));
  } catch {
    return [];
  }
  const out = [];
  const seen = new Set();
  for (const dir of dirs) {
    const file = join(dir, 'local-files.bnk');
    if (!existsSync(file)) continue;
    try {
      const parsed = parseLocalFilesFromBnkBuffer(readFileSync(file));
      for (const entry of parsed) {
        const key = entry.path.toLowerCase();
        if (seen.has(key)) continue;
        seen.add(key);
        const uri = `spotify:local:${encodeLocalPart(entry.artist)}:${encodeLocalPart(
          entry.album,
        )}:${encodeLocalPart(entry.title)}:0`;
        const track = normalizeTrack(
          {
            uri,
            name: entry.title,
            artists: entry.artist ? [{ name: entry.artist }] : [],
            album: entry.album ? { name: entry.album, uri: null } : null,
            is_local: true,
            duration_ms: 0,
          },
          {
            _librarySource: 'local-files',
            _localPath: entry.path,
            _localFileTitle: entry.fileTitle,
            _localFileArtist: entry.fileArtist,
            _playlistId: '__local_files__',
            _playlistName: 'Local Files',
            _playlistUri: null,
            _playlistPosition: out.length,
          },
        );
        if (track) out.push(track);
      }
    } catch (error) {
      if (process.env.SPOTIFY_MCP_DEBUG) {
        console.error(`[spotify-mcp] local-files.bnk: ${error.message}`);
      }
    }
  }
  return out;
}

function encodeLocalPart(value) {
  return encodeURIComponent(String(value || '')).replace(/%20/g, '+');
}

function runProcess(command, args, timeoutMs = 6000) {
  return new Promise((resolve, reject) => {
    let child;
    try {
      child = spawn(command, args, { windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
    } catch (error) {
      reject(error);
      return;
    }
    let stdout = '';
    let stderr = '';
    const timer = setTimeout(() => {
      try {
        child.kill();
      } catch {}
      reject(new Error('timeout'));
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
      clearTimeout(timer);
      reject(error);
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      if (code === 0) resolve({ stdout, stderr });
      else reject(new Error(stderr || `exit ${code}`));
    });
  });
}

async function localFileDurationSeconds(path) {
  try {
    const result = await runProcess(
      'ffprobe',
      [
        '-v',
        'error',
        '-show_entries',
        'format=duration',
        '-of',
        'default=nw=1:nk=1',
        path,
      ],
      5000,
    );
    const seconds = Number.parseFloat(result.stdout.trim());
    if (Number.isFinite(seconds) && seconds > 0) return Math.round(seconds);
  } catch {}
  // WAV fallback: parse byte rate and data chunk size without ffprobe.
  try {
    if (path.toLowerCase().endsWith('.wav')) {
      const buffer = readFileSync(path);
      if (buffer.length > 44 && buffer.toString('ascii', 0, 4) === 'RIFF') {
        const byteRate = buffer.readUInt32LE(28);
        let offset = 12;
        while (offset + 8 <= buffer.length) {
          const id = buffer.toString('ascii', offset, offset + 4);
          const size = buffer.readUInt32LE(offset + 4);
          if (id === 'data' && byteRate > 0) {
            return Math.max(1, Math.round(size / byteRate));
          }
          offset += 8 + size + (size % 2);
        }
      }
    }
  } catch {}
  return 0;
}

function buildLocalFileUri(track, durationSeconds) {
  return `spotify:local:${encodeLocalPart(trackArtists(track))}:${encodeLocalPart(
    track.album?.name || '',
  )}:${encodeLocalPart(track.name || '')}:${Math.max(0, Math.round(durationSeconds))}`;
}

async function fetchPlaylistEntries(playlistId, market) {
  const id = encodeURIComponent(playlistId);
  const result = [];
  let offset = 0;
  let useItemsEndpoint = true;
  for (let page = 0; page < 12 && result.length < 1000; page += 1) {
    const endpoint = useItemsEndpoint ? 'items' : 'tracks';
    let data;
    try {
      data = await api(
        `/playlists/${id}/${endpoint}?limit=100&offset=${offset}&market=${encodeURIComponent(
          market,
        )}`,
      );
    } catch (error) {
      if (useItemsEndpoint && (error.status === 400 || error.status === 404)) {
        useItemsEndpoint = false;
        continue;
      }
      throw error;
    }
    const items = data?.items || [];
    if (!items.length) break;
    items.forEach((entry, index) => {
      result.push({ entry, position: offset + index });
    });
    offset += items.length;
    const total = Number(data?.total);
    if (!data?.next && !(Number.isFinite(total) && offset < total)) break;
  }
  return result;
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

function hasUnnegatedMatch(text, regex) {
  for (const match of text.matchAll(regex)) {
    const prefix = text.slice(Math.max(0, match.index - 40), match.index);
    const tail = prefix.trim().split(/\s+/).filter(Boolean).slice(-4);
    if (!tail.some((word) => ['не', 'без', 'not', 'without', 'no'].includes(word))) {
      return true;
    }
  }
  return false;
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
  const explicitPlaylist = hasUnnegatedMatch(lower, /плейлист\p{L}*|playlist/giu);
  const explicitAlbum = hasUnnegatedMatch(lower, /альбом\p{L}*|\balbum\b/giu);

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
  const queryCompact = compactText(titleText);
  const queryLatin = compactLatin(titleText);
  const baseArtistTokens = significantTokens(trackArtists(track));
  const artistTokens = track?._localFileArtist
    ? [...new Set([...baseArtistTokens, ...significantTokens(track._localFileArtist)])]
    : baseArtistTokens;

  let artistScore = 1;
  let artistOk = true;
  if (intent.artist) {
    artistScore = Math.max(
      phraseMatchScore(intent.artist, trackArtists(track)),
      track?._localFileArtist
        ? phraseMatchScore(intent.artist, track._localFileArtist)
        : 0,
    );
    artistOk = artistScore >= 0.5;
  }

  const titleVariants = [track?.name || ''];
  if (track?._localFileTitle) titleVariants.push(track._localFileTitle);

  let best = null;
  for (const variant of titleVariants) {
    if (!variant.trim()) continue;
    const titleTokens = significantTokens(variant);
    const compactExact =
      compactText(variant) === queryCompact ||
      (Boolean(queryLatin) && compactLatin(variant) === queryLatin);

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
    const titleOk = intent.artist
      ? titleCoverage >= 0.75 && extraTitleTokens === 0
      : compactExact ||
        (titleHitCount > 0 &&
          totalCoverage >= 0.75 &&
          extraTitleTokens === 0 &&
          (titleCoverage >= 0.25 || titleHitCount === queryTokens.length));
    const candidate = {
      titleScore: compactExact ? 1 : totalCoverage,
      titleCoverage,
      totalCoverage,
      artistScore,
      artistOk,
      titleOk,
      popularity: Number(track?.popularity) || 0,
      orderIndex,
    };
    if (
      !best ||
      Number(candidate.titleOk) > Number(best.titleOk) ||
      (candidate.titleOk === best.titleOk &&
        candidate.totalCoverage > best.totalCoverage) ||
      (candidate.titleOk === best.titleOk &&
        candidate.totalCoverage === best.totalCoverage &&
        candidate.titleScore > best.titleScore)
    ) {
      best = candidate;
    }
  }
  return (
    best || {
      titleScore: 0,
      titleCoverage: 0,
      totalCoverage: 0,
      artistScore,
      artistOk,
      titleOk: false,
      popularity: Number(track?.popularity) || 0,
      orderIndex,
    }
  );
}

function isPlayableTrackUri(uri) {
  return (
    typeof uri === 'string' &&
    (uri.startsWith('spotify:track:') || uri.startsWith('spotify:local:'))
  );
}

function rankTracksForIntent(intent, tracks, { requireArtist = false } = {}) {
  const evaluated = (tracks || [])
    .filter((track) => isPlayableTrackUri(track?.uri))
    .map((track, index) => ({ track, ...evaluateTrack(intent, track, index) }))
    .filter((item) => item.titleOk && (!intent.artist || item.artistOk));
  if (!evaluated.length) return [];
  evaluated.sort(
    (a, b) =>
      b.popularity - a.popularity ||
      b.titleScore - a.titleScore ||
      a.orderIndex - b.orderIndex,
  );
  return requireArtist && intent.artist
    ? evaluated.filter((item) => item.artistOk)
    : evaluated;
}

function chooseBestTrack(intent, tracks, { requireArtist = false } = {}) {
  return rankTracksForIntent(intent, tracks, { requireArtist })[0] || null;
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
  const libraryPromise = deps.library().catch(() => ({
    tracks: [],
    likedTracks: [],
    albums: [],
    playlists: [],
    playlistTracks: [],
  }));
  // A cold library scan can take a while; do not stall the first music command
  // on it. Use a fast cached/immediate library answer when available, then
  // search the catalog in parallel; only fall back to awaiting the full library
  // if the catalog search does not produce a match.
  const fastLibrary = await withTimeout(libraryPromise, 250, null);
  const checkLibrary = (library) => {
    if (!library) return null;
    const libraryTracks = [...(library.tracks || []), ...(library.playlistTracks || [])];
    const fromLibrary = chooseBestTrack(intent, libraryTracks, {
      requireArtist: Boolean(intent.artist),
    });
    return fromLibrary ? { kind: 'track', item: fromLibrary.track, source: 'library' } : null;
  };
  const quickLibraryPick = checkLibrary(fastLibrary);
  if (quickLibraryPick) return quickLibraryPick;

  const queries = trackSearchQueries(intent).slice(0, 6);
  const responses = await Promise.all(
    queries.map((query) =>
      deps
        .search('track', query, {
          limit: 10,
          market: deps.market || DEFAULT_MARKET,
        })
        .catch(() => null),
    ),
  );
  const tracks = [];
  const seen = new Set();
  for (const data of responses) {
    for (const track of data?.tracks?.items || []) {
      if (!track?.uri || seen.has(track.uri)) continue;
      seen.add(track.uri);
      tracks.push(track);
    }
  }
  const bestCatalog = chooseBestTrack(intent, tracks);
  if (bestCatalog) return { kind: 'track', item: bestCatalog.track, source: 'catalog' };

  if (!fastLibrary) {
    const slowLibraryPick = checkLibrary(await libraryPromise);
    if (slowLibraryPick) return slowLibraryPick;
  }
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
  if (intent.explicitAlbum) {
    const library = await withTimeout(
      deps.library().catch(() => ({ albums: [] })),
      250,
      null,
    );
    if (library) {
      const libraryAlbum = chooseBestAlbum(intent, library.albums || [], {
        requireArtist: Boolean(intent.artist),
      });
      if (libraryAlbum) {
        return { kind: 'album', item: libraryAlbum.album, source: 'library' };
      }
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

function looseNameScore(a, b) {
  const left = latinForm(a);
  const right = latinForm(b);
  if (!left || !right) return 0;
  if (left === right) return 1;
  const maxLen = Math.max(left.length, right.length);
  if (maxLen < 4) return 0;
  const similarity = 1 - levenshtein(left, right) / maxLen;
  const prefix = left.slice(0, 3) === right.slice(0, 3);
  return prefix ? similarity + 0.05 : similarity;
}

function pickLibraryPlaylist(name, library) {
  const playlists = (library?.playlists || []).filter((playlist) => playlist?.uri);
  const strong = playlists
    .map((playlist, index) => scorePlaylist(name, playlist, index))
    .filter((item) => item.match >= 0.75)
    .sort(
      (a, b) =>
        b.match - a.match ||
        b.followers - a.followers ||
        a.orderIndex - b.orderIndex,
    );
  if (strong.length) {
    return { kind: 'playlist', item: strong[0].playlist, source: 'library' };
  }
  // Speech recognition may garble a personal playlist name (for example a
  // slightly misspelled version of a stored playlist). Only the user's own
  // library is matched loosely, never the public catalog, so random playlists
  // cannot win.
  const loose = playlists
    .map((playlist, index) => ({ playlist, index, score: looseNameScore(name, playlist?.name || '') }))
    .filter((item) => item.score >= 0.55)
    .sort((a, b) => b.score - a.score || a.index - b.index);
  if (loose.length) {
    return { kind: 'playlist', item: loose[0].playlist, source: 'library' };
  }
  return null;
}

async function resolvePlaylist(name, intent, deps) {
  const cleanedName = cleanQuotes(name || intent?.title || intent?.query || '');
  if (!cleanedName) return null;

  if (isLikedCollectionQuery(cleanedName)) {
    const library = await deps.library().catch(() => ({
      likedTracks: [],
      playlists: [],
      tracks: [],
      albums: [],
    }));
    const liked = library.likedTracks || [];
    if (liked.length) return { kind: 'liked', tracks: liked, source: 'library' };
  }

  const playlistsPromise = (
    deps.playlists
      ? deps.playlists()
      : deps.library().then((library) => library?.playlists || [])
  ).catch(() => []);
  const fastPlaylists = await withTimeout(playlistsPromise, 250, null);
  const listFrom = (playlists) => ({ playlists: playlists || [] });
  const fastPick = fastPlaylists
    ? pickLibraryPlaylist(cleanedName, listFrom(fastPlaylists))
    : null;
  if (fastPick) return fastPick;

  let strongCatalog = null;
  try {
    const data = await deps.search('playlist', cleanedName, {
      limit: 10,
      market: deps.market || DEFAULT_MARKET,
    });
    const items = (data?.playlists?.items || []).filter((playlist) => playlist?.uri);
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
      strongCatalog = { kind: 'playlist', item: strong[0].playlist, source: 'catalog' };
    }
  } catch {
    strongCatalog = null;
  }

  // User's own playlists (including private/local ones) always win over a
  // similarly named public catalog playlist, even if the account fetch was slow.
  if (!fastPlaylists) {
    const slowPick = pickLibraryPlaylist(
      cleanedName,
      listFrom(await playlistsPromise),
    );
    if (slowPick) return slowPick;
  }
  if (strongCatalog) return strongCatalog;
  // No name match: never substitute a random/popular playlist for the query.
  return null;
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

async function getPlaybackState() {
  try {
    return await api('/me/player');
  } catch {
    return null;
  }
}

function describePlaybackState(state) {
  if (!state) return 'нет активного устройства или Spotify не отвечает';
  const item = state.item;
  if (!item) return state.is_playing ? 'играет что-то без названия' : 'ничего не играет';
  return `${state.is_playing ? 'играет' : 'на паузе'}: ${trackArtists(item)} — ${item.name}`;
}

function trackMatcher(track) {
  const targetUri = String(track?.uri || '');
  const targetName = fold(track?.name || '');
  return (state) => {
    if (!state?.is_playing || !state.item) return false;
    if (targetUri && state.item.uri === targetUri) return true;
    // Local files may report a slightly different URI casing/encoding.
    return Boolean(
      track?.is_local &&
        targetName &&
        state.item.name &&
        fold(state.item.name) === targetName,
    );
  };
}

function albumMatcher(album) {
  const targetUri = String(album?.uri || '');
  return (state) =>
    Boolean(
      state?.is_playing &&
        (state.context?.uri === targetUri || state.item?.album?.uri === targetUri),
    );
}

function playlistMatcher(playlist, track = null) {
  const targetUri = String(playlist?.uri || '');
  return (state) =>
    Boolean(
      state?.is_playing &&
        state.context?.uri === targetUri &&
        (!track || trackMatcher(track)(state)),
    );
}

async function verifyPlayback(matcher, label) {
  for (let attempt = 0; attempt < 10; attempt += 1) {
    const state = await getPlaybackState();
    if (state && matcher(state)) return state;
    await delay(350);
  }
  const actual = await getPlaybackState();
  throw new Error(
    `Spotify не подтвердил воспроизведение «${label}»: ${describePlaybackState(actual)}.`,
  );
}

let libraryCache = null;
let libraryLoading = null;
let playlistTracksCache = null;
let playlistTracksLoading = null;
let playlistSummariesCache = null;
let playlistSummariesLoading = null;

async function loadPlaylistSummaries() {
  if (!hasScope('playlist-read-private') && !hasScope('playlist-read-collaborative')) {
    return [];
  }
  if (playlistSummariesCache && Date.now() - playlistSummariesCache.at < 120000) {
    return playlistSummariesCache.value;
  }
  if (playlistSummariesLoading) return playlistSummariesLoading;
  playlistSummariesLoading = fetchPaged('/me/playlists', 'items', {
    limit: 50,
    maxPages: 10,
    maxItems: 500,
  })
    .then((playlists) => {
      playlistSummariesCache = { at: Date.now(), value: playlists };
      return playlists;
    })
    .catch((error) => {
      if (process.env.SPOTIFY_MCP_DEBUG) {
        console.error(`[spotify-mcp] playlists: ${error.message}`);
      }
      return [];
    })
    .finally(() => {
      playlistSummariesLoading = null;
    });
  return playlistSummariesLoading;
}

/**
 * Automatically pull the user's playlists and their tracks (including local
 * files) so the MCP resolver can recognize and play library-only songs.
 */
async function loadPlaylistTrackIndex({ force = false } = {}) {
  if (!hasScope('playlist-read-private') && !hasScope('playlist-read-collaborative')) {
    return [];
  }
  if (!force && playlistTracksCache && Date.now() - playlistTracksCache.at < 120000) {
    return playlistTracksCache.value;
  }
  if (playlistTracksLoading) return playlistTracksLoading;
  playlistTracksLoading = (async () => {
    const playlists = (await loadPlaylistSummaries()).slice(0, 20);
    const market = await resolveUserMarket().catch(() => 'US');
    const chunks = await mapLimit(playlists, 4, async (playlist) => {
      if (!playlist?.id || !playlist?.uri) return [];
      try {
        const entries = await fetchPlaylistEntries(playlist.id, market);
        const out = [];
        for (const { entry, position } of entries) {
          const raw = entry?.track || entry?.item || entry;
          if (!raw) continue;
          if (raw.type && raw.type !== 'track' && !raw.is_local) continue;
          const normalized = normalizeTrack(raw, {
            _librarySource: 'playlist',
            _playlistId: playlist.id,
            _playlistName: playlist.name || '',
            _playlistUri: playlist.uri,
            _playlistPosition: position,
          });
          if (normalized) out.push(normalized);
        }
        return out;
      } catch (error) {
        if (process.env.SPOTIFY_MCP_DEBUG) {
          console.error(
            `[spotify-mcp] playlist "${playlist.name}" tracks: ${error.message}`,
          );
        }
        return [];
      }
    });
    return chunks.flat().slice(0, 1500);
  })()
    .then((tracks) => {
      playlistTracksCache = { at: Date.now(), value: tracks };
      return tracks;
    })
    .catch((error) => {
      if (process.env.SPOTIFY_MCP_DEBUG) {
        console.error(`[spotify-mcp] playlist tracks: ${error.message}`);
      }
      return [];
    })
    .finally(() => {
      playlistTracksLoading = null;
    });
  return playlistTracksLoading;
}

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

    const addTrack = (raw, source) => {
      const track = normalizeTrack(raw, { _librarySource: source });
      if (!track || !isPlayableTrackUri(track.uri)) return null;
      if (seenTracks.has(track.uri)) return null;
      seenTracks.add(track.uri);
      tracks.push(track);
      return track;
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

    const [recentTracksRes, likedRes, recentlyPlayedRes, userPlaylists, albumsRes] =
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
        canReadPlaylists ? loadPlaylistSummaries() : Promise.resolve([]),
        canReadLibrary
          ? safeApi(`/me/albums?limit=50&market=${encodeURIComponent(libraryMarket)}`)
          : null,
      ]);

    for (const entry of likedRes?.items || []) {
      const raw = entry?.track || entry;
      if (!raw) continue;
      const track = addTrack(raw, 'liked');
      if (
        track?.uri &&
        track.uri.startsWith('spotify:track:') &&
        !likedTracks.some((item) => item.uri === track.uri)
      ) {
        likedTracks.push(track);
      }
    }
    for (const entry of recentlyPlayedRes?.items || []) {
      if (entry?.track) addTrack(entry.track, 'recent');
    }
    for (const track of recentTracksRes?.tracks || []) {
      if (track) addTrack(track, 'recent');
    }
    for (const playlist of userPlaylists || []) addPlaylist(playlist);
    for (const entry of albumsRes?.items || []) {
      if (entry?.album) addAlbum(entry.album);
    }

    const apiPlaylistTracks = canReadPlaylists
      ? await loadPlaylistTrackIndex().catch(() => [])
      : [];
    const localFiles = loadLocalFilesBnk();
    const playlistTracks = [...apiPlaylistTracks, ...localFiles];
    if (
      localFiles.length > 0 &&
      !playlists.some((playlist) => String(playlist.name || '').toLowerCase() === 'local files')
    ) {
      playlists.unshift({
        id: '__local_files__',
        name: 'Local Files',
        uri: 'spotify:local-files',
        tracks: { total: localFiles.length },
        owner: { display_name: 'Spotify Desktop' },
        public: false,
        _localFiles: true,
      });
    }
    return { tracks, likedTracks, albums, playlists, playlistTracks };
  })()
    .then((value) => {
      libraryCache = { at: Date.now(), value };
      return value;
    })
    .catch((error) => {
      if (process.env.SPOTIFY_MCP_DEBUG) {
        console.error(`[spotify-mcp] library: ${error.message}`);
      }
      return { tracks: [], likedTracks: [], albums: [], playlists: [], playlistTracks: [] };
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
    playlists: () => loadPlaylistSummaries(),
    playTrack: async (track) => {
      if (track?._localPath && !track._playlistUri) {
        await playLocalTrack(track);
        return;
      }
      const hasPlaylistContext =
        track?._playlistUri && Number.isInteger(track?._playlistPosition);
      const hasAlbumContext =
        track?.album?.uri && String(track.album.uri).startsWith('spotify:album:');
      if (hasPlaylistContext) {
        // Keep the playlist context so Spotify continues to the next track
        // (and so local files from personal playlists resolve by position).
        await apiPlay(
          {
            context_uri: track._playlistUri,
            offset: { position: track._playlistPosition },
          },
          track.uri,
        );
        await verifyPlayback(
          playlistMatcher({ uri: track._playlistUri }, track),
          `${trackArtists(track)} — ${track.name}`,
        );
      } else if (hasAlbumContext) {
        // Playing a bare URI list pauses after one song; album context with
        // an offset behaves like manual playback and continues automatically.
        await apiPlay(
          { context_uri: track.album.uri, offset: { uri: track.uri } },
          track.uri,
        );
        await verifyPlayback(
          trackMatcher(track),
          `${trackArtists(track)} — ${track.name}`,
        );
      } else {
        await apiPlay({ uris: [track.uri] }, track.uri);
        await verifyPlayback(
          trackMatcher(track),
          `${trackArtists(track)} — ${track.name}`,
        );
      }
      markRecent(track.uri);
    },
    playAlbum: async (album) => {
      await apiPlay({ context_uri: album.uri }, album.uri);
      await verifyPlayback(
        albumMatcher(album),
        `${trackArtists(album)} — ${album.name}`,
      );
      markRecent(album.uri);
    },
    playArtist: async (artist) => {
      const market = await resolveUserMarket().catch(() => 'US');
      let tracks = [];
      try {
        const data = await api(
          `/artists/${encodeURIComponent(artist.id)}/top-tracks?market=${encodeURIComponent(market)}`,
        );
        tracks = (data?.tracks || []).filter((track) => track?.uri).slice(0, 10);
      } catch (error) {
        if (error.status !== 403 && error.status !== 404) throw error;
      }
      if (!tracks.length) {
        // Some tokens/markets reject artist top-tracks with 403; fall back to
        // regular track search by the artist name.
        const data = await searchSpotify('track', artist.name || '', {
          limit: 10,
          market,
        });
        tracks = (data?.tracks?.items || []).filter((track) => track?.uri).slice(0, 10);
      }
      if (!tracks.length) throw new Error(`У артиста «${artist.name}» нет доступных треков.`);
      const trackUris = new Set(tracks.map((track) => track.uri));
      await apiPlay(
        { uris: tracks.map((track) => track.uri) },
        `spotify:artist:${artist.id}`,
      );
      await verifyPlayback(
        (state) =>
          Boolean(
            state?.is_playing &&
              (trackUris.has(state.item?.uri) ||
                state.context?.uri === `spotify:artist:${artist.id}`),
          ),
        artist.name || 'артист',
      );
      markRecent(tracks[0].uri);
    },
    playPlaylist: async (playlist) => {
      if (playlist?._localFiles || playlist?.id === '__local_files__') {
        const local = loadLocalFilesBnk();
        if (!local.length) throw new Error('Локальные файлы Spotify не найдены.');
        await playLocalTrack(local[0]);
        return;
      }
      await apiPlay({ context_uri: playlist.uri }, playlist.uri);
      await verifyPlayback(playlistMatcher(playlist), playlist.name || 'плейлист');
      markRecent(playlist.uri);
    },
    playLiked: async (tracks) => {
      const chosen = (tracks || []).filter((track) => track?.uri).slice(0, 50);
      const uris = chosen.map((track) => track.uri);
      if (!uris.length) throw new Error('В Liked Songs нет доступных треков.');
      const uriSet = new Set(uris);
      await apiPlay({ uris }, uris[0]);
      await verifyPlayback(
        (state) => Boolean(state?.is_playing && uriSet.has(state.item?.uri)),
        'любимые треки',
      );
      markRecent(uris[0]);
    },
  };
}

async function playLocalTrack(track) {
  if (!track?._localPath) {
    throw new Error(`Не найден локальный файл для «${track?.name || 'трека'}».`);
  }
  // Spotify Web API rejects spotify:local URIs as a bare track list and the
  // desktop protocol ignores them. Local tracks are playable through a real
  // playlist context (handled in playTrack via _playlistUri/_playlistPosition)
  // or manually inside Spotify; report that honestly instead of pretending.
  throw new Error(
    `«${trackArtists(track)} — ${track.name}» найден в Local Files, но это локальный файл вне плейлиста Spotify: Web API не запускает такие файлы напрямую. Сообщи это пользователю; повторные вызовы поиска/плейлистов не помогут. Добавь трек в обычный плейлист Spotify или включи его вручную в приложении.`,
  );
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

  const library = await loadLibrary().catch(() => ({
    tracks: [],
    playlistTracks: [],
  }));
  const libraryMatches = rankTracksForIntent(intent, [
    ...(library.tracks || []),
    ...(library.playlistTracks || []),
  ]).slice(0, limit);
  const lines = [];
  const seenUris = new Set();
  for (const item of libraryMatches) {
    const track = item.track;
    if (seenUris.has(track.uri)) continue;
    seenUris.add(track.uri);
    const source = track._playlistName
      ? ` · плейлист «${track._playlistName}»`
      : track._local
        ? ' · локальный файл'
        : ' · библиотека';
    lines.push(
      `${lines.length + 1}. ${trackArtists(track)} — ${track.name} [${fmtMs(
        track.duration_ms,
      )}] (${track.uri})${source}`,
    );
  }
  for (const item of rankedTracks) {
    if (seenUris.has(item.track.uri)) continue;
    seenUris.add(item.track.uri);
    lines.push(
      `${lines.length + 1}. ${trackArtists(item.track)} — ${item.track.name} [${fmtMs(
        item.track.duration_ms,
      )}] (${item.track.uri})`,
    );
    if (lines.length >= limit) break;
  }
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
  const fromLibrary =
    resolution.source === 'library'
      ? item._playlistName
        ? ` (из плейлиста «${item._playlistName}»)`
        : item._local
          ? ' (локальный файл)'
          : ' (из вашей библиотеки)'
      : '';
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
  try {
    const library = await loadLibrary();
    const playlistTracks = library.playlistTracks || [];
    if (library.playlists?.length) {
      const localCounts = new Map();
      for (const track of playlistTracks) {
        if (track?.is_local && track._playlistId) {
          localCounts.set(track._playlistId, (localCounts.get(track._playlistId) || 0) + 1);
        }
      }
      const lines = library.playlists.map((playlist, index) => {
        const total = playlist.tracks?.total ?? playlist.items?.total ?? 0;
        const local = localCounts.get(playlist.id) || 0;
        const owner = playlist.owner?.display_name
          ? ` — ${playlist.owner.display_name}`
          : '';
        const localPart = local > 0 ? `, локальных: ${local}` : '';
        const privatePart = playlist.public === false ? ' · приватный' : '';
        return `${index + 1}. ${playlist.name}${owner} [${total} треков${localPart}]${privatePart} (${playlist.uri})`;
      });
      return {
        text: `Плейлисты пользователя:\n${lines.join('\n')}`,
        isError: false,
      };
    }
  } catch (error) {
    if (process.env.SPOTIFY_MCP_DEBUG) {
      console.error(`[spotify-mcp] playlists tool: ${error.message}`);
    }
  }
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
    const known = await (deps.playlists
      ? deps.playlists()
      : deps.library().then((library) => library?.playlists || [])
    )
      .then((items) => (items || []).map((item) => item?.name).filter(Boolean).slice(0, 12))
      .catch(() => []);
    const suffix = known.length ? ` Доступные плейлисты: ${known.join(', ')}.` : '';
    return { text: `Не нашёл плейлист «${name}» в Spotify.${suffix}`, isError: true };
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
  let entries = [];
  if (item._localFiles || id === '__local_files__') {
    const local = loadLocalFilesBnk();
    entries = local.map((track, position) => ({ entry: { track }, position }));
  } else if (id) {
    try {
      const market = await resolveUserMarket().catch(() => 'US');
      entries = await fetchPlaylistEntries(id, market);
    } catch {}
  }
  const trackIntent = buildIntent({ query: trackQuery });
  const scored = entries
    .map(({ entry, position }) => {
      const raw = entry?.track || entry?.item || entry;
      const track = normalizeTrack(raw, {
        _playlistId: item.id,
        _playlistName: item.name || '',
        _playlistUri: item.uri,
        _playlistPosition: position,
      });
      if (!track || !isPlayableTrackUri(track.uri)) return null;
      const evaluation = evaluateTrack(trackIntent, track, position);
      return {
        track,
        index: position,
        titleScore: evaluation.titleScore,
        artistOk: evaluation.artistOk,
        titleOk: evaluation.titleOk,
        isLocal: Boolean(track.is_local),
      };
    })
    .filter(
      (entry) =>
        entry &&
        entry.track?.uri &&
        (entry.titleOk || (entry.track._local && entry.titleScore >= 0.5)) &&
        (!trackIntent.artist || entry.artistOk),
    )
    .sort(
      (a, b) =>
        Number(b.titleOk) - Number(a.titleOk) ||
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
  if (item._localFiles || chosen.track._localPath) {
    await deps.playTrack(chosen.track);
  } else {
    await apiPlay(
      { context_uri: item.uri, offset: { position: chosen.index } },
      chosen.track.uri || item.uri,
    );
    await verifyPlayback(
      playlistMatcher(item, chosen.track),
      `${chosen.track.name} (плейлист «${item.name}»)`,
    );
    markRecent(chosen.track.uri);
  }
  const localLabel = chosen.isLocal ? ' (локальный файл)' : '';
  return {
    text: `Включён трек «${chosen.track.name}» из плейлиста «${item.name}»${localLabel}.`,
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
    description:
      'Показать плейлисты пользователя в Spotify (автоматически подтягивает профиль, включая приватные и локальные файлы).',
    inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  },
  {
    name: 'playlist',
    description:
      'Включить плейлист Spotify по названию или конкретный трек из него (укажи track). ' +
      'Понимает личные плейлисты и локальные файлы (распознаёт метаданные из spotify:local URI). ' +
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
  // Auto-discover the user's playlists/local files as soon as MCP starts.
  void loadLibrary().catch(() => {});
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

  const negatedPlaylist = buildIntent({
    query: 'Несуществующий Трек',
    user_query: 'Включи трек «Несуществующий Трек». Не включай случайный плейлист.',
  });
  assert(
    !negatedPlaylist.explicitPlaylist,
    'negated playlist must not switch the resolver to playlist mode',
  );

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

  // 8b. Unmatched query must not fall back to an unrelated popular playlist.
  const noMatchDeps = makeFakeDeps({
    tracks: [],
    artists: [],
    albums: [],
    playlists: [
      {
        uri: 'spotify:playlist:unrelated',
        name: '0000238239',
        followers: { total: 999999 },
        popularity: 99,
      },
    ],
  });
  const noMatchPick = await resolveMusicIntent(
    { query: 'ыыыыыыыы несуществующий 987654321' },
    noMatchDeps,
  );
  assert(noMatchPick.kind === 'none', 'unmatched query returns none instead of random playlist');
  assert(
    !noMatchDeps.calls.some((call) => call.play === 'playlist'),
    'unmatched query does not start playback',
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

  // 9b. A slightly garbled personal playlist name still resolves within the
  //     user's own library, never by picking a random global playlist.
  const loosePlaylistDeps = makeFakeDeps({
    library: {
      tracks: [],
      likedTracks: [],
      albums: [],
      playlists: [{ uri: 'spotify:playlist:local', name: 'Sample Mix' }],
    },
  });
  const loosePlaylistPick = await resolveMusicIntent(
    { query: 'Включи плейлист «Sample Max»' },
    loosePlaylistDeps,
  );
  assert(loosePlaylistPick.kind === 'playlist', 'loose library playlist kind');
  assert(
    loosePlaylistPick.item.uri === 'spotify:playlist:local',
    'garbled library playlist name resolves to the closest personal playlist',
  );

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
  // 12. Local-file URIs are decoded and participate in the library priority.
  const localUri = 'spotify:local:Demo%20Artist:Demo%20Album:Sample%20Track:123000';
  const parsedLocal = parseLocalUri(localUri);
  assert(parsedLocal.artist === 'Demo Artist', 'local uri artist');
  assert(parsedLocal.album === 'Demo Album', 'local uri album');
  assert(parsedLocal.title === 'Sample Track', 'local uri title');
  assert(parsedLocal.duration === 123000, 'local uri duration');
  const normalizedLocal = normalizeTrack(
    { uri: localUri, is_local: true, name: '', artists: [] },
    {
      _playlistName: 'Local Files',
      _playlistUri: 'spotify:playlist:local',
      _playlistPosition: 2,
    },
  );
  assert(normalizedLocal?.name === 'Sample Track', 'local normalize title');
  assert(trackArtists(normalizedLocal) === 'Demo Artist', 'local normalize artist');
  assert(normalizedLocal.is_local === true, 'local normalize flag');

  const localLibraryDeps = makeFakeDeps({
    tracks: [
      {
        uri: 'spotify:track:global-local-title',
        name: 'Sample Track',
        artists: [{ name: 'Demo Artist' }],
        popularity: 90,
      },
    ],
    library: {
      tracks: [],
      likedTracks: [],
      albums: [],
      playlists: [],
      playlistTracks: [normalizedLocal],
    },
  });
  const localPick = await resolveMusicIntent({ query: 'Sample Track' }, localLibraryDeps);
  assert(localPick.kind === 'track', 'local library pick kind');
  assert(localPick.source === 'library', 'local library priority source');
  assert(localPick.item.uri === localUri, 'local playlist track wins over catalog');
  assert(localPick.item._playlistUri === 'spotify:playlist:local', 'local playlist context kept');

  // Matchers verify real playback rather than trusting the API call blindly.
  assert(
    trackMatcher({ uri: 'spotify:track:x', name: 'X' })({
      is_playing: true,
      item: { uri: 'spotify:track:x', name: 'X' },
    }),
    'track matcher positive',
  );
  assert(
    !trackMatcher({ uri: 'spotify:track:x', name: 'X' })({
      is_playing: true,
      item: { uri: 'spotify:track:y', name: 'Y' },
    }),
    'track matcher negative',
  );
  assert(
    playlistMatcher(
      { uri: 'spotify:playlist:p' },
      { uri: 'spotify:track:x', name: 'X' },
    )({
      is_playing: true,
      context: { uri: 'spotify:playlist:p' },
      item: { uri: 'spotify:track:x', name: 'X' },
    }),
    'playlist matcher positive',
  );

  // 13. Spotify Desktop local-files.bnk heuristic parser.
  const bnk = Buffer.from(
    'SPCO\0\0Sample Title\0\0Demo Artist\0\0Demo Album\0\0C:\\Music\\Demo Artist - Sample Title.mp3\0\0xx',
    'utf8',
  );
  const parsedBnk = parseLocalFilesFromBnkBuffer(bnk);
  assert(parsedBnk.length === 1, 'local-files.bnk entry count');
  assert(parsedBnk[0].title === 'Sample Title', 'local-files.bnk title');
  assert(parsedBnk[0].artist === 'Demo Artist', 'local-files.bnk artist');
  assert(parsedBnk[0].album === 'Demo Album', 'local-files.bnk album');
  assert(
    parsedBnk[0].path === 'C:\\Music\\Demo Artist - Sample Title.mp3',
    'local-files.bnk path',
  );

  // 14. Local metadata may differ from filename tags; filename aliases still
  //     resolve generic queries.
  const aliasLocal = normalizeTrack(
    {
      uri: 'spotify:local:Demo+Artist::Wrong+Tag:0',
      name: 'Wrong Tag',
      artists: [{ name: 'Demo Artist' }],
      is_local: true,
    },
    {
      _localPath: 'C:\\Music\\Demo Artist - Sample Title.mp3',
      _localFileTitle: 'Sample Title',
      _localFileArtist: 'Demo Artist',
    },
  );
  const aliasPick = rankTracksForIntent(
    buildIntent({ query: 'Sample Title Demo Artist' }),
    [aliasLocal],
  )[0];
  assert(aliasPick?.track?.uri === aliasLocal.uri, 'local filename alias matching');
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

export {
  buildIntent,
  defaultDeps,
  evaluateTrack,
  loadLibrary,
  loadLocalFilesBnk,
  parseLocalFilesFromBnkBuffer,
  parseMusicIntent,
  rankTracksForIntent,
  resolveMusicIntent,
};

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
