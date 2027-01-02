// SPDX-License-Identifier: MIT OR Apache-2.0
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');

const { ReplenRpcConnection, redactText } = require('../src/client');
const { ReplenIdeSession, formatFileContext, renderDiffText } = require('../src/adapter');
const { discoverSocketPath, parseStateDir, validateSocketPath } = require('../src/socket');
const helpers = require('./helpers');

test('socket discovery follows layers, overrides and the path limit', () => {
  const tmp = helpers.makeTempDir();
  const workspace = path.join(tmp, 'workspace');
  const parentLayer = path.join(tmp, '.replen');
  fs.mkdirSync(parentLayer, { recursive: true });
  fs.writeFileSync(
    path.join(parentLayer, 'config.toml'),
    '[workspace]\nstate_dir = ' + JSON.stringify(path.join(tmp, 'parent-state')) + '\n',
  );
  fs.mkdirSync(path.join(workspace, '.replen'), { recursive: true });
  fs.writeFileSync(
    path.join(workspace, '.replen', 'config.toml'),
    '[workspace]\nstate_dir = "~/custom-state"\n',
  );
  const discovered = discoverSocketPath({
    workspaceRoot: workspace,
    homedir: tmp,
    env: { HOME: tmp },
  });
  assert.equal(discovered.socketPath, path.join(tmp, 'custom-state', 'run', 'replen.sock'));
  assert.match(discovered.source, /workspace/);
  const override = discoverSocketPath({
    workspaceRoot: workspace,
    override: '/tmp/explicit.sock',
    homedir: tmp,
    env: {},
  });
  assert.equal(override.socketPath, '/tmp/explicit.sock');
  assert.equal(override.source, 'override');
  const envOverride = discoverSocketPath({
    workspaceRoot: workspace,
    env: { REPLEN_SOCKET: '/tmp/env.sock', HOME: tmp },
  });
  assert.equal(envOverride.socketPath, '/tmp/env.sock');
  assert.equal(parseStateDir("[workspace]\nstate_dir = '/srv/state'\n"), '/srv/state');
  assert.throws(() => validateSocketPath('/' + 'a'.repeat(120)));
});

test('headless fixture streams deltas, tool output, diff and permission approval', async (t) => {
  const tmp = helpers.makeTempDir();
  const workspace = path.join(tmp, 'workspace');
  const socketPath = helpers.writeWorkspaceConfig(workspace, path.join(tmp, 'state'));
  const logPath = path.join(tmp, 'daemon-requests.jsonl');
  const daemon = await helpers.startFakeDaemon({ socketPath, logPath });
  t.after(() => daemon.stop());
  const discovered = discoverSocketPath({
    workspaceRoot: workspace,
    homedir: tmp,
    env: { HOME: tmp },
  });
  assert.equal(discovered.socketPath, socketPath);
  const client = new ReplenRpcConnection({ socketPath: discovered.socketPath });
  const adapter = new ReplenIdeSession({ client });
  await adapter.initialize({ name: 'replen-vscode-test', version: '0.1.0' });
  assert.equal(client.protocol, '1.1');
  assert.deepEqual(client.features, ['event.cursor', 'event.filter', 'session.multiplex']);
  const attached = await adapter.attach();
  assert.equal(attached.session, 'sess_0000000000000000000000000a');
  assert.equal(adapter.title, 'Fixture session');
  await adapter.sendPrompt('fix the demo bug');
  await helpers.waitFor(() => adapter.pendingPermissions.size === 1);
  const pending = adapter.pendingPermissions.get('perm_1');
  assert.equal(pending.action, 'fs.write');
  assert.equal(pending.resource, 'src/demo.py');
  assert.equal(adapter.diffs.length, 1);
  assert.equal(adapter.diffs[0].path, 'src/demo.py');
  assert.deepEqual(adapter.diffs[0].hunks[0].removed, ['old = 1']);
  assert.match(renderDiffText(adapter.diffs[0]), /\+new = 2/);
  assert.ok(
    adapter.items.some((item) => item.kind === 'tool' && item.summary.includes('stdout=hi')),
  );
  const before = helpers.readJsonLines(logPath);
  assert.equal(
    before.some((entry) => entry.method === 'permissions.answer'),
    false,
    'permission must not be auto-answered',
  );
  await adapter.answerPermission('perm_1', 'once');
  await helpers.waitFor(() => adapter.status === 'finished');
  assert.equal(adapter.stop, 'stop.answer');
  const after = helpers.readJsonLines(logPath);
  const answer = after.find((entry) => entry.method === 'permissions.answer');
  assert.deepEqual(answer.params, { ask: 'perm_1', answer: 'allow_once' });
  const assistant = adapter.items
    .filter((item) => item.kind === 'assistant')
    .map((item) => item.text)
    .join('');
  assert.equal(assistant, 'Working done');
  await adapter.sendPrompt('second pass');
  await helpers.waitFor(() => adapter.pendingPermissions.size === 1);
  await adapter.answerPermission('perm_1', 'deny');
  await helpers.waitFor(() => adapter.stop === 'stop.cancelled');
  assert.equal(
    helpers
      .readJsonLines(logPath)
      .filter((entry) => entry.method === 'permissions.answer')
      .at(-1).params.answer,
    'deny',
  );
  client.close();
});

