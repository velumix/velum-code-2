'use strict';
/**
 * VelumCode 2.0 — Scoped Node.js VS Code Extension Host Sidecar.
 *
 * Speaks line-delimited JSON-RPC 2.0 over stdin/stdout with `app/src/ext_host.rs`.
 * Intercepts `require('vscode')` so headless VS Code `.vsix` extensions — including
 * `Google.colab` (`googlecolab/colab-vscode`) — activate natively alongside the
 * built-in `ms-toolsai.jupyter` JupyterServerCollection shim.
 */
const fs = require('fs');
const path = require('path');
const Module = require('module');
const readline = require('readline');
const crypto = require('crypto');

const args = process.argv.slice(2);
function argValue(flag, fallback) {
  const ix = args.indexOf(flag);
  return ix >= 0 && ix + 1 < args.length ? args[ix + 1] : fallback;
}

const STATE_DIR = argValue('--state-dir', path.join(require('os').tmpdir(), 'velum-ext-host'));
const WORKSPACE_DIR = argValue('--workspace', process.cwd());
fs.mkdirSync(STATE_DIR, { recursive: true });

// Keep stdout strictly reserved for JSON-RPC frames.
const realStdoutWrite = process.stdout.write.bind(process.stdout);
function sendRaw(obj) {
  try {
    realStdoutWrite(JSON.stringify(obj) + '\n');
  } catch (_) {}
}

function sendNotify(method, params) {
  sendRaw({ jsonrpc: '2.0', method, params });
}

function logHost(level, channel, message) {
  sendNotify('host/log', { level, channel, message: String(message) });
}

console.log = (...a) => logHost('info', 'ext-host', a.map(String).join(' '));
console.info = (...a) => logHost('info', 'ext-host', a.map(String).join(' '));
console.warn = (...a) => logHost('warn', 'ext-host', a.map(String).join(' '));
console.error = (...a) => logHost('error', 'ext-host', a.map(String).join(' '));

let nextHostReqId = 1;
const pendingHostReqs = new Map();

function callHost(method, params) {
  return new Promise((resolve, reject) => {
    const id = nextHostReqId++;
    pendingHostReqs.set(id, { resolve, reject });
    sendRaw({ jsonrpc: '2.0', id, method, params });
  });
}

// ---------------------------------------------------------------------------
// Core VS Code primitives
// ---------------------------------------------------------------------------

class Disposable {
  constructor(callOnDispose) {
    this._fn = typeof callOnDispose === 'function' ? callOnDispose : () => {};
    this._disposed = false;
  }
  dispose() {
    if (!this._disposed) {
      this._disposed = true;
      try {
        this._fn();
      } catch (_) {}
    }
  }
  static from(...items) {
    return new Disposable(() => {
      for (const item of items) {
        if (item && typeof item.dispose === 'function') item.dispose();
      }
    });
  }
}

class EventEmitter {
  constructor() {
    this._listeners = new Set();
    this.event = (listener, thisArgs, disposables) => {
      const bound = thisArgs ? listener.bind(thisArgs) : listener;
      this._listeners.add(bound);
      const disp = new Disposable(() => this._listeners.delete(bound));
      if (Array.isArray(disposables)) disposables.push(disp);
      return disp;
    };
  }
  fire(data) {
    for (const fn of Array.from(this._listeners)) {
      try {
        fn(data);
      } catch (err) {
        logHost('error', 'event', err && err.stack ? err.stack : String(err));
      }
    }
  }
  dispose() {
    this._listeners.clear();
  }
}

class CancellationError extends Error {
  constructor() {
    super('Canceled');
    this.name = 'CancellationError';
  }
}

class CancellationTokenSource {
  constructor() {
    this._emitter = new EventEmitter();
    this._cancelled = false;
    this.token = {
      get isCancellationRequested() {
        return this._src._cancelled;
      },
      _src: this,
      onCancellationRequested: this._emitter.event,
    };
  }
  cancel() {
    if (!this._cancelled) {
      this._cancelled = true;
      this._emitter.fire();
    }
  }
  dispose() {
    this._emitter.dispose();
  }
}

