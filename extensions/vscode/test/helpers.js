// SPDX-License-Identifier: MIT OR Apache-2.0
'use strict';

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const FAKE_DAEMON = path.resolve(__dirname, '..', '..', 'shared', 'fake_daemon.py');

function makeTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix || 'replen-vscode-'));
}

function writeWorkspaceConfig(root, stateDir) {
  const layer = path.join(root, '.replen');
  fs.mkdirSync(layer, { recursive: true });
  fs.writeFileSync(
    path.join(layer, 'config.toml'),
    '[workspace]\nstate_dir = ' + JSON.stringify(stateDir) + '\n',
  );
  return path.join(stateDir, 'run', 'replen.sock');
}

function startFakeDaemon(options) {
  const socketPath = options.socketPath;
  const logPath = options.logPath;
  fs.mkdirSync(path.dirname(socketPath), { recursive: true });
  fs.mkdirSync(path.dirname(logPath), { recursive: true });
  const args = [FAKE_DAEMON, '--socket', socketPath, '--log', logPath];
  const child = spawn('python3', args, { stdio: ['ignore', 'pipe', 'pipe'] });
  return new Promise((resolve, reject) => {
    let stdout = '';
    let stderr = '';
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      reject(new Error('fake daemon did not become ready: ' + stderr));
    }, 5000);
    child.stdout.on('data', (chunk) => {
      stdout += chunk.toString('utf8');
      if (stdout.includes('READY')) {
        clearTimeout(timer);
        resolve({
          child,
          async stop() {
            if (child.exitCode !== null) return;
            child.kill('SIGTERM');
            await new Promise((done) => {
              const killTimer = setTimeout(() => {
                child.kill('SIGKILL');
                done();
              }, 1000);
              child.once('exit', () => {
                clearTimeout(killTimer);
                done();
              });
            });
          },
        });
      }
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk.toString('utf8');
    });
    child.once('exit', (code) => {
      if (code !== null && code !== 0) {
        clearTimeout(timer);
        reject(new Error('fake daemon exited ' + code + ': ' + stderr));
      }
    });
  });
}

function readJsonLines(file) {
  if (!fs.existsSync(file)) return [];
  return fs
    .readFileSync(file, 'utf8')
    .split('\n')
    .filter((line) => line.trim())
    .map((line) => JSON.parse(line));
}

function waitFor(predicate, options = {}) {
  const timeoutMs = options.timeoutMs || 4000;
  const intervalMs = options.intervalMs || 10;
  const started = Date.now();
  return new Promise((resolve, reject) => {
    const check = () => {
      try {
        const value = predicate();
        if (value) {
          resolve(value);
          return;
        }
      } catch (error) {
        reject(error);
        return;
      }
      if (Date.now() - started > timeoutMs) {
        reject(new Error('timed out waiting for condition'));
        return;
      }
      setTimeout(check, intervalMs);
    };
    check();
  });
}

module.exports = {
  FAKE_DAEMON,
  makeTempDir,
  readJsonLines,
  startFakeDaemon,
  waitFor,
  writeWorkspaceConfig,
};
