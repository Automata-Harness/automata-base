// SPDX-License-Identifier: MIT OR Apache-2.0
'use strict';

const { ReplenRpcConnection, redactText } = require('./client');
const { ReplenIdeSession } = require('./adapter');
const { discoverSocketPath, validateSocketPath } = require('./socket');
const { renderDiffHtml, renderPanelHtml } = require('./webview');

function shellQuote(value) {
  const text = String(value);
  if (process.platform === 'win32') {
    return '"' + text.replace(/"/g, '\"') + '"';
  }
  return "'" + text.replace(/'/g, "'\\''") + "'";
}

class ReplenController {
  constructor(vscode, context, deps = {}) {
    this.vscode = vscode;
    this.context = context;
    this.deps = deps;
    this.output = vscode.window.createOutputChannel('Replen');
    this.panel = null;
    this.session = null;
    this.connection = null;
    this.socketPath = '';
    this.prompting = new Set();
    this.disposed = false;
    this.disposables = [];
    this.showWarningMessage =
      deps.showWarningMessage || vscode.window.showWarningMessage.bind(vscode.window);
    this.showQuickPick = deps.showQuickPick || vscode.window.showQuickPick.bind(vscode.window);
    this.showInputBox = deps.showInputBox || vscode.window.showInputBox.bind(vscode.window);
    this.showInformationMessage =
      deps.showInformationMessage || vscode.window.showInformationMessage.bind(vscode.window);
    this.showErrorMessage =
      deps.showErrorMessage || vscode.window.showErrorMessage.bind(vscode.window);
  }

  log(message) {
    const text = redactText(
      message,
      (this.deps.secrets || []).concat(this.deps.extraSecrets || []),
    );
    this.output.appendLine('[' + new Date().toISOString() + '] ' + text);
  }

  workspaceRoot() {
    const folders = this.vscode.workspace && this.vscode.workspace.workspaceFolders;
    if (Array.isArray(folders) && folders.length > 0 && folders[0].uri)
      return folders[0].uri.fsPath || '';
    return '';
  }

  configuration() {
    return this.vscode.workspace.getConfiguration('replen');
  }

  register(command, handler) {
    const disposable = this.vscode.commands.registerCommand(command, async (...args) => {
      try {
        return await handler(...args);
      } catch (error) {
        const message = redactText(
          error && error.message ? error.message : String(error),
          this.deps.secrets || [],
        );
        this.log(command + ' failed: ' + message);
        await this.showErrorMessage('Replen: ' + message);
        return undefined;
      }
    });
    this.disposables.push(disposable);
    if (this.context && Array.isArray(this.context.subscriptions)) {
      this.context.subscriptions.push(disposable);
    }
  }

  async ensureSession() {
    if (this.session && this.session.attached && !this.session.client.closed) return this.session;
    const config = this.configuration();
    const override = config.get('socketPath', '') || '';
    const discovered = (this.deps.discoverSocketPath || discoverSocketPath)({
      workspaceRoot: this.workspaceRoot(),
      override,
      env: this.deps.env || process.env,
    });
    this.socketPath = validateSocketPath(discovered.socketPath);
    const Connection = this.deps.Connection || ReplenRpcConnection;
    const Session = this.deps.IdeSession || ReplenIdeSession;
    const connection = new Connection({
      socketPath: this.socketPath,
      secrets: this.deps.secrets || [],
    });
    const adapter = new Session({ client: connection, secrets: this.deps.secrets || [] });
    adapter.on('update', () => this.renderPanel());
    adapter.on('permissionAsked', (pending) => {
      this.renderPanel();
      this.handlePermission(pending).catch((error) =>
        this.log('permission prompt failed: ' + error.message),
      );
    });
    adapter.on('askAsked', (pending) => {
      this.renderPanel();
      this.handleAsk(pending).catch((error) =>
        this.log('question prompt failed: ' + error.message),
      );
    });
    adapter.on('terminalOutput', (summary) => this.log('tool: ' + summary));
    adapter.on('diff', (diff) => this.log('diff ' + diff.path));
    connection.on('close', () => this.log('daemon connection closed'));
    connection.on('protocolError', (error) => this.log('protocol error: ' + error.message));
    await adapter.initialize({ name: 'replen-vscode', version: '0.1.0' });
    const sessionId = config.get('session', '') || '';
    await adapter.attach(sessionId || undefined);
    this.connection = connection;
    this.session = adapter;
    this.log(
      'connected session ' +
        adapter.session +
        ' via ' +
        this.socketPath +
        ' protocol ' +
        connection.protocol,
    );
    this.renderPanel();
    return adapter;
  }

  ensurePanel() {
    if (this.panel) return this.panel;
    const ViewColumn = (this.vscode.ViewColumn && this.vscode.ViewColumn.Beside) || 2;
    const panel = this.vscode.window.createWebviewPanel('replen.panel', 'Replen', ViewColumn, {
      enableScripts: false,
      retainContextWhenHidden: true,
    });
    panel.onDidDispose(() => {
      this.panel = null;
    });
    this.panel = panel;
    this.renderPanel();
    return panel;
  }

  renderPanel() {
    if (!this.panel) return;
    const snapshot = this.session
      ? this.session.snapshot()
      : {
          title: 'Replen',
          session: null,
          status: 'disconnected',
          items: [],
          diffs: [],
          pendingPermissions: [],
          pendingAsks: [],
          trust: null,
        };
    this.panel.webview.html = renderPanelHtml(snapshot, { nonce: 'replen' });
  }

  async handlePermission(pending) {
    if (this.prompting.has(pending.ask)) return;
    this.prompting.add(pending.ask);
    try {
      const detail =
        'Action: ' +
        pending.action +
        '\nResource: ' +
        pending.resource +
        '\nThis decision is shown by the editor host and is never auto-approved from workspace files.';
      const choice = await this.showWarningMessage(
        'Replen requests permission: ' + pending.action,
        { modal: true, detail },
        'Allow once',
        'Allow session',
        'Deny',
      );
      if (!choice) {
        this.log('permission ' + pending.ask + ' left unanswered');
        return;
      }
      const decision =
        choice === 'Allow once' ? 'once' : choice === 'Allow session' ? 'session' : 'deny';
      await this.session.answerPermission(pending.ask, decision);
      this.log('permission ' + pending.ask + ' answered: ' + decision);
    } finally {
      this.prompting.delete(pending.ask);
    }
  }

  async handleAsk(pending) {
    if (this.prompting.has(pending.question)) return;
    this.prompting.add(pending.question);
    try {
      if (Array.isArray(pending.options) && pending.options.length > 0) {
        const items = pending.options
          .map((label, index) => ({ label, index }))
          .concat([{ label: 'Decline', decline: true }]);
        const picked = await this.showQuickPick(items, {
          placeHolder: pending.prompt,
          ignoreFocusOut: true,
        });
        if (!picked) {
          this.log('question ' + pending.question + ' left unanswered');
          return;
        }
        if (picked.decline) await this.session.answerAsk(pending.question, { decline: true });
        else await this.session.answerAsk(pending.question, { index: picked.index });
      } else {
        const text = await this.showInputBox({ prompt: pending.prompt, ignoreFocusOut: true });
        if (text === undefined) {
          this.log('question ' + pending.question + ' left unanswered');
          return;
        }
        await this.session.answerAsk(pending.question, { text });
      }
    } finally {
      this.prompting.delete(pending.question);
    }
  }

  registerCommands() {
    this.register('replen.openPanel', async () => {
      this.ensurePanel();
      await this.ensureSession();
      return this.panel;
    });
    this.register('replen.sendPrompt', async () => {
      await this.ensureSession();
      this.ensurePanel();
      const text = await this.showInputBox({ prompt: 'Replen prompt', ignoreFocusOut: true });
      if (!text || !text.trim()) return;
      await this.session.sendPrompt(text);
      this.log('prompt sent');
      this.renderPanel();
    });
    this.register('replen.askSelection', async () => {
      const editor = this.vscode.window.activeTextEditor;
      if (!editor || !editor.selection || editor.selection.isEmpty) {
        await this.showInformationMessage('Select code before asking Replen.');
        return;
      }
      const document = editor.document;
      const selected = document.getText(editor.selection);
      if (!selected.trim()) {
        await this.showInformationMessage('The selected text is empty.');
        return;
      }
      const prompt = await this.showInputBox({
        prompt: 'Ask about the selected code',
        value: 'Review the selected code.',
        ignoreFocusOut: true,
      });
      if (!prompt || !prompt.trim()) return;
      await this.ensureSession();
      this.ensurePanel();
      let relative = '';
      try {
        relative = this.vscode.workspace.asRelativePath(document.uri);
      } catch {
        relative = document.fileName || '';
      }
      await this.session.sendPrompt(prompt, {
        path: relative,
        languageId: document.languageId || '',
        content: document.getText(),
        selection: {
          text: selected,
          startLine: editor.selection.start.line + 1,
          endLine: editor.selection.end.line + 1,
        },
      });
      this.log('prompt sent with selection from ' + relative);
      this.renderPanel();
    });
    this.register('replen.cancelRun', async () => {
      if (!this.session) {
        await this.showInformationMessage('Replen is not connected.');
        return;
      }
      await this.session.cancel();
      this.log('cancel requested');
    });
    this.register('replen.openDiff', async () => {
      if (!this.session || this.session.diffs.length === 0) {
        await this.showInformationMessage('No Replen diff is available yet.');
        return;
      }
      const diff = this.session.diffs[this.session.diffs.length - 1];
      const ViewColumn = (this.vscode.ViewColumn && this.vscode.ViewColumn.Beside) || 2;
      const panel = this.vscode.window.createWebviewPanel(
        'replen.diff',
        'Replen Diff: ' + diff.path,
        ViewColumn,
        { enableScripts: false },
      );
      panel.webview.html = renderDiffHtml(diff, { nonce: 'replen' });
      return panel;
    });
    this.register('replen.reviewTrust', async () => {
      await this.ensureSession();
      const view = await this.session.requestTrust();
      if (!view || !Array.isArray(view.delta) || view.delta.length === 0) {
        await this.showInformationMessage('No workspace artifacts need trust review.');
        return;
      }
      const detail = view.delta
        .map(
          (item) =>
            '- ' + item.artifact + ' (' + item.path + '): ' + item.risk + ' [' + item.state + ']',
        )
        .join('\n');
      const proceed = await this.showWarningMessage(
        'Review workspace trust for Replen',
        { modal: true, detail },
        'Review decisions',
        'Cancel',
      );
      if (proceed !== 'Review decisions') return;
      const picks = await this.showQuickPick(
        view.delta.map((item) => ({
          label: item.artifact,
          description: item.risk,
          detail: item.path,
          artifact: item.artifact,
        })),
        {
          canPickMany: true,
          placeHolder: 'Select artifacts to accept; unselected items are declined',
        },
      );
      if (!Array.isArray(picks)) return;
      const accepted = new Set(picks.map((item) => item.artifact));
      const answers = view.delta.map((item) => ({
        artifact: item.artifact,
        accept: accepted.has(item.artifact),
        hash: item.hash,
      }));
      await this.session.answerTrust(answers);
      this.log('workspace trust answers submitted for ' + answers.length + ' artifacts');
      this.renderPanel();
    });
    this.register('replen.runInTerminal', async () => {
      const task = await this.showInputBox({
        prompt: 'Task for replen run in the terminal',
        ignoreFocusOut: true,
      });
      if (!task || !task.trim()) return;
      const root = this.workspaceRoot();
      const executable = this.configuration().get('executable', 'replen') || 'replen';
      const terminal = this.vscode.window.createTerminal({
        name: 'Replen',
        cwd: root || undefined,
      });
      terminal.show();
      terminal.sendText(
        [
          executable,
          'run',
          shellQuote(task),
          '--root',
          shellQuote(root || '.'),
          '--output',
          'stream-json',
        ].join(' '),
      );
      this.log('started headless terminal run in ' + (root || 'current workspace'));
    });
    this.register('replen.showDiagnostics', async () => {
      this.output.show(true);
      this.log('socket: ' + (this.socketPath || '(not connected)'));
      if (this.session) {
        const snapshot = this.session.snapshot();
        this.log(
          'session: ' +
            (snapshot.session || 'none') +
            ' status=' +
            snapshot.status +
            ' cursor=' +
            snapshot.cursor +
            ' items=' +
            snapshot.items.length +
            ' diffs=' +
            snapshot.diffs.length +
            ' pendingPermissions=' +
            snapshot.pendingPermissions.length +
            ' pendingAsks=' +
            snapshot.pendingAsks.length,
        );
      }
      if (this.connection) {
        this.log(
          'protocol: ' +
            this.connection.protocol +
            ' features=' +
            this.connection.features.join(','),
        );
      }
    });
  }

  dispose() {
    if (this.disposed) return;
    this.disposed = true;
    if (this.connection) this.connection.close();
    if (this.panel && typeof this.panel.dispose === 'function') this.panel.dispose();
    for (const disposable of this.disposables) {
      if (disposable && typeof disposable.dispose === 'function') disposable.dispose();
    }
    if (this.output && typeof this.output.dispose === 'function') this.output.dispose();
  }
}

function createController(vscode, context, deps = {}) {
  const controller = new ReplenController(vscode, context, deps);
  controller.registerCommands();
  if (context && Array.isArray(context.subscriptions)) context.subscriptions.push(controller);
  return controller;
}

module.exports = { ReplenController, createController, shellQuote };