class Uri {
  constructor(scheme, authority, p, query, fragment) {
    this.scheme = scheme || 'file';
    this.authority = authority || '';
    this.path = p || '';
    this.query = query || '';
    this.fragment = fragment || '';
  }
  get fsPath() {
    if (this.scheme !== 'file') return this.path;
    let p = this.path;
    if (process.platform === 'win32' && /^\/[A-Za-z]:/.test(p)) {
      p = p.slice(1);
    }
    return process.platform === 'win32' ? p.replace(/\//g, '\\') : p;
  }
  with(change) {
    return new Uri(
      change.scheme !== undefined ? change.scheme : this.scheme,
      change.authority !== undefined ? change.authority : this.authority,
      change.path !== undefined ? change.path : this.path,
      change.query !== undefined ? change.query : this.query,
      change.fragment !== undefined ? change.fragment : this.fragment
    );
  }
  toString(skipEncoding) {
    let out = `${this.scheme}:`;
    if (this.authority || this.scheme === 'file' || this.scheme === 'http' || this.scheme === 'https') {
      out += `//${this.authority}`;
    }
    let p = this.path || '';
    if (!skipEncoding && this.scheme === 'file') {
      p = p.replace(/ /g, '%20');
    }
    out += p;
    if (this.query) out += `?${this.query}`;
    if (this.fragment) out += `#${this.fragment}`;
    return out;
  }
  toJSON() {
    return {
      scheme: this.scheme,
      authority: this.authority,
      path: this.path,
      query: this.query,
      fragment: this.fragment,
      external: this.toString(),
    };
  }
  static file(fsPath) {
    let normalized = String(fsPath || '').replace(/\\/g, '/');
    if (!normalized.startsWith('/')) normalized = '/' + normalized;
    return new Uri('file', '', normalized, '', '');
  }
  static parse(value) {
    const raw = String(value || '');
    try {
      const u = new URL(raw);
      return new Uri(
        u.protocol.replace(/:$/, ''),
        u.host || '',
        decodeURIComponent(u.pathname || ''),
        u.search ? u.search.slice(1) : '',
        u.hash ? u.hash.slice(1) : ''
      );
    } catch (_) {
      const m = /^([a-zA-Z][a-zA-Z0-9+.-]*):(.*)$/.exec(raw);
      if (m) return new Uri(m[1], '', m[2], '', '');
      return Uri.file(raw);
    }
  }
  static from(components) {
    return new Uri(
      components.scheme,
      components.authority,
      components.path,
      components.query,
      components.fragment
    );
  }
  static joinPath(base, ...segments) {
    const joined = path.posix.join(base.path || '/', ...segments.map((s) => String(s).replace(/\\/g, '/')));
    return base.with({ path: joined });
  }
}

class ThemeIcon {
  constructor(id, color) {
    this.id = id;
    this.color = color;
  }
}
ThemeIcon.File = new ThemeIcon('file');
ThemeIcon.Folder = new ThemeIcon('folder');

class ThemeColor {
  constructor(id) {
    this.id = id;
  }
}

class MarkdownString {
  constructor(value = '', supportThemeIcons = false) {
    this.value = value;
    this.isTrusted = false;
    this.supportThemeIcons = supportThemeIcons;
  }
  appendText(v) {
    this.value += String(v);
    return this;
  }
  appendMarkdown(v) {
    this.value += String(v);
    return this;
  }
  appendCodeblock(v, lang = '') {
    this.value += `\n\`\`\`${lang}\n${v}\n\`\`\`\n`;
    return this;
  }
}

class Position {
  constructor(line, character) {
    this.line = line;
    this.character = character;
  }
}

class Range {
  constructor(start, end, endLine, endChar) {
    if (typeof start === 'number') {
      this.start = new Position(start, end);
      this.end = new Position(endLine, endChar);
    } else {
      this.start = start;
      this.end = end;
    }
  }
}

class Selection extends Range {
  constructor(anchor, active, activeLine, activeChar) {
    super(anchor, active, activeLine, activeChar);
    this.anchor = this.start;
    this.active = this.end;
  }
}

class Location {
  constructor(uri, rangeOrPos) {
    this.uri = uri;
    this.range = rangeOrPos instanceof Range ? rangeOrPos : new Range(rangeOrPos, rangeOrPos);
  }
}

class RelativePattern {
  constructor(base, pattern) {
    this.base = base;
    this.pattern = pattern;
  }
}

class TreeItem {
  constructor(label, collapsibleState = 0) {
    this.label = label;
    this.collapsibleState = collapsibleState;
  }
}

class FileSystemError extends Error {
  constructor(msg, code) {
    super(msg || code || 'FileSystemError');
    this.code = code || 'Unknown';
  }
  static FileNotFound(uri) {
    return new FileSystemError(`File not found: ${uri}`, 'FileNotFound');
  }
  static FileExists(uri) {
    return new FileSystemError(`File exists: ${uri}`, 'FileExists');
  }
  static FileNotADirectory(uri) {
    return new FileSystemError(`Not a directory: ${uri}`, 'FileNotADirectory');
  }
  static FileIsADirectory(uri) {
    return new FileSystemError(`Is a directory: ${uri}`, 'FileIsADirectory');
  }
  static NoPermissions(uri) {
    return new FileSystemError(`No permissions: ${uri}`, 'NoPermissions');
  }
  static Unavailable(msg) {
    return new FileSystemError(msg, 'Unavailable');
  }
}

const QuickPickItemKind = { Separator: -1, Default: 0 };
const StatusBarAlignment = { Left: 1, Right: 2 };
const ExtensionMode = { Production: 1, Development: 2, Test: 3 };
const UIKind = { Desktop: 1, Web: 2 };
const ProgressLocation = { SourceControl: 1, Window: 10, Notification: 15 };
const ViewColumn = { Active: -1, Beside: -2, One: 1, Two: 2, Three: 3 };
const TreeItemCollapsibleState = { None: 0, Collapsed: 1, Expanded: 2 };
const FileType = { Unknown: 0, File: 1, Directory: 2, SymbolicLink: 64 };
const FileChangeType = { Changed: 1, Created: 2, Deleted: 3 };
const ConfigurationTarget = { Global: 1, Workspace: 2, WorkspaceFolder: 3 };
const DiagnosticSeverity = { Error: 0, Warning: 1, Information: 2, Hint: 3 };
const QuickInputButtons = { Back: { iconPath: new ThemeIcon('arrow-left'), tooltip: 'Back' } };

// ---------------------------------------------------------------------------
// Persistent extension state & secrets
// ---------------------------------------------------------------------------

function safeSlug(id) {
  return String(id || 'ext').replace(/[^a-zA-Z0-9._-]/g, '_');
}

class PersistentStore {
  constructor(filePath) {
    this.filePath = filePath;
    this.data = {};
    try {
      if (fs.existsSync(filePath)) {
        this.data = JSON.parse(fs.readFileSync(filePath, 'utf8')) || {};
      }
    } catch (_) {
      this.data = {};
    }
  }
  _save(mode) {
    try {
      fs.mkdirSync(path.dirname(this.filePath), { recursive: true });
      const opts = mode ? { encoding: 'utf8', mode } : 'utf8';
      fs.writeFileSync(this.filePath, JSON.stringify(this.data, null, 2), opts);
    } catch (_) {}
  }
  keys() {
    return Object.keys(this.data);
  }
  get(key, defaultValue) {
    return Object.prototype.hasOwnProperty.call(this.data, key) ? this.data[key] : defaultValue;
  }
  async update(key, value, mode) {
    if (value === undefined) {
      delete this.data[key];
    } else {
      this.data[key] = value;
    }
    this._save(mode);
  }
  setKeysForSync() {}
}

let cachedFallbackKey = null;
function getFallbackSecretKey() {
  if (cachedFallbackKey) return cachedFallbackKey;
  const keyFile = path.join(STATE_DIR, '.secret.key');
  try {
    if (fs.existsSync(keyFile)) {
      const buf = fs.readFileSync(keyFile);
      if (buf.length === 32) {
        cachedFallbackKey = buf;
        return cachedFallbackKey;
      }
    }
  } catch (_) {}
  const key = crypto.randomBytes(32);
  try {
    fs.mkdirSync(STATE_DIR, { recursive: true });
    fs.writeFileSync(keyFile, key, { mode: 0o600 });
  } catch (_) {}
  cachedFallbackKey = key;
  return cachedFallbackKey;
}

function aesEncryptSecret(plaintext) {
  const key = getFallbackSecretKey();
  const iv = crypto.randomBytes(12);
  const cipher = crypto.createCipheriv('aes-256-gcm', key, iv);
  const enc = Buffer.concat([cipher.update(String(plaintext), 'utf8'), cipher.final()]);
  const tag = cipher.getAuthTag();
  return {
    __enc: 'aes-256-gcm',
    iv: iv.toString('hex'),
    tag: tag.toString('hex'),
    v: enc.toString('hex'),
  };
}

function aesDecryptSecret(entry) {
  const key = getFallbackSecretKey();
  const iv = Buffer.from(entry.iv, 'hex');
  const tag = Buffer.from(entry.tag, 'hex');
  const data = Buffer.from(entry.v, 'hex');
  const decipher = crypto.createDecipheriv('aes-256-gcm', key, iv);
  decipher.setAuthTag(tag);
  return Buffer.concat([decipher.update(data), decipher.final()]).toString('utf8');
}

class SecretStore {
  constructor(filePath) {
    this._store = new PersistentStore(filePath);
    this._emitter = new EventEmitter();
    this.onDidChange = this._emitter.event;
  }
  async _encrypt(plaintext) {
    try {
      const res = await callHost('host/protectSecret', { plaintext: String(plaintext) });
      if (res && typeof res.ciphertext === 'string') {
        return { __enc: 'dpapi', v: res.ciphertext };
      }
    } catch (_) {}
    return aesEncryptSecret(plaintext);
  }
  async get(key) {
    const raw = this._store.get(key, undefined);
    if (raw === undefined) return undefined;
    if (typeof raw === 'string') {
      // Transparently migrate legacy plaintext secrets to encrypted storage.
      try {
        const encrypted = await this._encrypt(raw);
        await this._store.update(key, encrypted, 0o600);
      } catch (_) {}
      return raw;
    }
    if (raw && typeof raw === 'object') {
      if (raw.__enc === 'dpapi' && typeof raw.v === 'string') {
        try {
          const res = await callHost('host/unprotectSecret', { ciphertext: raw.v });
          return res && typeof res.plaintext === 'string' ? res.plaintext : undefined;
        } catch (_) {
          return undefined;
        }
      }
      if (raw.__enc === 'aes-256-gcm' && typeof raw.v === 'string') {
        try {
          return aesDecryptSecret(raw);
        } catch (_) {
          return undefined;
        }
      }
    }
    return undefined;
  }
  async store(key, value) {
    const encrypted = await this._encrypt(String(value));
    await this._store.update(key, encrypted, 0o600);
    this._emitter.fire({ key });
  }
  async delete(key) {
    await this._store.update(key, undefined, 0o600);
    this._emitter.fire({ key });
  }
}

// ---------------------------------------------------------------------------
// Registries: commands, auth providers, status bar, URI handlers, Jupyter
// ---------------------------------------------------------------------------

const registeredCommands = new Map();
const contextKeys = new Map();
const authProviders = new Map();
const authSessionsEmitter = new EventEmitter();
const configChangeEmitter = new EventEmitter();
const uriHandlers = new Set();
const webviewPanels = new Map();
let webviewPanelSeq = 0;
const fsProviders = new Map();
const configDefaults = new Map();
const userConfigStore = new PersistentStore(path.join(STATE_DIR, 'settings.json'));
const loadedExtensions = new Map();
const statusBarItems = new Map();
let nextStatusId = 1;

// Built-in `ms-toolsai.jupyter` server collections & active kernel sessions.
const jupyterCollections = new Map();
const activeKernels = new Map(); // key `${collectionId}::${serverId}` -> { kernelId, server, ws }
const busyExecCounts = new Map(); // key `${collectionId}::${serverId}` -> active foreground execution count
const backgroundJobs = new Map(); // jobId -> { status, stdout, stderr, results, images, error, execution_count, startedAt, finishedAt, ok, timed_out, kernelId }
let nextJobSeq = 1;

function markExecStart(collectionId, serverId) {
  const key = `${collectionId}::${serverId}`;
  busyExecCounts.set(key, (busyExecCounts.get(key) || 0) + 1);
}

function markExecEnd(collectionId, serverId) {
  const key = `${collectionId}::${serverId}`;
  const next = (busyExecCounts.get(key) || 0) - 1;
  if (next <= 0) busyExecCounts.delete(key);
  else busyExecCounts.set(key, next);
}

function evictServerCache({ collectionId, serverId } = {}) {
  if (!serverId) {
    activeKernels.clear();
    busyExecCounts.clear();
    return { evicted: 'all' };
  }
  const exactKey = collectionId ? `${collectionId}::${serverId}` : null;
  let removed = 0;
  for (const key of Array.from(activeKernels.keys())) {
    if (key === exactKey || key.endsWith(`::${serverId}`)) {
      activeKernels.delete(key);
      busyExecCounts.delete(key);
      removed += 1;
    }
  }
  return { evicted: removed };
}

async function pruneStaleKernels() {
  try {
    const listing = await listJupyterServersAndCommands();
    const liveKeys = new Set(listing.servers.map((s) => `${s.collectionId}::${s.id}`));
    for (const key of Array.from(activeKernels.keys())) {
      if (!liveKeys.has(key)) {
        activeKernels.delete(key);
        busyExecCounts.delete(key);
      }
    }
  } catch (_) {}
}

// Scoped auto-pick queue for non-interactive MCP invocations (e.g. colab_connect / colab_remove_server).
let activeAutoPick = null;
let autoPickChain = Promise.resolve();
let lastAutoPickError = null;

function pickEntryForPrompt(kindWanted, title) {
  if (!activeAutoPick || activeAutoPick.length === 0) return -1;
  const titleLow = String(title || '').trim().toLowerCase();
  // 1. Prefer an entry with a matching `titleMatch` (handles optional wizard steps cleanly).
  if (titleLow) {
    for (let i = 0; i < activeAutoPick.length; i++) {
      const entry = activeAutoPick[i];
      if (!entry || typeof entry !== 'object') continue;
      const kind = entry.kind || 'any';
      if (kind !== 'any' && kind !== kindWanted) continue;
      if (typeof entry.titleMatch === 'string' && entry.titleMatch.trim()) {
        if (titleLow.includes(entry.titleMatch.trim().toLowerCase())) {
          return i;
        }
      }
    }
  }
  // 2. Fallback to the first untitled entry matching the prompt kind.
  for (let i = 0; i < activeAutoPick.length; i++) {
    const entry = activeAutoPick[i];
    if (typeof entry === 'string') return i;
    if (!entry || typeof entry !== 'object') continue;
    const kind = entry.kind || 'any';
    if (kind !== 'any' && kind !== kindWanted) continue;
    if (!entry.titleMatch) return i;
  }
  return -1;
}

function consumeAutoPickQuickPick(normalized, title) {
  const idx = pickEntryForPrompt('quickPick', title);
  if (idx < 0) return null;
  const selectable = normalized.filter((it) => !it.separator);
  if (selectable.length === 0) return null;
  const next = activeAutoPick[idx];
  const hint = typeof next === 'string' ? next : (next && typeof next.match === 'string' ? next.match : '');
  const fallbackFirst = Boolean(typeof next === 'object' && next && next.fallbackFirst);
  const failOnNoMatch = Boolean(typeof next === 'object' && next && next.failOnNoMatch);
  const q = hint.trim().toLowerCase();
  if (!q) {
    activeAutoPick.splice(idx, 1);
    return { index: selectable[0].index };
  }
  const exact = selectable.find((it) => it.label.toLowerCase() === q);
  if (exact) {
    activeAutoPick.splice(idx, 1);
    return { index: exact.index };
  }
  const partial = selectable.find((it) =>
    it.label.toLowerCase().includes(q)
    || it.description.toLowerCase().includes(q)
    || it.detail.toLowerCase().includes(q)
  );
  if (partial) {
    activeAutoPick.splice(idx, 1);
    return { index: partial.index };
  }
  if (fallbackFirst) {
    activeAutoPick.splice(idx, 1);
    return { index: selectable[0].index };
  }
  if (failOnNoMatch) {
    activeAutoPick.splice(idx, 1);
    const available = selectable.map((it) => it.label).join(', ');
    lastAutoPickError = `Requested option '${hint}' not found for '${title || 'QuickPick'}'. Available: ${available}`;
    return { cancelled: true };
  }
  return null;
}

function consumeAutoPickInputBox(options) {
  const idx = pickEntryForPrompt('inputBox', options && options.title);
  if (idx < 0) return null;
  const next = activeAutoPick[idx];
  activeAutoPick.splice(idx, 1);
  const val = typeof next === 'string' ? next : (next && typeof next.value === 'string' ? next.value : '');
  return { cancelled: false, value: val || (options && options.value) || '' };
}

async function withAutoPick(picks, fn) {
  if (!Array.isArray(picks) || picks.length === 0) {
    return await fn();
  }
  const run = autoPickChain.then(async () => {
    const prev = activeAutoPick;
    const prevErr = lastAutoPickError;
    activeAutoPick = picks.slice();
    lastAutoPickError = null;
    try {
      const res = await fn();
      if (lastAutoPickError && !res) {
        throw new Error(lastAutoPickError);
      }
      return res;
    } finally {
      activeAutoPick = prev;
      lastAutoPickError = prevErr;
    }
  });
  autoPickChain = run.catch(() => {});
  return await run;
}

function getStatusBarSnapshot() {
  const items = [];
  for (const item of statusBarItems.values()) {
    if (item._visible && item.text) {
      items.push({
        id: item.id,
        text: String(item.text).replace(/\$\([^)]+\)\s*/g, '').trim(),
        tooltip: typeof item.tooltip === 'string'
          ? item.tooltip
          : item.tooltip && item.tooltip.value
          ? String(item.tooltip.value)
          : '',
        command: typeof item.command === 'string'
          ? item.command
          : item.command && item.command.command
          ? item.command.command
          : null,
      });
    }
  }
  return items;
}

