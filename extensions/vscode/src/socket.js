// SPDX-License-Identifier: MIT OR Apache-2.0
'use strict';

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const SOCKET_NAME = 'replen.sock';
const SOCKET_PATH_LIMIT = 107;

/** Expand a leading ~/ using the supplied home directory. */
function expandTilde(value, home) {
  if (value === '~') return home;
  if (value.startsWith('~/')) return path.join(home, value.slice(2));
  return value;
}

/**
 * Read [workspace].state_dir from one TOML layer without a TOML dependency.
 * Only the single string key is needed for socket discovery; malformed lines
 * are ignored rather than treated as configuration.
 */
function parseStateDir(text) {
  let section = '';
  let value = null;
  for (const rawLine of String(text).split(/\r?\n/)) {
    const line = rawLine.replace(/#.*$/, '').trim();
    if (!line) continue;
    const header = line.match(/^\[([^\]]+)\]$/);
    if (header) {
      section = header[1].trim();
      continue;
    }
    if (section !== 'workspace') continue;
    const match = line.match(/^state_dir\s*=\s*("(?:[^"\\]|\\.)*"|'(?:[^']*)')$/);
    if (!match) continue;
    try {
      value = JSON.parse(match[1].replace(/^'|'$/g, '"'));
    } catch {
      value = null;
    }
  }
  return value;
}

function candidateLayers(workspaceRoot, home, env) {
  const layers = [];
  const globalDir = env.REPLEN_HOME ? path.resolve(env.REPLEN_HOME) : path.join(home, '.replen');
  layers.push(path.join(globalDir, 'config.toml'));
  if (workspaceRoot) {
    const root = path.resolve(workspaceRoot);
    const ancestors = [];
    let current = path.dirname(root);
    while (true) {
      ancestors.push(path.join(current, '.replen', 'config.toml'));
      const parent = path.dirname(current);
      if (parent === current) break;
      current = parent;
    }
    ancestors.reverse();
    layers.push(...ancestors);
    layers.push(path.join(root, '.replen', 'config.toml'));
  }
  return layers;
}

/**
 * Resolve the daemon socket for a workspace.
 * Precedence: explicit override, REPLEN_SOCKET, workspace/ancestor/global
 * [workspace] state_dir layers, then the daemon default state directory.
 */
function discoverSocketPath(options = {}) {
  const env = options.env || process.env;
  const home = options.homedir || env.HOME || os.homedir();
  const workspaceRoot = options.workspaceRoot || '';
  const override = options.override || env.REPLEN_SOCKET || '';
  if (override) {
    return { socketPath: path.resolve(expandTilde(override, home)), source: 'override' };
  }
  let stateDir = null;
  let source = 'default';
  for (const layerPath of candidateLayers(workspaceRoot, home, env)) {
    let text;
    try {
      text = fs.readFileSync(layerPath, 'utf8');
    } catch {
      continue;
    }
    const parsed = parseStateDir(text);
    if (parsed) {
      stateDir = parsed;
      source = layerPath;
    }
  }
  if (!stateDir && env.REPLEN_STATE_DIR) {
    stateDir = env.REPLEN_STATE_DIR;
    source = 'REPLEN_STATE_DIR';
  }
  if (!stateDir) {
    stateDir = path.join('~', '.local', 'state', 'replen');
  }
  const expanded = expandTilde(stateDir, home);
  const base = path.isAbsolute(expanded)
    ? expanded
    : path.resolve(workspaceRoot || process.cwd(), expanded);
  return { socketPath: path.join(base, 'run', SOCKET_NAME), source };
}

function validateSocketPath(socketPath) {
  const bytes = Buffer.byteLength(socketPath, 'utf8');
  if (bytes > SOCKET_PATH_LIMIT) {
    throw new Error(
      'socket path is ' +
        bytes +
        ' bytes, over the kernel ' +
        SOCKET_PATH_LIMIT +
        '-byte limit: pass replen.socketPath or move workspace.state_dir',
    );
  }
  return socketPath;
}

module.exports = {
  SOCKET_NAME,
  SOCKET_PATH_LIMIT,
  discoverSocketPath,
  expandTilde,
  parseStateDir,
  validateSocketPath,
};
