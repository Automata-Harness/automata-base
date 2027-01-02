// SPDX-License-Identifier: MIT OR Apache-2.0
'use strict';

const vscode = require('vscode');
const { createController } = require('./controller');

let controller = null;

function activate(context) {
  controller = createController(vscode, context);
  return { controller };
}

function deactivate() {
  if (controller) controller.dispose();
  controller = null;
}

module.exports = { activate, deactivate };