function emitStatusBarSnapshot() {
  sendNotify('ui/statusBarUpdate', { items: getStatusBarSnapshot() });
}

function createStatusBarItem(idOrAlignment, alignment, priority) {
  const id = typeof idOrAlignment === 'string' ? idOrAlignment : `velum-sb-${nextStatusId++}`;
  const item = {
    id,
    alignment: typeof idOrAlignment === 'number' ? idOrAlignment : (alignment || StatusBarAlignment.Left),
    priority: priority || 0,
    name: id,
    _text: '',
    _tooltip: '',
    _command: undefined,
    _visible: false,
    get text() { return this._text; },
    set text(v) { this._text = v; if (this._visible) emitStatusBarSnapshot(); },
    get tooltip() { return this._tooltip; },
    set tooltip(v) { this._tooltip = v; if (this._visible) emitStatusBarSnapshot(); },
    get command() { return this._command; },
    set command(v) { this._command = v; if (this._visible) emitStatusBarSnapshot(); },
    color: undefined,
    backgroundColor: undefined,
    accessibilityInformation: undefined,
    show() { this._visible = true; emitStatusBarSnapshot(); },
    hide() { this._visible = false; emitStatusBarSnapshot(); },
    dispose() { this._visible = false; statusBarItems.delete(id); emitStatusBarSnapshot(); },
  };
  statusBarItems.set(id, item);
  return item;
}

function normalizeQuickPickItems(rawItems) {
  const list = Array.isArray(rawItems) ? rawItems : [];
  return list.map((it, idx) => {
    if (typeof it === 'string') {
      return { index: idx, label: it, description: '', detail: '', separator: false };
    }
    return {
      index: idx,
      label: String(it.label || '').replace(/\$\([^)]+\)\s*/g, '').trim() || String(it.label || ''),
      description: String(it.description || '').replace(/\$\([^)]+\)\s*/g, '').trim(),
      detail: String(it.detail || '').replace(/\$\([^)]+\)\s*/g, '').trim(),
      separator: it.kind === QuickPickItemKind.Separator,
    };
  });
}

async function showQuickPickImpl(itemsOrPromise, options = {}) {
  const rawItems = await Promise.resolve(itemsOrPromise);
  const normalized = normalizeQuickPickItems(rawItems);
  const auto = !options.canPickMany ? consumeAutoPickQuickPick(normalized, options.title || '') : null;
  const res = auto || await callHost('ui/quickPick', {
    title: options.title || '',
    placeholder: options.placeHolder || options.placeholder || '',
    canPickMany: Boolean(options.canPickMany),
    items: normalized,
  });
  if (!res || res.cancelled) return undefined;
  if (options.canPickMany) {
    const indices = Array.isArray(res.indices) ? res.indices : [];
    return indices.map((i) => rawItems[i]).filter((x) => x !== undefined);
  }
  return typeof res.index === 'number' ? rawItems[res.index] : undefined;
}

function createQuickPickImpl() {
  const onDidChangeValue = new EventEmitter();
  const onDidChangeSelection = new EventEmitter();
  const onDidAccept = new EventEmitter();
  const onDidHide = new EventEmitter();
  const onDidTriggerButton = new EventEmitter();
  const onDidTriggerItemButton = new EventEmitter();
  const onDidChangeActive = new EventEmitter();

  const qp = {
    title: '',
    step: undefined,
    totalSteps: undefined,
    placeholder: '',
    value: '',
    items: [],
    selectedItems: [],
    activeItems: [],
    buttons: [],
    busy: false,
    enabled: true,
    ignoreFocusOut: false,
    canSelectMany: false,
    matchOnDescription: false,
    matchOnDetail: false,
    onDidChangeValue: onDidChangeValue.event,
    onDidChangeSelection: onDidChangeSelection.event,
    onDidAccept: onDidAccept.event,
    onDidHide: onDidHide.event,
    onDidTriggerButton: onDidTriggerButton.event,
    onDidTriggerItemButton: onDidTriggerItemButton.event,
    onDidChangeActive: onDidChangeActive.event,
    show() {
      const present = async () => {
        // Allow callers (like multi-step quickpicks) that populate items on the
        // next microtask while `busy = true` to finish before showing.
        for (let i = 0; i < 40 && qp.busy && qp.items.length === 0; i++) {
          await new Promise((r) => setTimeout(r, 50));
        }
        const normalized = normalizeQuickPickItems(qp.items);
        const auto = !qp.canSelectMany ? consumeAutoPickQuickPick(normalized, qp.title || '') : null;
        const res = auto || await callHost('ui/quickPick', {
          title: qp.title || '',
          placeholder: qp.placeholder || '',
          canPickMany: Boolean(qp.canSelectMany),
          items: normalized,
        });
        if (!res || res.cancelled) {
          onDidHide.fire();
          return;
        }
        if (qp.canSelectMany && Array.isArray(res.indices)) {
          const picked = res.indices
            .map((i) => qp.items[i])
            .filter((x) => x !== undefined);
          qp.selectedItems = picked;
          qp.activeItems = picked;
          onDidChangeSelection.fire(qp.selectedItems);
          onDidAccept.fire();
        } else if (typeof res.index === 'number' && qp.items[res.index] !== undefined) {
          const picked = qp.items[res.index];
          qp.selectedItems = [picked];
          qp.activeItems = [picked];
          onDidChangeSelection.fire(qp.selectedItems);
          onDidAccept.fire();
        } else {
          onDidHide.fire();
        }
      };
      present().catch((err) => {
        logHost('error', 'quickPick', err && err.stack ? err.stack : String(err));
        onDidHide.fire();
      });
    },
    hide() {
      onDidHide.fire();
    },
    dispose() {
      onDidChangeValue.dispose();
      onDidChangeSelection.dispose();
      onDidAccept.dispose();
      onDidHide.dispose();
      onDidTriggerButton.dispose();
      onDidTriggerItemButton.dispose();
      onDidChangeActive.dispose();
    },
  };
  return qp;
}

async function showInputBoxImpl(options = {}) {
  const auto = consumeAutoPickInputBox(options);
  const res = auto || await callHost('ui/inputBox', {
    title: options.title || '',
    prompt: options.prompt || '',
    placeholder: options.placeHolder || options.placeholder || '',
    value: options.value || '',
    password: Boolean(options.password),
  });
  if (!res || res.cancelled) return undefined;
  return typeof res.value === 'string' ? res.value : undefined;
}

function createInputBoxImpl() {
  const onDidChangeValue = new EventEmitter();
  const onDidAccept = new EventEmitter();
  const onDidHide = new EventEmitter();
  const onDidTriggerButton = new EventEmitter();
  const ib = {
    title: '',
    step: undefined,
    totalSteps: undefined,
    prompt: '',
    placeholder: '',
    value: '',
    password: false,
    buttons: [],
    busy: false,
    enabled: true,
    ignoreFocusOut: false,
    validationMessage: undefined,
    onDidChangeValue: onDidChangeValue.event,
    onDidAccept: onDidAccept.event,
    onDidHide: onDidHide.event,
    onDidTriggerButton: onDidTriggerButton.event,
    show() {
      showInputBoxImpl({
        title: ib.title,
        prompt: ib.prompt,
        placeholder: ib.placeholder,
        value: ib.value,
        password: ib.password,
      }).then((val) => {
        if (val === undefined) {
          onDidHide.fire();
        } else {
          ib.value = val;
          onDidChangeValue.fire(val);
          onDidAccept.fire();
        }
      });
    },
    hide() { onDidHide.fire(); },
    dispose() {
      onDidChangeValue.dispose();
      onDidAccept.dispose();
      onDidHide.dispose();
      onDidTriggerButton.dispose();
    },
  };
  return ib;
}

