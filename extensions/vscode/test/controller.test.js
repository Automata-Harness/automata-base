// SPDX-License-Identifier: MIT OR Apache-2.0
'use strict';

const assert = require('node:assert/strict');
const path = require('node:path');
const test = require('node:test');

const { createController } = require('../src/controller');
const { renderDiffHtml, renderPanelHtml } = require('../src/webview');
const helpers = require('./helpers');
const { createMockVscode } = require('./mock_vscode');

const SECRET = 'canary-extension-secret-xyz';

function deferred() {
  let resolve;
  const promise = new Promise((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

test('webview rendering escapes untrusted text and blocks scripts', () => {
  const html = renderPanelHtml(
    {
      title: '<script>alert(1)</script>',
      session: 'sess_x',
      status: 'running',
      stop: null,
      items: [
        { kind: 'user', text: '<img src=x onerror=alert(1)>' },
        { kind: 'assistant', text: 'answer <b>bold</b>' },
        { kind: 'tool', tool: 'repl', status: 'ok', summary: 'a & b' },
        { kind: 'diff', path: '<bad>.py', created: true, hunkCount: 1 },
        { kind: 'error', code: 'x', message: '<svg>' },
      ],
      diffs: [],
      pendingPermissions: [{ ask: 'perm_1', action: 'fs.write', resource: '<b>src</b>' }],
      pendingAsks: [{ prompt: '<i>choose</i>', options: ['<yes>'] }],
      trust: null,
    },
    { nonce: 'abc' },
  );
  assert.equal(html.includes('<script>alert'), false);
  assert.equal(html.includes('<img'), false);
  assert.equal(html.includes('<b>bold</b>'), false);
  assert.match(html, /&lt;script&gt;alert\(1\)&lt;\/script&gt;/);
  assert.match(html, /default-src &#39;none&#39;; style-src &#39;nonce-abc&#39;;/);
  assert.match(html, /script-src &#39;none&#39;/);
  assert.match(html, /never approves automatically/);
  assert.equal(html.includes('<button'), false);
  const diff = renderDiffHtml(
    { path: '<x>.py', hunks: [{ line: 1, removed: ['<old>'], added: ['<new>'] }] },
    { nonce: 'n' },
  );
  assert.equal(diff.includes('<x>.py'), false);
  assert.equal(diff.includes('<old>'), false);
  assert.match(diff, /&lt;x&gt;\.py/);
  assert.match(diff, /<span class="del">-&lt;old&gt;/);
});

test('controller streams, prompts approvals, selection, diffs, terminal and diagnostics', async (t) => {
  const tmp = helpers.makeTempDir();
  const workspace = path.join(tmp, 'workspace');
  const socketPath = helpers.writeWorkspaceConfig(workspace, path.join(tmp, 'state'));
  const logPath = path.join(tmp, 'daemon-requests.jsonl');
  const daemon = await helpers.startFakeDaemon({ socketPath, logPath });
  t.after(() => daemon.stop());
  const { vscode, state } = createMockVscode(workspace);
  const context = { subscriptions: [] };
  const controller = createController(vscode, context, { secrets: [SECRET] });
  t.after(() => controller.dispose());
  assert.equal(state.commands.size, 8);

  await state.commands.get('replen.openPanel')();
  await helpers.waitFor(() => controller.session && controller.session.attached);
  assert.equal(state.panels.length, 1);
  assert.match(state.panels[0].webview.html, /Fixture session/);
  assert.equal(
    state.output.lines.some((line) => line.includes('protocol 1.1')),
    true,
  );

  const firstPermission = deferred();
  state.warningQueue.push(() => firstPermission.promise);
  state.inputQueue.push(() => Promise.resolve('first task'));
  await state.commands.get('replen.sendPrompt')();
  await helpers.waitFor(() => state.output.lines.some((line) => line.includes('connected')));
  await helpers.waitFor(() => controller.prompting.size === 1);
  const permissionWarning = state.warningQueue.length === 0;
  assert.equal(permissionWarning, true);
  const loggedBefore = helpers.readJsonLines(logPath);
  assert.equal(
    loggedBefore.some((entry) => entry.method === 'permissions.answer'),
    false,
  );
  firstPermission.resolve('Allow once');
  await helpers.waitFor(() => controller.session.status === 'finished');
  const permissionLog = helpers
    .readJsonLines(logPath)
    .find((entry) => entry.method === 'permissions.answer');
  assert.deepEqual(permissionLog.params, { ask: 'perm_1', answer: 'allow_once' });
  assert.match(state.panels[0].webview.html, /Working done/);
  assert.match(state.panels[0].webview.html, /src\/demo\.py/);

  const dismissed = deferred();
  state.warningQueue.push(() => dismissed.promise);
  state.inputQueue.push(() => Promise.resolve('second task'));
  await state.commands.get('replen.sendPrompt')();
  await helpers.waitFor(() => controller.prompting.size === 1);
  dismissed.resolve(undefined);
  await helpers.waitFor(() => state.output.lines.some((line) => line.includes('left unanswered')));
  assert.equal(
    helpers.readJsonLines(logPath).filter((entry) => entry.method === 'permissions.answer').length,
    1,
    'dismissing a permission prompt must not answer it',
  );
  await controller.session.answerPermission('perm_1', 'deny');
  await helpers.waitFor(() => controller.session.status === 'finished');

  state.quickPickQueue.push(({ items }) =>
    Promise.resolve(items.find((item) => item.label === 'yes')),
  );
  state.inputQueue.push(() => Promise.resolve('ASK now'));
  await state.commands.get('replen.sendPrompt')();
  await helpers.waitFor(() =>
    helpers.readJsonLines(logPath).some((entry) => entry.method === 'ask.answer'),
  );
  const askAnswer = helpers.readJsonLines(logPath).find((entry) => entry.method === 'ask.answer');
  assert.deepEqual(askAnswer.params.answer, { index: 0 });
  await helpers.waitFor(() => controller.session.status === 'finished');

  state.warningQueue.push(() => Promise.resolve('Deny'));
  state.inputQueue.push(() => Promise.resolve('Review the selected code.'));
  state.activeTextEditor = {
    selection: { isEmpty: false, start: { line: 1 }, end: { line: 1 } },
    document: {
      uri: { fsPath: path.join(workspace, 'src', 'app.py') },
      fileName: path.join(workspace, 'src', 'app.py'),
      languageId: 'python',
      getText(selection) {
        return selection ? 'const ' + SECRET + ' = 1;' : 'const ' + SECRET + ' = 1;\n';
      },
    },
  };
  await state.commands.get('replen.askSelection')();
  await helpers.waitFor(
    () =>
      helpers.readJsonLines(logPath).filter((entry) => entry.method === 'session.prompt').length >=
      4,
  );
  const selectionPrompt = helpers
    .readJsonLines(logPath)
    .filter((entry) => entry.method === 'session.prompt')
    .at(-1);
  assert.match(selectionPrompt.params.text, /UNTRUSTED_FILE_CONTEXT/);
  assert.match(selectionPrompt.params.text, /src\/app\.py/);
  assert.match(selectionPrompt.params.text, new RegExp(SECRET));
  await helpers.waitFor(() => controller.session.status === 'finished');
  assert.equal(
    state.output.lines.some((line) => line.includes(SECRET)),
    false,
  );
  assert.equal(state.panels[0].webview.html.includes(SECRET), false);
  assert.equal(state.panels[0].webview.html.includes('[REDACTED]'), true);

  const diffPanel = await state.commands.get('replen.openDiff')();
  assert.match(diffPanel.title, /src\/demo\.py/);
  assert.match(diffPanel.webview.html, /script-src 'none'/);
  assert.match(diffPanel.webview.html, /new = 2/);

  state.inputQueue.push(() => Promise.resolve('fix "quotes"'));
  await state.commands.get('replen.runInTerminal')();
  assert.equal(state.terminals.length, 1);
  assert.equal(state.terminals[0].shown, true);
  assert.match(state.terminals[0].sent[0], /^replen run 'fix "quotes"' --root '/);
  assert.match(state.terminals[0].sent[0], /--output stream-json$/);
  assert.equal(state.terminals[0].sent[0].includes(SECRET), false);

  await state.commands.get('replen.showDiagnostics')();
  assert.equal(state.output.shown, true);
  const diagnostics = state.output.lines.join('\n');
  assert.match(diagnostics, /socket: /);
  assert.match(diagnostics, /session: sess_/);
  assert.match(diagnostics, /protocol: 1\.1/);
  assert.equal(diagnostics.includes(SECRET), false);
});

test('controller trust review requires an explicit modal choice and selection', async (t) => {
  const tmp = helpers.makeTempDir();
  const workspace = path.join(tmp, 'workspace');
  const socketPath = helpers.writeWorkspaceConfig(workspace, path.join(tmp, 'state'));
  const logPath = path.join(tmp, 'daemon-requests.jsonl');
  const daemon = await helpers.startFakeDaemon({ socketPath, logPath });
  t.after(() => daemon.stop());
  const { vscode, state } = createMockVscode(workspace);
  const controller = createController(vscode, { subscriptions: [] }, { secrets: [SECRET] });
  t.after(() => controller.dispose());
  state.warningQueue.push(({ message, options, items }) => {
    assert.match(message, /Review workspace trust/);
    assert.equal(options.modal, true);
    assert.deepEqual(items, ['Review decisions', 'Cancel']);
    return Promise.resolve('Review decisions');
  });
  state.quickPickQueue.push(({ items, options }) => {
    assert.equal(options.canPickMany, true);
    assert.equal(items.length, 1);
    return Promise.resolve(items.filter((item) => item.artifact === 'workflow:board'));
  });
  await state.commands.get('replen.reviewTrust')();
  const requests = helpers
    .readJsonLines(logPath)
    .filter((entry) => entry.method === 'workspace.trust.request');
  assert.equal(requests.length, 2);
  assert.deepEqual(requests[1].params.answers, [
    { artifact: 'workflow:board', accept: true, hash: 'abc123' },
  ]);
  assert.equal(
    state.output.lines.some((line) => line.includes('workspace trust answers submitted')),
    true,
  );

  state.warningQueue.push(() => Promise.resolve('Cancel'));
  await state.commands.get('replen.reviewTrust')();
  const afterCancel = helpers
    .readJsonLines(logPath)
    .filter((entry) => entry.method === 'workspace.trust.request');
  assert.equal(afterCancel.length, 3);
  assert.equal(afterCancel.filter((entry) => entry.params.answers !== undefined).length, 1);
});
