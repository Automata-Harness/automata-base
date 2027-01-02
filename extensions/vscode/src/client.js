// SPDX-License-Identifier: MIT OR Apache-2.0
'use strict';

const { EventEmitter } = require('node:events');
const net = require('node:net');

const PROTOCOL_VERSION = '1.1';
const MAX_FRAME_BYTES = 1024 * 1024;
const TOKEN_PATTERNS = [
  /github_pat_[A-Za-z0-9_]{20,}/g,
  /gh[pousr]_[A-Za-z0-9_]{10,}/g,
  /glpat-[A-Za-z0-9_\-]{10,}/g,
  /Bearer\s+[A-Za-z0-9._~+/=-]{8,}/g,
];

/** Redact resolved secrets and common token shapes before display/logging. */
function redactText(value, secrets = []) {
  let text = String(value);
  for (const secret of secrets) {
    if (typeof secret === 'string' && secret.length >= 4) {
      text = text.split(secret).join('[REDACTED]');
    }
  }
  for (const pattern of TOKEN_PATTERNS) {
    text = text.replace(pattern, '[REDACTED]');
  }
  return text;
}

class RpcError extends Error {
  constructor(code, message, data) {
    super(redactText(message || 'JSON-RPC error'));
    this.name = 'RpcError';
    this.code = code;
    this.data = data;
  }
}

class ReplenRpcConnection extends EventEmitter {
  constructor(options = {}) {
    super();
    this.socketPath = options.socketPath;
    this.timeoutMs = options.timeoutMs || 30000;
    this.maxFrameBytes = options.maxFrameBytes || MAX_FRAME_BYTES;
    this.secrets = (options.secrets || []).filter(Boolean);
    this.socket = null;
    this.buffer = Buffer.alloc(0);
    this.nextId = 1;
    this.pending = new Map();
    this.closed = false;
    this.server = null;
    this.protocol = null;
    this.features = [];
    this.cursor = 0;
  }