async function showMessageImpl(level, message, ...rest) {
  let options = {};
  let items = rest;
  if (rest.length > 0 && rest[0] && typeof rest[0] === 'object' && !('title' in rest[0])) {
    options = rest[0];
    items = rest.slice(1);
  }
  const labels = items.map((it) => (typeof it === 'string' ? it : String(it.title || '')));
  const res = await callHost('ui/message', {
    level,
    message: String(message || ''),
    detail: options.detail ? String(options.detail) : '',
    modal: Boolean(options.modal),
    actions: labels,
  });
  if (!res || typeof res.actionIndex !== 'number') return undefined;
  return items[res.actionIndex];
}

// ---------------------------------------------------------------------------
// Built-in `ms-toolsai.jupyter` extension API shim
// ---------------------------------------------------------------------------

const builtInJupyterExports = {
  createJupyterServerCollection(id, label, serverProvider) {
    const entry = {
      id: String(id),
      label: String(label),
      serverProvider,
      commandProvider: undefined,
      documentation: undefined,
      dispose() {
        jupyterCollections.delete(entry.id);
        sendNotify('jupyter/collectionsChanged', {
          collections: Array.from(jupyterCollections.values()).map((c) => ({
            id: c.id,
            label: c.label,
          })),
        });
      },
    };
    jupyterCollections.set(entry.id, entry);
    sendNotify('jupyter/collectionsChanged', {
      collections: Array.from(jupyterCollections.values()).map((c) => ({
        id: c.id,
        label: c.label,
      })),
    });
    return entry;
  },
  openNotebook: async () => undefined,
  kernels: {
    getKernel: async () => undefined,
  },
};

const builtInJupyterExtension = {
  id: 'ms-toolsai.jupyter',
  extensionUri: Uri.file(STATE_DIR),
  extensionPath: STATE_DIR,
  isActive: true,
  packageJSON: {
    name: 'jupyter',
    publisher: 'ms-toolsai',
    version: '2025.9.0',
    displayName: 'Velum Built-in Jupyter Shim',
  },
  exports: builtInJupyterExports,
  async activate() {
    return builtInJupyterExports;
  },
};

// ---------------------------------------------------------------------------
// Synthesized `vscode` API module
// ---------------------------------------------------------------------------

const vscodeApi = {
  version: '1.101.0',
  Disposable,
  EventEmitter,
  CancellationTokenSource,
  CancellationError,
  Uri,
  ThemeIcon,
  ThemeColor,
  MarkdownString,
  Position,
  Range,
  Selection,
  Location,
  RelativePattern,
  TreeItem,
  FileSystemError,
  QuickPickItemKind,
  StatusBarAlignment,
  ExtensionMode,
  UIKind,
  ProgressLocation,
  ViewColumn,
  TreeItemCollapsibleState,
  FileType,
  FileChangeType,
  ConfigurationTarget,
  DiagnosticSeverity,
  QuickInputButtons,
  env: {
    appName: 'VelumCode',
    appRoot: STATE_DIR,
    appHost: 'desktop',
    uriScheme: 'velum',
    language: 'en',
    remoteName: undefined,
    uiKind: UIKind.Desktop,
    machineId: crypto.createHash('sha256').update(STATE_DIR).digest('hex').slice(0, 32),
    sessionId: crypto.randomUUID ? crypto.randomUUID() : String(Date.now()),
    isNewAppInstall: false,
    isTelemetryEnabled: false,
    onDidChangeTelemetryEnabled: new EventEmitter().event,
    async openExternal(target) {
      const url = typeof target === 'string' ? target : target.toString(true);
      await callHost('ui/openExternal', { url });
      return true;
    },
    async asExternalUri(target) {
      return target;
    },
    clipboard: {
      async readText() { return ''; },
      async writeText() {},
    },
  },
  commands: {
    registerCommand(command, callback, thisArg) {
      const bound = thisArg ? callback.bind(thisArg) : callback;
      registeredCommands.set(command, bound);
      sendNotify('ext/commandsChanged', { commands: Array.from(registeredCommands.keys()) });
      return new Disposable(() => {
        registeredCommands.delete(command);
        sendNotify('ext/commandsChanged', { commands: Array.from(registeredCommands.keys()) });
      });
    },
    async executeCommand(command, ...argsList) {
      if (command === 'setContext' && argsList.length >= 2) {
        contextKeys.set(argsList[0], argsList[1]);
        return undefined;
      }
      const fn = registeredCommands.get(command);
      if (fn) return await fn(...argsList);
      return undefined;
    },
    async getCommands() {
      return Array.from(registeredCommands.keys());
    },
  },
  window: {
    activeTextEditor: undefined,
    visibleTextEditors: [],
    activeNotebookEditor: undefined,
    visibleNotebookEditors: [],
    onDidChangeActiveTextEditor: new EventEmitter().event,
    onDidChangeVisibleTextEditors: new EventEmitter().event,
    onDidChangeActiveNotebookEditor: new EventEmitter().event,
    onDidChangeVisibleNotebookEditors: new EventEmitter().event,
    onDidChangeWindowState: new EventEmitter().event,
    state: { focused: true, active: true },
    showQuickPick: showQuickPickImpl,
    createQuickPick: createQuickPickImpl,
    showInputBox: showInputBoxImpl,
    createInputBox: createInputBoxImpl,
    showInformationMessage: (msg, ...rest) => showMessageImpl('info', msg, ...rest),
    showWarningMessage: (msg, ...rest) => showMessageImpl('warn', msg, ...rest),
    showErrorMessage: (msg, ...rest) => showMessageImpl('error', msg, ...rest),
    createStatusBarItem,
    async withProgress(options, task) {
      const title = options && options.title ? String(options.title) : '';
      sendNotify('ui/progress', { title, active: true });
      const cts = new CancellationTokenSource();
      const progress = {
        report(val) {
          if (val && val.message) {
            sendNotify('ui/progress', { title: `${title} ${val.message}`.trim(), active: true });
          }
        },
      };
      try {
        return await task(progress, cts.token);
      } finally {
        sendNotify('ui/progress', { title: '', active: false });
        cts.dispose();
      }
    },
    createOutputChannel(name) {
      const ch = String(name || 'Extension');
      return {
        name: ch,
        logLevel: 3,
        onDidChangeLogLevel: new EventEmitter().event,
        append: (v) => logHost('info', ch, v),
        appendLine: (v) => logHost('info', ch, v),
        trace: (m) => logHost('trace', ch, m),
        debug: (m) => logHost('debug', ch, m),
        info: (m) => logHost('info', ch, m),
        warn: (m) => logHost('warn', ch, m),
        error: (m) => logHost('error', ch, m instanceof Error ? m.stack || m.message : m),
        replace() {},
        clear() {},
        show() {},
        hide() {},
        dispose() {},
      };
    },
    registerUriHandler(handler) {
      uriHandlers.add(handler);
      return new Disposable(() => uriHandlers.delete(handler));
    },
    registerTreeDataProvider() {
      return new Disposable(() => {});
    },
    createTreeView() {
      return {
        visible: false,
        selection: [],
        onDidChangeSelection: new EventEmitter().event,
        onDidChangeVisibility: new EventEmitter().event,
        onDidCollapseElement: new EventEmitter().event,
        onDidExpandElement: new EventEmitter().event,
        reveal: async () => {},
        dispose() {},
      };
    },
    createTerminal() {
      return {
        name: 'Extension Terminal',
        show() {},
        hide() {},
        sendText() {},
        dispose() {},
      };
    },
    // VelumCode hosts webview panels in its native WebView2 preview pane.
    // `webview.html` is rendered (small documents / redirect pages); a local
    // http(s) URL in the HTML via location.replace is the recommended way to
    // show a full app served by the extension. postMessage dispatches a
    // `message` event into the page; page->extension messages are not wired.
    createWebviewPanel(viewType, title, showOptions, options) {
      const panelId = `wv-${++webviewPanelSeq}`;
      const disposeEmitter = new EventEmitter();
      const messageEmitter = new EventEmitter();
      let disposed = false;
      let currentTitle = String(title || viewType || 'Extension');
      const panel = {
        viewType: String(viewType || 'velum.webview'),
        get title() { return currentTitle; },
        set title(v) {
          currentTitle = String(v || '');
          sendNotify('ui/webviewPanelTitle', { panelId, title: currentTitle });
        },
        iconPath: undefined,
        options: options || {},
        viewColumn: typeof showOptions === 'number' ? showOptions : undefined,
        active: true,
        visible: true,
        webview: {
          options: options || {},
          cspSource: "'self' http://127.0.0.1:* http://localhost:* data:",
          _html: '',
          get html() { return this._html; },
          set html(v) {
            this._html = String(v || '');
            sendNotify('ui/webviewPanelContent', { panelId, html: this._html });
          },
          asWebviewUri(uri) { return uri; },
          postMessage(message) {
            sendNotify('ui/webviewPanelPostMessage', { panelId, message });
            return Promise.resolve(true);
          },
          onDidReceiveMessage: messageEmitter.event,
        },
        onDidDispose: disposeEmitter.event,
        reveal() {
          sendNotify('ui/webviewPanelReveal', { panelId });
        },
        dispose() {
          if (disposed) return;
          disposed = true;
          webviewPanels.delete(panelId);
          sendNotify('ui/webviewPanelDispose', { panelId });
          disposeEmitter.fire();
          disposeEmitter.dispose();
          messageEmitter.dispose();
        },
        _messageEmitter: messageEmitter,
        _isDisposed: () => disposed,
      };
      webviewPanels.set(panelId, panel);
      // Ask the GPUI host to create the native panel, then push any HTML
      // that was assigned synchronously during creation.
      callHost('ui/createWebviewPanel', {
        panelId,
        viewType: panel.viewType,
        title: currentTitle,
      }).catch((err) => logHost('error', 'webview', `createWebviewPanel failed: ${err.message}`));
      return panel;
    },
    registerWebviewPanelSerializer() {
      return new Disposable(() => {});
    },
    showSaveDialog: async () => undefined,
    showOpenDialog: async () => undefined,
    showNotebookDocument: async () => undefined,
    showTextDocument: async () => undefined,
  },
  authentication: {
    onDidChangeSessions: authSessionsEmitter.event,
    registerAuthenticationProvider(id, label, provider) {
      authProviders.set(id, { id, label, provider });
      const sub = provider && provider.onDidChangeSessions
        ? provider.onDidChangeSessions(() => {
            authSessionsEmitter.fire({ provider: { id, label } });
          })
        : new Disposable(() => {});
      return new Disposable(() => {
        sub.dispose();
        authProviders.delete(id);
      });
    },
    async getSession(providerId, scopes, options = {}) {
      const entry = authProviders.get(providerId);
      if (!entry) return undefined;
      const existing = await entry.provider.getSessions(scopes, options);
      if (Array.isArray(existing) && existing.length > 0 && !options.forceNewSession) {
        return existing[0];
      }
      if (options.createIfNone || options.forceNewSession) {
        return await entry.provider.createSession(scopes, options);
      }
      return undefined;
    },
  },
  workspace: {
    workspaceFolders: [
      {
        uri: Uri.file(WORKSPACE_DIR),
        name: path.basename(WORKSPACE_DIR) || 'workspace',
        index: 0,
      },
    ],
    notebookDocuments: [],
    textDocuments: [],
    isTrusted: true,
    onDidChangeConfiguration: configChangeEmitter.event,
    onDidChangeWorkspaceFolders: new EventEmitter().event,
    onDidOpenNotebookDocument: new EventEmitter().event,
    onDidCloseNotebookDocument: new EventEmitter().event,
    onDidOpenTextDocument: new EventEmitter().event,
    onDidCloseTextDocument: new EventEmitter().event,
    getConfiguration(section) {
      const prefix = section ? `${section}.` : '';
      return {
        get(key, defaultValue) {
          const full = `${prefix}${key}`;
          const saved = userConfigStore.get(full, undefined);
          if (saved !== undefined) return saved;
          if (configDefaults.has(full)) return configDefaults.get(full);
          return defaultValue;
        },
        has(key) {
          const full = `${prefix}${key}`;
          return userConfigStore.get(full, undefined) !== undefined || configDefaults.has(full);
        },
        inspect(key) {
          const full = `${prefix}${key}`;
          return {
            key: full,
            defaultValue: configDefaults.get(full),
            globalValue: userConfigStore.get(full, undefined),
          };
        },
        async update(key, value) {
          const full = `${prefix}${key}`;
          await userConfigStore.update(full, value);
          configChangeEmitter.fire({
            affectsConfiguration: (s) => full === s || full.startsWith(`${s}.`),
          });
        },
      };
    },
    registerFileSystemProvider(scheme, provider) {
      fsProviders.set(scheme, provider);
      return new Disposable(() => fsProviders.delete(scheme));
    },
    fs: {
      async stat(uri) {
        const st = await fs.promises.stat(uri.fsPath);
        return {
          type: st.isDirectory() ? FileType.Directory : FileType.File,
          ctime: st.ctimeMs,
          mtime: st.mtimeMs,
          size: st.size,
        };
      },
      async readFile(uri) {
        return new Uint8Array(await fs.promises.readFile(uri.fsPath));
      },
      async writeFile(uri, content) {
        await fs.promises.mkdir(path.dirname(uri.fsPath), { recursive: true });
        await fs.promises.writeFile(uri.fsPath, Buffer.from(content));
      },
      async readDirectory(uri) {
        const entries = await fs.promises.readdir(uri.fsPath, { withFileTypes: true });
        return entries.map((e) => [e.name, e.isDirectory() ? FileType.Directory : FileType.File]);
      },
      async createDirectory(uri) {
        await fs.promises.mkdir(uri.fsPath, { recursive: true });
      },
      async delete(uri, opts = {}) {
        await fs.promises.rm(uri.fsPath, { recursive: Boolean(opts.recursive), force: true });
      },
    },
    updateWorkspaceFolders: () => false,
    openNotebookDocument: async () => undefined,
    openTextDocument: async () => undefined,
  },
  extensions: {
    get all() {
      return [builtInJupyterExtension, ...Array.from(loadedExtensions.values())];
    },
    getExtension(id) {
      if (String(id).toLowerCase() === 'ms-toolsai.jupyter') {
        return builtInJupyterExtension;
      }
      for (const [k, v] of loadedExtensions.entries()) {
        if (k.toLowerCase() === String(id).toLowerCase()) return v;
      }
      return undefined;
    },
    onDidChange: new EventEmitter().event,
  },
  languages: {
    registerCompletionItemProvider: () => new Disposable(() => {}),
    registerHoverProvider: () => new Disposable(() => {}),
    registerCodeActionsProvider: () => new Disposable(() => {}),
    createDiagnosticCollection: () => ({
      set() {},
      delete() {},
      clear() {},
      dispose() {},
    }),
  },
  notebooks: {
    createNotebookController: () => ({ dispose() {} }),
  },
  l10n: {
    t(msg, ...argsList) {
      let out = typeof msg === 'string' ? msg : String(msg.message || '');
      argsList.forEach((v, i) => {
        out = out.replace(`{${i}}`, String(v));
      });
      return out;
    },
  },
};