test('ask questions require an explicit host answer and validate shape', async (t) => {
  const tmp = helpers.makeTempDir();
  const workspace = path.join(tmp, 'workspace');
  const socketPath = helpers.writeWorkspaceConfig(workspace, path.join(tmp, 'state'));
  const logPath = path.join(tmp, 'daemon-requests.jsonl');
  const daemon = await helpers.startFakeDaemon({ socketPath, logPath });
  t.after(() => daemon.stop());
  const client = new ReplenRpcConnection({ socketPath });
  const adapter = new ReplenIdeSession({ client });
  await adapter.initialize();
  await adapter.attach();
  await adapter.sendPrompt('ASK me');
  await helpers.waitFor(() => adapter.pendingAsks.size === 1);
  const question = adapter.pendingAsks.get('ask_1');
  assert.equal(question.prompt, 'Which option?');
  assert.deepEqual(question.options, ['yes', 'no']);
  await assert.rejects(() => adapter.answerAsk('ask_1', { index: 0, decline: true }));
  await assert.rejects(() => adapter.answerAsk('missing', { index: 0 }));
  await adapter.answerAsk('ask_1', { index: 0 });
  await helpers.waitFor(() => adapter.status === 'finished');
  const requests = helpers.readJsonLines(logPath);
  const ask = requests.find((entry) => entry.method === 'ask.answer');
  assert.deepEqual(ask.params, {
    session: 'sess_0000000000000000000000000a',
    question: 'ask_1',
    answer: { index: 0 },
  });
  client.close();
});

test('file context is bounded, escaped as untrusted and carried in the prompt', async (t) => {
  assert.equal(formatFileContext({ path: '../escape', content: 'x' }), '');
  assert.equal(formatFileContext({ path: '/abs', content: 'x' }), '');
  const context = formatFileContext({
    path: 'src/app.py',
    languageId: 'python',
    content: 'line1\nline2\nline3',
    selection: { text: 'line2', startLine: 2, endLine: 2 },
  });
  assert.match(context, /UNTRUSTED_FILE_CONTEXT/);
  assert.match(context, /src\/app\.py/);
  assert.match(context, /selected text lines 2-2/);
  assert.match(context, /line2/);
  const tmp = helpers.makeTempDir();
  const workspace = path.join(tmp, 'workspace');
  const socketPath = helpers.writeWorkspaceConfig(workspace, path.join(tmp, 'state'));
  const logPath = path.join(tmp, 'daemon-requests.jsonl');
  const daemon = await helpers.startFakeDaemon({ socketPath, logPath });
  t.after(() => daemon.stop());
  const client = new ReplenRpcConnection({ socketPath });
  const adapter = new ReplenIdeSession({ client });
  await adapter.initialize();
  await adapter.attach();
  await adapter.sendPrompt('explain', {
    path: 'src/app.py',
    languageId: 'python',
    content: 'line1\nline2',
    selection: { text: 'line2', startLine: 2, endLine: 2 },
  });
  await helpers.waitFor(() => adapter.pendingPermissions.size === 1);
  const prompt = helpers.readJsonLines(logPath).find((entry) => entry.method === 'session.prompt');
  assert.match(prompt.params.text, /UNTRUSTED_FILE_CONTEXT/);
  assert.match(prompt.params.text, /line2/);
  assert.ok(prompt.params.text.endsWith('explain'));
  await adapter.answerPermission('perm_1', 'deny');
  client.close();
});

test('trust requests and client errors keep secrets out of RPC text', async (t) => {
  const tmp = helpers.makeTempDir();
  const workspace = path.join(tmp, 'workspace');
  const socketPath = helpers.writeWorkspaceConfig(workspace, path.join(tmp, 'state'));
  const logPath = path.join(tmp, 'daemon-requests.jsonl');
  const daemon = await helpers.startFakeDaemon({ socketPath, logPath });
  t.after(() => daemon.stop());
  const secret = 'canary-secret-zzz999';
  const client = new ReplenRpcConnection({ socketPath, secrets: [secret] });
  const adapter = new ReplenIdeSession({ client, secrets: [secret] });
  await adapter.initialize();
  await adapter.attach();
  const view = await adapter.requestTrust();
  assert.equal(view.delta.length, 1);
  assert.equal(view.delta[0].risk, 'carries 2 commands');
  assert.equal(
    helpers.readJsonLines(logPath).filter((entry) => entry.method === 'workspace.trust.request')
      .length,
    1,
  );
  const answered = await adapter.answerTrust([
    { artifact: 'workflow:board', accept: true, hash: view.delta[0].hash },
  ]);
  assert.equal(answered.pending, false);
  assert.equal(answered.delta.length, 0);
  const trustRequests = helpers
    .readJsonLines(logPath)
    .filter((entry) => entry.method === 'workspace.trust.request');
  assert.deepEqual(trustRequests.at(-1).params.answers, [
    { artifact: 'workflow:board', accept: true, hash: 'abc123' },
  ]);
  await assert.rejects(() => adapter.answerTrust([]));
  await assert.rejects(
    () => adapter.answerTrust([{ artifact: 'workflow:board', accept: true, hash: 'stale' }]),
    (error) => error.message === 'stale or malformed trust answer',
  );
  await assert.rejects(
    () => client.request('unsupported-' + secret, {}),
    (error) => !error.message.includes(secret) && error.message.includes('[REDACTED]'),
  );
  assert.equal(
    redactText('Bearer canary-token-value', [secret]).includes('canary-token-value'),
    false,
  );
  client.close();
});
