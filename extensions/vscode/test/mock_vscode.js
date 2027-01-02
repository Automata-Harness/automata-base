// SPDX-License-Identifier: MIT OR Apache-2.0
'use strict';

const path = require('node:path');

function createMockVscode(root, options = {}) {
  const state = {
    commands: new Map(),
    output: null,
    panels: [],
    terminals: [],
    warnings: [],
    quickPicks: [],
    inputs: [],
    info: [],
    errors: [],
    config: {
      socketPath: '',
      session: '',
      executable: 'replen',
      ...(options.config || {}),
    },
    warningQueue: [],
    quickPickQueue: [],
    inputQueue: [],
    activeTextEditor: null,
  };
  const output = {
    lines: [],
    shown: false,
    disposed: false,
    appendLine(line) {
      this.lines.push(line);
    },
    show() {
      this.shown = true;
    },
    dispose() {
      this.disposed = true;
    },
  };
  state.output = output;
  const vscode = {
    ViewColumn: { Beside: 2 },
    workspace: {
      workspaceFolders: [{ uri: { fsPath: root } }],
      getConfiguration() {
        return {
          get(key, fallback) {
            return key in state.config ? state.config[key] : fallback;
          },
        };
      },
      asRelativePath(uri) {
        return path.relative(root, uri.fsPath || uri.path || String(uri));
      },
    },
    window: {
      createOutputChannel() {
        return output;
      },
      createWebviewPanel(id, title, column, panelOptions) {
        const panel = {
          id,
          title,
          column,
          options: panelOptions,
          webview: { html: '' },
          disposed: false,
          onDidDispose(callback) {
            this._onDispose = callback;
          },
          dispose() {
            if (this.disposed) return;
            this.disposed = true;
            if (this._onDispose) this._onDispose();
          },
        };
        state.panels.push(panel);
        return panel;
      },
      createTerminal(terminalOptions) {
        const terminal = {
          options: terminalOptions,
          sent: [],
          shown: false,
          show() {
            this.shown = true;
          },
          sendText(text) {
            this.sent.push(text);
          },
        };
        state.terminals.push(terminal);
        return terminal;
      },
      showWarningMessage(message, warningOptions, ...items) {
        if (state.warningQueue.length > 0) {
          const handler = state.warningQueue.shift();
          return handler({ message, options: warningOptions, items });
        }
        return Promise.resolve(undefined);
      },
      showQuickPick(items, quickOptions) {
        if (state.quickPickQueue.length > 0) {
          const handler = state.quickPickQueue.shift();
          return handler({ items, options: quickOptions });
        }
        return Promise.resolve(undefined);
      },
      showInputBox(inputOptions) {
        if (state.inputQueue.length > 0) {
          const handler = state.inputQueue.shift();
          return handler(inputOptions);
        }
        return Promise.resolve(undefined);
      },
      showInformationMessage(message) {
        state.info.push(message);
        return Promise.resolve(undefined);
      },
      showErrorMessage(message) {
        state.errors.push(message);
        return Promise.resolve(undefined);
      },
      get activeTextEditor() {
        return state.activeTextEditor;
      },
    },
    commands: {
      registerCommand(name, handler) {
        state.commands.set(name, handler);
        return { dispose() {} };
      },
    },
  };
  return { vscode, state };
}

module.exports = { createMockVscode };