// Intercept `require('vscode')` globally so bundled `.vsix` extensions receive our shim.
const origLoad = Module._load;
Module._load = function (request, parent, isMain) {
  if (request === 'vscode') {
    return vscodeApi;
  }
  return origLoad.apply(this, arguments);
};

// ---------------------------------------------------------------------------
// Extension activation
// ---------------------------------------------------------------------------

const activationPromises = new Map();

async function activateExtension(spec) {
  const { id } = spec;
  if (loadedExtensions.has(id) && loadedExtensions.get(id).isActive) {
    return { id, active: true };
  }
  if (activationPromises.has(id)) {
    return await activationPromises.get(id);
  }
  const promise = activateExtensionInner(spec).finally(() => {
    activationPromises.delete(id);
  });
  activationPromises.set(id, promise);
  return await promise;
}

async function activateExtensionInner({ id, installDir, mainRel }) {
  const extRoot = fs.existsSync(path.join(installDir, 'extension', 'package.json'))
    ? path.join(installDir, 'extension')
    : installDir;
  const pkgPath = path.join(extRoot, 'package.json');
  const pkg = fs.existsSync(pkgPath) ? JSON.parse(fs.readFileSync(pkgPath, 'utf8')) : {};
  const props = pkg && pkg.contributes && pkg.contributes.configuration && pkg.contributes.configuration.properties;
  if (props && typeof props === 'object') {
    for (const [k, def] of Object.entries(props)) {
      if (def && Object.prototype.hasOwnProperty.call(def, 'default')) {
        configDefaults.set(k, def.default);
      }
    }
  }
  const entryRel = mainRel || pkg.main;
  if (!entryRel) {
    throw new Error(`Extension ${id} has no main entrypoint.`);
  }
  const resolvedExtRoot = path.resolve(extRoot);
  const entryPath = path.resolve(resolvedExtRoot, entryRel);
  const relToRoot = path.relative(resolvedExtRoot, entryPath);
  if (relToRoot.startsWith('..') || path.isAbsolute(relToRoot)) {
    throw new Error(`Extension ${id} entrypoint escapes extension root: ${entryRel}`);
  }
  if (!fs.existsSync(entryPath)) {
    throw new Error(`Extension entrypoint not found: ${entryPath}`);
  }
  const realRoot = fs.realpathSync(resolvedExtRoot);
  const realEntry = fs.realpathSync(entryPath);
  const realRel = path.relative(realRoot, realEntry);
  if (realRel.startsWith('..') || path.isAbsolute(realRel)) {
    throw new Error(`Extension ${id} entrypoint resolves outside extension root: ${entryRel}`);
  }

  const extSlug = safeSlug(id);
  const globalStoragePath = path.join(STATE_DIR, 'global-storage', extSlug);
  const storagePath = path.join(STATE_DIR, 'workspace-storage', extSlug);
  const logPath = path.join(STATE_DIR, 'logs', extSlug);
  fs.mkdirSync(globalStoragePath, { recursive: true });
  fs.mkdirSync(storagePath, { recursive: true });
  fs.mkdirSync(logPath, { recursive: true });

  const extObj = {
    id,
    extensionUri: Uri.file(extRoot),
    extensionPath: extRoot,
    isActive: false,
    packageJSON: pkg,
    exports: undefined,
    async activate() {
      return this.exports;
    },
  };
  loadedExtensions.set(id, extObj);

  const context = {
    subscriptions: [],
    workspaceState: new PersistentStore(path.join(storagePath, 'state.json')),
    globalState: new PersistentStore(path.join(globalStoragePath, 'state.json')),
    secrets: new SecretStore(path.join(globalStoragePath, 'secrets.json')),
    extensionUri: extObj.extensionUri,
    extensionPath: extRoot,
    storageUri: Uri.file(storagePath),
    storagePath,
    globalStorageUri: Uri.file(globalStoragePath),
    globalStoragePath,
    logUri: Uri.file(logPath),
    logPath,
    extensionMode: ExtensionMode.Production,
    extension: extObj,
    asAbsolutePath: (rel) => path.join(extRoot, rel),
    environmentVariableCollection: {
      replace() {},
      append() {},
      prepend() {},
      clear() {},
    },
  };

  const mod = require(entryPath);
  if (typeof mod.activate === 'function') {
    extObj.exports = await mod.activate(context);
  }
  extObj.isActive = true;
  logHost('info', 'ext-host', `Activated extension ${id} (${pkg.version || '0.0.0'})`);
  return {
    id,
    active: true,
    collections: Array.from(jupyterCollections.values()).map((c) => ({ id: c.id, label: c.label })),
  };
}

// ---------------------------------------------------------------------------
// Jupyter server provider bridge & execution proxy
// ---------------------------------------------------------------------------