  connect() {
    return new Promise((resolve, reject) => {
      if (!this.socketPath) {
        reject(new Error('socket path is required'));
        return;
      }
      const socket = net.createConnection({ path: this.socketPath });
      this.socket = socket;
      let settled = false;
      const timer = setTimeout(() => {
        if (!settled) {
          settled = true;
          socket.destroy();
          reject(new Error('timed out connecting to ' + this.socketPath));
        }
      }, this.timeoutMs);
      socket.once('connect', () => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(this);
      });
      socket.once('error', (error) => {
        if (!settled) {
          settled = true;
          clearTimeout(timer);
          reject(new Error(redactText('connection failed: ' + error.message, this.secrets)));
        }
      });
      socket.on('data', (chunk) => this._onData(chunk));
      socket.on('error', (error) => {
        this.emit('transportError', new Error(redactText(error.message, this.secrets)));
      });
      socket.on('close', () => this._onClose());
    });
  }

  _write(message) {
    if (!this.socket || this.closed) {
      throw new Error('daemon connection is closed');
    }
    const line = JSON.stringify(message);
    if (Buffer.byteLength(line, 'utf8') > this.maxFrameBytes) {
      throw new Error('frame exceeds ' + this.maxFrameBytes + ' bytes');
    }
    if (line.includes('\n') || line.includes('\r')) {
      throw new Error('outgoing frame contains a literal newline');
    }
    this.socket.write(line + '\n');
  }

  _onData(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    while (true) {
      const newline = this.buffer.indexOf(10);
      if (newline === -1) {
        if (this.buffer.length > this.maxFrameBytes) {
          this.emit('protocolError', new Error('frame exceeds ' + this.maxFrameBytes + ' bytes'));
          this.close();
        }
        return;
      }
      if (newline > this.maxFrameBytes) {
        this.emit('protocolError', new Error('frame exceeds ' + this.maxFrameBytes + ' bytes'));
        this.close();
        return;
      }
      const line = this.buffer.subarray(0, newline).toString('utf8');
      this.buffer = this.buffer.subarray(newline + 1);
      if (!line.trim()) continue;
      let message;
      try {
        message = JSON.parse(line);
      } catch {
        this.emit('protocolError', new Error('daemon sent non-JSON frame'));
        continue;
      }
      this._dispatch(message);
    }
  }

  _dispatch(message) {
    if (!message || typeof message !== 'object' || Array.isArray(message)) {
      this.emit('protocolError', new Error('daemon sent a non-object frame'));
      return;
    }
    if (message.jsonrpc !== '2.0') {
      this.emit('protocolError', new Error('daemon frame is not JSON-RPC 2.0'));
      return;
    }
    if (message.method === 'event' && message.id === undefined) {
      if (message.params && typeof message.params === 'object') {
        if (typeof message.params.seq === 'number') this.cursor = message.params.seq;
        this.emit('event', message.params);
      }
      return;
    }
    if (message.id === undefined) {
      this.emit('notification', message);
      return;
    }
    const pending = this.pending.get(message.id);
    if (!pending) {
      this.emit('protocolError', new Error('response for unknown request id'));
      return;
    }
    this.pending.delete(message.id);
    clearTimeout(pending.timer);
    if (message.error) {
      const error = message.error;
      const dataText =
        error.data === undefined ? undefined : redactText(JSON.stringify(error.data), this.secrets);
      pending.reject(
        new RpcError(error.code, redactText(error.message || '', this.secrets), dataText),
      );
    } else if ('result' in message) {
      pending.resolve(message.result);
    } else {
      pending.reject(new RpcError(-32603, 'response has neither result nor error'));
    }
  }

  _onClose() {
    if (this.closed) return;
    this.closed = true;
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer);
      pending.reject(new Error('daemon connection closed'));
    }
    this.pending.clear();
    this.emit('close');
  }

  request(method, params, options = {}) {
    if (!this.socket || this.closed) {
      return Promise.reject(new Error('daemon connection is closed'));
    }
    const id = this.nextId++;
    const message = { jsonrpc: '2.0', id, method };
    if (params !== undefined) message.params = params;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error('request ' + method + ' timed out'));
      }, options.timeoutMs || this.timeoutMs);
      this.pending.set(id, { resolve, reject, timer, method });
      try {
        this._write(message);
      } catch (error) {
        clearTimeout(timer);
        this.pending.delete(id);
        reject(error);
      }
    });
  }

  async hello(clientInfo = {}) {
    const result = await this.request('hello', {
      protocol: PROTOCOL_VERSION,
      client: {
        name: clientInfo.name || 'replen-vscode',
        version: clientInfo.version || '0.1.0',
      },
      features: ['event.cursor', 'event.filter', 'session.multiplex'],
    });
    if (!result || result.protocol !== PROTOCOL_VERSION) {
      throw new RpcError(
        'protocol.version_mismatch',
        'daemon speaks protocol ' +
          (result && result.protocol) +
          ', client requires ' +
          PROTOCOL_VERSION,
      );
    }
    const offered = Array.isArray(result.features) ? result.features : [];
    const wanted = new Set(['event.cursor', 'event.filter', 'session.multiplex']);
    this.features = offered.filter((feature) => wanted.has(feature));
    this.server = result.server || null;
    this.protocol = result.protocol;
    return result;
  }

  subscribe(from, sessions) {
    const params = {};
    if (Number.isInteger(from) && from >= 0) params.from = from;
    if (Array.isArray(sessions)) params.sessions = sessions;
    return this.request('subscribe', params);
  }

  sessionCreate(title) {
    const params = {};
    if (title) params.title = title;
    return this.request('session.create', params);
  }

  sessionEnsure() {
    return this.request('session.ensure', {});
  }

  sessionList() {
    return this.request('session.list', {});
  }

  sessionResume(session) {
    return this.request('session.resume', { session });
  }

  sessionPrompt(session, text) {
    return this.request('session.prompt', { session, text });
  }

  sessionCancel(session, run) {
    const params = { session };
    if (run) params.run = run;
    return this.request('session.cancel', params);
  }

  permissionsAnswer(ask, answer) {
    const allowed = new Set([
      'allow_once',
      'allow_session',
      'allow_workspace',
      'allow_global',
      'deny',
    ]);
    if (!allowed.has(answer)) throw new Error('invalid permission answer: ' + answer);
    return this.request('permissions.answer', { ask, answer });
  }

  askAnswer(session, question, answer) {
    return this.request('ask.answer', { session, question, answer });
  }

  trustRequest(answers) {
    const params = {};
    if (Array.isArray(answers) && answers.length > 0) params.answers = answers;
    return this.request('workspace.trust.request', params);
  }

  close() {
    this.closed = true;
    if (this.socket) this.socket.destroy();
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer);
      pending.reject(new Error('daemon connection closed'));
    }
    this.pending.clear();
  }
}

module.exports = {
  ReplenRpcConnection,
  MAX_FRAME_BYTES,
  PROTOCOL_VERSION,
  RpcError,
  redactText,
};