async function listJupyterServersAndCommands() {
  const cts = new CancellationTokenSource();
  const servers = [];
  const commands = [];
  try {
    for (const col of jupyterCollections.values()) {
      try {
        const list = await Promise.resolve(col.serverProvider.provideJupyterServers(cts.token));
        if (Array.isArray(list)) {
          for (const srv of list) {
            servers.push({
              collectionId: col.id,
              collectionLabel: col.label,
              id: String(srv.id),
              label: String(srv.label || srv.id),
            });
          }
        }
      } catch (err) {
        logHost('warn', col.id, `provideJupyterServers failed: ${err && err.message ? err.message : err}`);
      }
      if (col.commandProvider && typeof col.commandProvider.provideCommands === 'function') {
        try {
          const cmds = await Promise.resolve(col.commandProvider.provideCommands('', cts.token));
          if (Array.isArray(cmds)) {
            for (const cmd of cmds) {
              commands.push({
                collectionId: col.id,
                collectionLabel: col.label,
                label: String(cmd.label || ''),
                cleanLabel: String(cmd.label || '').replace(/\$\([^)]+\)\s*/g, '').trim(),
                description: cmd.description ? String(cmd.description) : '',
              });
            }
          }
        } catch (err) {
          logHost('warn', col.id, `provideCommands failed: ${err && err.message ? err.message : err}`);
        }
      }
    }
  } finally {
    cts.dispose();
  }
  return { servers, commands };
}

async function runJupyterProviderCommand({ collectionId, label, autoPick }) {
  const col = jupyterCollections.get(collectionId);
  if (!col || !col.commandProvider) {
    throw new Error(`Jupyter server collection not found: ${collectionId}`);
  }
  const cts = new CancellationTokenSource();
  try {
    const cmds = await Promise.resolve(col.commandProvider.provideCommands('', cts.token));
    const target = (cmds || []).find((c) => String(c.label) === label)
      || (cmds || []).find((c) => String(c.label || '').replace(/\$\([^)]+\)\s*/g, '').trim() === label)
      || (cmds || []).find((c) => String(c.label || '').toLowerCase().includes(String(label || '').toLowerCase()));
    if (!target) {
      throw new Error(`Command not found: ${label}`);
    }
    const server = await withAutoPick(autoPick, () =>
      Promise.resolve(col.commandProvider.handleCommand(target, cts.token))
    );
    if (!server) {
      return { server: null };
    }
    return {
      server: {
        collectionId: col.id,
        collectionLabel: col.label,
        id: String(server.id),
        label: String(server.label || server.id),
      },
    };
  } finally {
    cts.dispose();
  }
}

async function resolveCollectionServer(collectionId, serverId) {
  const col = jupyterCollections.get(collectionId);
  if (!col) throw new Error(`Jupyter collection ${collectionId} not loaded.`);
  const cts = new CancellationTokenSource();
  try {
    const list = await Promise.resolve(col.serverProvider.provideJupyterServers(cts.token));
    const found = (list || []).find((s) => String(s.id) === String(serverId));
    if (!found) throw new Error(`Jupyter server ${serverId} is no longer assigned.`);
    if (found.connectionInformation && found.connectionInformation.baseUrl) {
      return found;
    }
    if (typeof col.serverProvider.resolveJupyterServer === 'function') {
      return await Promise.resolve(col.serverProvider.resolveJupyterServer(found, cts.token));
    }
    return found;
  } finally {
    cts.dispose();
  }
}

async function ensureExtensionKernel(collectionId, serverId) {
  const key = `${collectionId}::${serverId}`;
  const cached = activeKernels.get(key);
  if (cached && cached.kernelId) {
    return cached;
  }
  const server = await resolveCollectionServer(collectionId, serverId);
  const conn = server.connectionInformation;
  if (!conn || !conn.baseUrl) {
    throw new Error(`Server ${server.label} returned no connectionInformation.baseUrl.`);
  }
  const baseUrl = conn.baseUrl.toString(true).replace(/\/+$/, '');
  const fetchFn = conn.fetch || globalThis.fetch;
  const headers = Object.assign({ 'Content-Type': 'application/json' }, conn.headers || {});
  if (conn.token && !headers.Authorization) {
    headers.Authorization = `token ${conn.token}`;
  }
  const resp = await fetchFn(`${baseUrl}/api/kernels`, {
    method: 'POST',
    headers,
    body: JSON.stringify({}),
  });
  if (!resp.ok) {
    const body = await resp.text().catch(() => '');
    throw new Error(`Failed to start kernel on ${server.label}: HTTP ${resp.status} ${body}`);
  }
  const data = await resp.json();
  const entry = {
    kernelId: data.id,
    baseUrl,
    token: conn.token || '',
    headers,
    fetchFn,
    WebSocketCtor: conn.WebSocket || globalThis.WebSocket,
  };
  activeKernels.set(key, entry);
  return entry;
}

function normalizeMimeBundle(data) {
  const join = (v) => (Array.isArray(v) ? v.join('') : typeof v === 'string' ? v : null);
  return {
    text_plain: join(data && data['text/plain']),
    text_html: join(data && data['text/html']),
    image_png: join(data && data['image/png']),
    image_svg: join(data && data['image/svg+xml']),
  };
}

async function executeExtensionCell({ collectionId, serverId, cellId, code }) {
  markExecStart(collectionId, serverId);
  try {
    const kernel = await ensureExtensionKernel(collectionId, serverId);
    const wsBase = kernel.baseUrl.replace(/^http/, 'ws');
    const sessionId = `velum-${Date.now()}`;
    const qs = kernel.token
      ? `session_id=${encodeURIComponent(sessionId)}&token=${encodeURIComponent(kernel.token)}`
      : `session_id=${encodeURIComponent(sessionId)}`;
    const wsUrl = `${wsBase}/api/kernels/${kernel.kernelId}/channels?${qs}`;
    const msgId = `exec-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`;

    const WsCtor = kernel.WebSocketCtor;
    if (!WsCtor) {
      throw new Error('No WebSocket constructor available (upgrade Node.js to v22+ or use extension WebSocket).');
    }

    const ok = await new Promise((resolve, reject) => {
      const ws = new WsCtor(wsUrl);
      let sawBusy = false;
      let sawError = false;
      let settled = false;
      const done = (err) => {
        if (settled) return;
        settled = true;
        try { ws.close(); } catch (_) {}
        if (err) reject(err);
        else resolve(!sawError);
      };

      const onOpen = () => {
        ws.send(JSON.stringify({
          header: {
            msg_id: msgId,
            username: 'velum',
            session: sessionId,
            msg_type: 'execute_request',
            version: '5.3',
          },
          parent_header: {},
          metadata: {},
          content: {
            code,
            silent: false,
            store_history: true,
            user_expressions: {},
            allow_stdin: false,
            stop_on_error: true,
          },
          buffers: [],
          channel: 'shell',
        }));
      };

      const onMessage = (rawEvt) => {
        const text = typeof rawEvt === 'string'
          ? rawEvt
          : Buffer.isBuffer(rawEvt)
          ? rawEvt.toString('utf8')
          : rawEvt && rawEvt.data !== undefined
          ? String(rawEvt.data)
          : String(rawEvt);
        let msg;
        try { msg = JSON.parse(text); } catch (_) { return; }
        if (!msg.parent_header || msg.parent_header.msg_id !== msgId) return;
        const msgType = msg.msg_type || (msg.header && msg.header.msg_type);
        const content = msg.content || {};
        if (msgType === 'status') {
          if (content.execution_state === 'busy') sawBusy = true;
          else if (content.execution_state === 'idle' && sawBusy) done(null);
        } else if (msgType === 'execute_input' && typeof content.execution_count === 'number') {
          sendNotify('jupyter/cellEvent', {
            cellId,
            event: { kind: 'execution_count', count: content.execution_count },
          });
        } else if (msgType === 'stream') {
          const joined = Array.isArray(content.text) ? content.text.join('') : String(content.text || '');
          sendNotify('jupyter/cellEvent', {
            cellId,
            event: {
              kind: 'output',
              output: { kind: 'stream', name: content.name || 'stdout', text: joined },
            },
          });
        } else if (msgType === 'execute_result') {
          sendNotify('jupyter/cellEvent', {
            cellId,
            event: {
              kind: 'output',
              output: {
                kind: 'execute_result',
                execution_count: content.execution_count ?? null,
                data: normalizeMimeBundle(content.data),
              },
            },
          });
        } else if (msgType === 'display_data' || msgType === 'update_display_data') {
          sendNotify('jupyter/cellEvent', {
            cellId,
            event: {
              kind: 'output',
              output: { kind: 'display_data', data: normalizeMimeBundle(content.data) },
            },
          });
        } else if (msgType === 'error') {
          sawError = true;
          sendNotify('jupyter/cellEvent', {
            cellId,
            event: {
              kind: 'output',
              output: {
                kind: 'error',
                ename: content.ename || 'Error',
                evalue: content.evalue || '',
                traceback: Array.isArray(content.traceback) ? content.traceback : [],
              },
            },
          });
        }
      };

      if (typeof ws.on === 'function') {
        ws.on('open', onOpen);
        ws.on('message', onMessage);
        ws.on('error', (err) => done(err));
        ws.on('close', () => done(new Error('Kernel WebSocket closed before cell execution completed.')));
      } else {
        ws.addEventListener('open', onOpen);
        ws.addEventListener('message', onMessage);
        ws.addEventListener('error', () => done(new Error('WebSocket error')));
        ws.addEventListener('close', () => done(new Error('Kernel WebSocket closed before cell execution completed.')));
      }
    });

    sendNotify('jupyter/cellEvent', {
      cellId,
      event: { kind: 'finished', ok, error: null },
    });
  } catch (err) {
    // Drop cached kernel so next run refreshes connection / token.
    activeKernels.delete(`${collectionId}::${serverId}`);
    sendNotify('jupyter/cellEvent', {
      cellId,
      event: {
        kind: 'finished',
        ok: false,
        error: err && err.message ? err.message : String(err),
      },
    });
  } finally {
    markExecEnd(collectionId, serverId);
  }
}

async function kernelLifecycleOp(op, { collectionId, serverId }) {
  const key = `${collectionId}::${serverId}`;
  const kernel = activeKernels.get(key);
  if (!kernel) return { ok: true };
  const resp = await kernel.fetchFn(`${kernel.baseUrl}/api/kernels/${kernel.kernelId}/${op}`, {
    method: 'POST',
    headers: kernel.headers,
  });
  if (!resp.ok) {
    throw new Error(`Kernel ${op} failed: HTTP ${resp.status}`);
  }
  return { ok: true };
}

async function resolveServerConnection(collectionId, serverId) {
  const key = `${collectionId}::${serverId}`;
  const cached = activeKernels.get(key);
  if (cached && cached.baseUrl && cached.fetchFn) {
    return cached;
  }
  const server = await resolveCollectionServer(collectionId, serverId);
  const conn = server.connectionInformation;
  if (!conn || !conn.baseUrl) {
    throw new Error(`Server ${server.label} returned no connectionInformation.baseUrl.`);
  }
  const baseUrl = conn.baseUrl.toString(true).replace(/\/+$/, '');
  const fetchFn = conn.fetch || globalThis.fetch;
  const headers = Object.assign({ 'Content-Type': 'application/json' }, conn.headers || {});
  if (conn.token && !headers.Authorization) {
    headers.Authorization = `token ${conn.token}`;
  }
  return {
    baseUrl,
    token: conn.token || '',
    headers,
    fetchFn,
    WebSocketCtor: conn.WebSocket || globalThis.WebSocket,
  };
}

function encodeContentsPath(remotePath) {
  const clean = String(remotePath || '').replace(/^\/+/, '').replace(/\/+$/, '');
  if (!clean) return '';
  return clean.split('/').filter(Boolean).map(encodeURIComponent).join('/');
}

function truncateText(text, maxChars) {
  const s = String(text || '');
  if (!maxChars || s.length <= maxChars) return s;
  const head = Math.floor(maxChars * 0.65);
  const tail = Math.max(0, maxChars - head);
  const omitted = s.length - head - tail;
  return `${s.slice(0, head)}\n... [${omitted} chars truncated] ...\n${s.slice(s.length - tail)}`;
}

async function getColabStatus() {
  const listing = await listJupyterServersAndCommands();
  const runningBgByServer = new Map();
  let activeBackgroundJobs = 0;
  for (const job of backgroundJobs.values()) {
    if (job.status === 'running') {
      activeBackgroundJobs += 1;
      const k = `${job.collection_id}::${job.server_id}`;
      runningBgByServer.set(k, (runningBgByServer.get(k) || 0) + 1);
    }
  }
  const busyServers = [];
  const servers = listing.servers.map((srv) => {
    const key = `${srv.collectionId}::${srv.id}`;
    const k = activeKernels.get(key);
    const activeExecs = busyExecCounts.get(key) || 0;
    const activeBg = runningBgByServer.get(key) || 0;
    if (activeExecs > 0 || activeBg > 0) {
      busyServers.push({
        collectionId: srv.collectionId,
        serverId: srv.id,
        activeExecs,
        activeBackgroundJobs: activeBg,
      });
    }
    return Object.assign({}, srv, {
      kernelId: k ? k.kernelId : null,
      busy: activeExecs > 0 || activeBg > 0,
    });
  });
  const extensions = Array.from(loadedExtensions.values()).map((ext) => ({
    id: ext.id,
    active: Boolean(ext.isActive),
    version: (ext.packageJSON && ext.packageJSON.version) || '0.0.0',
  }));
  return {
    node: process.version,
    extensions,
    servers,
    busyServers,
    activeBackgroundJobs,
    commands: listing.commands,
    statusBar: getStatusBarSnapshot(),
    registeredCommands: Array.from(registeredCommands.keys()),
  };
}

function runKernelExec(kernel, collectionId, serverId, code, timeoutMs, maxOutputChars, jobRef) {
  const wsBase = kernel.baseUrl.replace(/^http/, 'ws');
  const sessionId = `velum-mcp-${Date.now()}`;
  const qs = kernel.token
    ? `session_id=${encodeURIComponent(sessionId)}&token=${encodeURIComponent(kernel.token)}`
    : `session_id=${encodeURIComponent(sessionId)}`;
  const wsUrl = `${wsBase}/api/kernels/${kernel.kernelId}/channels?${qs}`;
  const msgId = `mcp-exec-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`;

  const WsCtor = kernel.WebSocketCtor;
  if (!WsCtor) {
    return Promise.reject(new Error('No WebSocket constructor available (upgrade Node.js to v22+ or use extension WebSocket).'));
  }

  const startedAt = Date.now();
  const cap = Math.max(2048, Number(maxOutputChars) || 32768);
  const state = jobRef || {
    status: 'running',
    execution_count: null,
    stdout: '',
    stderr: '',
    results: [],
    images: [],
    error: null,
    ok: false,
    timed_out: false,
    kernel_id: kernel.kernelId,
    startedAt,
    finishedAt: null,
  };

  return new Promise((resolve, reject) => {
    markExecStart(collectionId, serverId);
    const ws = new WsCtor(wsUrl);
    let sawBusy = false;
    let sawError = false;
    let settled = false;
    let timer = null;

    const finalize = (err, timedOut = false) => {
      if (settled) return;
      settled = true;
      markExecEnd(collectionId, serverId);
      if (timer) clearTimeout(timer);
      try { ws.close(); } catch (_) {}
      state.finishedAt = Date.now();
      state.elapsed_ms = state.finishedAt - state.startedAt;
      state.stdout = truncateText(state.stdout, cap);
      state.stderr = truncateText(state.stderr, cap);
      if (timedOut) {
        state.timed_out = true;
        state.ok = false;
        state.status = 'timed_out';
        kernelLifecycleOp('interrupt', { collectionId, serverId }).catch(() => {});
        resolve(state);
      } else if (err) {
        state.ok = false;
        state.status = 'failed';
        state.error = state.error || { ename: 'TransportError', evalue: err.message || String(err), traceback: [] };
        reject(err);
      } else {
        state.ok = !sawError;
        state.status = sawError ? 'failed' : 'completed';
        resolve(state);
      }
    };

    if (timeoutMs > 0) {
      timer = setTimeout(() => finalize(null, true), timeoutMs);
    }

    const onOpen = () => {
      ws.send(JSON.stringify({
        header: {
          msg_id: msgId,
          username: 'velum-mcp',
          session: sessionId,
          msg_type: 'execute_request',
          version: '5.3',
        },
        parent_header: {},
        metadata: {},
        content: {
          code,
          silent: false,
          store_history: true,
          user_expressions: {},
          allow_stdin: false,
          stop_on_error: true,
        },
        buffers: [],
        channel: 'shell',
      }));
    };

    const onMessage = (rawEvt) => {
      const text = typeof rawEvt === 'string'
        ? rawEvt
        : Buffer.isBuffer(rawEvt)
        ? rawEvt.toString('utf8')
        : rawEvt && rawEvt.data !== undefined
        ? String(rawEvt.data)
        : String(rawEvt);
      let msg;
      try { msg = JSON.parse(text); } catch (_) { return; }
      if (!msg.parent_header || msg.parent_header.msg_id !== msgId) return;
      const msgType = msg.msg_type || (msg.header && msg.header.msg_type);
      const content = msg.content || {};
      if (msgType === 'status') {
        if (content.execution_state === 'busy') sawBusy = true;
        else if (content.execution_state === 'idle' && sawBusy) finalize(null, false);
      } else if (msgType === 'execute_input' && typeof content.execution_count === 'number') {
        state.execution_count = content.execution_count;
      } else if (msgType === 'stream') {
        const joined = Array.isArray(content.text) ? content.text.join('') : String(content.text || '');
        if ((content.name || 'stdout') === 'stderr') {
          if (state.stderr.length < cap * 4) state.stderr += joined;
        } else if (state.stdout.length < cap * 4) {
          state.stdout += joined;
        }
      } else if (msgType === 'execute_result' || msgType === 'display_data' || msgType === 'update_display_data') {
        const bundle = normalizeMimeBundle(content.data);
        let attachedImage = false;
        if (bundle.image_png && state.images.length < 4 && bundle.image_png.length <= 2_500_000) {
          state.images.push(bundle.image_png);
          attachedImage = true;
        }
        state.results.push({
          kind: msgType,
          execution_count: content.execution_count ?? null,
          text_plain: bundle.text_plain ? truncateText(bundle.text_plain, 8192) : null,
          text_html: bundle.text_html ? truncateText(bundle.text_html, 4096) : null,
          has_image: attachedImage,
        });
      } else if (msgType === 'error') {
        sawError = true;
        const tb = Array.isArray(content.traceback) ? content.traceback.slice(-30) : [];
        state.error = {
          ename: content.ename || 'Error',
          evalue: content.evalue || '',
          traceback: tb,
        };
      }
    };

    if (typeof ws.on === 'function') {
      ws.on('open', onOpen);
      ws.on('message', onMessage);
      ws.on('error', (err) => finalize(err, false));
      ws.on('close', () => finalize(new Error('Kernel WebSocket closed before execution completed.'), false));
    } else {
      ws.addEventListener('open', onOpen);
      ws.addEventListener('message', onMessage);
      ws.addEventListener('error', () => finalize(new Error('WebSocket error'), false));
      ws.addEventListener('close', () => finalize(new Error('Kernel WebSocket closed before execution completed.'), false));
    }
  });
}

async function executeJupyterSync({ collectionId, serverId, code, timeoutMs, maxOutputChars, background }) {
  if (background && backgroundJobs.size >= 32) {
    let evictKey = null;
    for (const [k, v] of backgroundJobs.entries()) {
      if (v.status !== 'running') {
        evictKey = k;
        break;
      }
    }
    if (evictKey) {
      backgroundJobs.delete(evictKey);
    } else {
      throw new Error('Too many concurrent background Colab jobs (32 running). Wait for one to finish.');
    }
  }
  try {
    const kernel = await ensureExtensionKernel(collectionId, serverId);
    if (background) {
      const jobId = `job-${Date.now()}-${nextJobSeq++}`;
      const job = {
        job_id: jobId,
        collection_id: collectionId,
        server_id: serverId,
        kernel_id: kernel.kernelId,
        status: 'running',
        execution_count: null,
        stdout: '',
        stderr: '',
        results: [],
        images: [],
        error: null,
        ok: false,
        timed_out: false,
        startedAt: Date.now(),
        finishedAt: null,
      };
      backgroundJobs.set(jobId, job);
      const bgTimeout = Number(timeoutMs) > 0 ? Number(timeoutMs) : 3600_000;
      runKernelExec(kernel, collectionId, serverId, code, bgTimeout, maxOutputChars, job).catch((err) => {
        job.status = 'failed';
        job.ok = false;
        job.finishedAt = Date.now();
        job.elapsed_ms = job.finishedAt - job.startedAt;
        job.error = job.error || { ename: 'TransportError', evalue: err && err.message ? err.message : String(err), traceback: [] };
      });
      return {
        job_id: jobId,
        status: 'running',
        kernel_id: kernel.kernelId,
        collection_id: collectionId,
        server_id: serverId,
      };
    }
    const syncTimeout = Number(timeoutMs) > 0 ? Number(timeoutMs) : 120_000;
    return await runKernelExec(kernel, collectionId, serverId, code, syncTimeout, maxOutputChars, null);
  } catch (err) {
    activeKernels.delete(`${collectionId}::${serverId}`);
    throw err;
  }
}

function getBackgroundJobStatus({ jobId }) {
  const job = backgroundJobs.get(String(jobId || ''));
  if (!job) {
    throw new Error(`Unknown Colab background job: ${jobId}`);
  }
  return {
    job_id: job.job_id,
    collection_id: job.collection_id,
    server_id: job.server_id,
    kernel_id: job.kernel_id,
    status: job.status,
    ok: job.ok,
    timed_out: job.timed_out,
    execution_count: job.execution_count,
    elapsed_ms: (job.finishedAt || Date.now()) - job.startedAt,
    stdout: job.stdout,
    stderr: job.stderr,
    results: job.results,
    images: job.images,
    error: job.error,
  };
}

async function jupyterFsList({ collectionId, serverId, path: remotePath }) {
  const conn = await resolveServerConnection(collectionId, serverId);
  const encoded = encodeContentsPath(remotePath);
  const url = `${conn.baseUrl}/api/contents/${encoded}?content=1`;
  const resp = await conn.fetchFn(url, { method: 'GET', headers: conn.headers });
  if (!resp.ok) {
    const body = await resp.text().catch(() => '');
    throw new Error(`Failed to list Colab path '${remotePath || '/'}': HTTP ${resp.status} ${body}`);
  }
  const data = await resp.json();
  if (data.type === 'directory' && Array.isArray(data.content)) {
    return {
      path: data.path || '',
      type: 'directory',
      entries: data.content.map((e) => ({
        name: e.name,
        path: e.path,
        type: e.type,
        size: e.size ?? null,
        last_modified: e.last_modified || null,
      })),
    };
  }
  return {
    path: data.path || '',
    type: data.type || 'file',
    size: data.size ?? null,
    last_modified: data.last_modified || null,
  };
}

async function jupyterFsRead({ collectionId, serverId, path: remotePath, format }) {
  const conn = await resolveServerConnection(collectionId, serverId);
  const encoded = encodeContentsPath(remotePath);
  const fmt = format === 'text' ? 'text' : 'base64';
  const url = `${conn.baseUrl}/api/contents/${encoded}?content=1&format=${fmt}`;
  const resp = await conn.fetchFn(url, { method: 'GET', headers: conn.headers });
  if (!resp.ok) {
    const body = await resp.text().catch(() => '');
    throw new Error(`Failed to read Colab file '${remotePath}': HTTP ${resp.status} ${body}`);
  }
  const MAX_FS_READ_BYTES = 24 * 1024 * 1024;
  const contentLenHeader = Number(resp.headers && resp.headers.get ? resp.headers.get('content-length') : 0);
  if (contentLenHeader > MAX_FS_READ_BYTES * 2) {
    throw new Error(`Remote file '${remotePath}' exceeds the 24 MiB download safety limit.`);
  }
  const data = await resp.json();
  if (data.type === 'directory') {
    throw new Error(`Remote path '${remotePath}' is a directory, not a file.`);
  }
  if (typeof data.size === 'number' && data.size > MAX_FS_READ_BYTES) {
    throw new Error(`Remote file '${remotePath}' (${data.size} bytes) exceeds the 24 MiB download limit.`);
  }
  if (typeof data.content === 'string' && data.content.length > Math.ceil((MAX_FS_READ_BYTES * 4) / 3) + 16) {
    throw new Error(`Remote file '${remotePath}' exceeds the 24 MiB download limit.`);
  }
  return {
    path: data.path || remotePath,
    format: data.format || fmt,
    mimetype: data.mimetype || null,
    size: data.size ?? null,
    content: data.content ?? '',
  };
}

async function ensureRemoteParentDirs(conn, remotePath) {
  const parts = String(remotePath || '').replace(/^\/+/, '').split('/').filter(Boolean);
  if (parts.length <= 1) return;
  let current = '';
  for (let i = 0; i < parts.length - 1; i++) {
    current = current ? `${current}/${parts[i]}` : parts[i];
    const encoded = encodeContentsPath(current);
    const check = await conn.fetchFn(`${conn.baseUrl}/api/contents/${encoded}?content=0`, {
      method: 'GET',
      headers: conn.headers,
    });
    if (check.ok) continue;
    await conn.fetchFn(`${conn.baseUrl}/api/contents/${encoded}`, {
      method: 'PUT',
      headers: conn.headers,
      body: JSON.stringify({ type: 'directory' }),
    });
  }
}

async function jupyterFsWrite({ collectionId, serverId, path: remotePath, content, format }) {
  const conn = await resolveServerConnection(collectionId, serverId);
  await ensureRemoteParentDirs(conn, remotePath);
  const encoded = encodeContentsPath(remotePath);
  const fmt = format === 'text' ? 'text' : 'base64';
  const resp = await conn.fetchFn(`${conn.baseUrl}/api/contents/${encoded}`, {
    method: 'PUT',
    headers: conn.headers,
    body: JSON.stringify({
      type: 'file',
      format: fmt,
      content: String(content ?? ''),
    }),
  });
  if (!resp.ok) {
    const body = await resp.text().catch(() => '');
    throw new Error(`Failed to upload to Colab '${remotePath}': HTTP ${resp.status} ${body}`);
  }
  const data = await resp.json().catch(() => ({}));
  return {
    ok: true,
    path: data.path || remotePath,
    size: data.size ?? null,
    last_modified: data.last_modified || null,
  };
}

async function jupyterFsDelete({ collectionId, serverId, path: remotePath }) {
  const conn = await resolveServerConnection(collectionId, serverId);
  const encoded = encodeContentsPath(remotePath);
  const resp = await conn.fetchFn(`${conn.baseUrl}/api/contents/${encoded}`, {
    method: 'DELETE',
    headers: conn.headers,
  });
  if (!resp.ok) {
    const body = await resp.text().catch(() => '');
    throw new Error(`Failed to delete Colab path '${remotePath}': HTTP ${resp.status} ${body}`);
  }
  return { ok: true, path: remotePath };
}

// ---------------------------------------------------------------------------
// JSON-RPC Dispatcher
// ---------------------------------------------------------------------------

async function handleRequest(method, params) {
  switch (method) {
    case 'host/ping':
      return { ok: true, node: process.version };
    case 'ext/activate':
      return await activateExtension(params || {});
    case 'ext/executeCommand': {
      const fn = registeredCommands.get(params.command);
      if (!fn) throw new Error(`Unknown extension command: ${params.command}`);
      const res = await withAutoPick(params.autoPick, () => fn(...(params.args || [])));
      if (params.command === 'colab.removeServer') {
        await pruneStaleKernels();
      }
      return { result: res === undefined ? null : res };
    }
    case 'ext/handleUri': {
      const uri = Uri.parse(params.uri);
      for (const h of uriHandlers) {
        if (typeof h.handleUri === 'function') await h.handleUri(uri);
      }
      return { ok: true };
    }
    case 'jupyter/status':
      return await getColabStatus();
    case 'jupyter/evictServer':
      return evictServerCache(params || {});
    case 'jupyter/list':
      return await listJupyterServersAndCommands();
    case 'jupyter/runCommand':
      return await runJupyterProviderCommand(params || {});
    case 'jupyter/executeCell':
      executeExtensionCell(params || {});
      return { started: true };
    case 'jupyter/executeSync':
      return await executeJupyterSync(params || {});
    case 'jupyter/jobStatus':
      return getBackgroundJobStatus(params || {});
    case 'jupyter/interrupt':
      return await kernelLifecycleOp('interrupt', params || {});
    case 'jupyter/restart':
      return await kernelLifecycleOp('restart', params || {});
    case 'jupyter/fsList':
      return await jupyterFsList(params || {});
    case 'jupyter/fsRead':
      return await jupyterFsRead(params || {});
    case 'jupyter/fsWrite':
      return await jupyterFsWrite(params || {});
    case 'jupyter/fsDelete':
      return await jupyterFsDelete(params || {});
    default:
      throw new Error(`Unknown RPC method: ${method}`);
  }
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', async (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  let msg;
  try {
    msg = JSON.parse(trimmed);
  } catch (_) {
    return;
  }
  if (msg.id !== undefined && msg.method === undefined) {
    const pending = pendingHostReqs.get(msg.id);
    if (pending) {
      pendingHostReqs.delete(msg.id);
      if (msg.error) pending.reject(new Error(msg.error.message || String(msg.error)));
      else pending.resolve(msg.result);
    }
    return;
  }
  if (msg.method) {
    try {
      const result = await handleRequest(msg.method, msg.params);
      if (msg.id !== undefined) {
        sendRaw({ jsonrpc: '2.0', id: msg.id, result });
      }
    } catch (err) {
      if (msg.id !== undefined) {
        sendRaw({
          jsonrpc: '2.0',
          id: msg.id,
          error: { code: -32000, message: err && err.message ? err.message : String(err) },
        });
      }
    }
  }
});

sendNotify('host/ready', { node: process.version });
