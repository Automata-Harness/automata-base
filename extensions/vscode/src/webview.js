// SPDX-License-Identifier: MIT OR Apache-2.0
'use strict';

const { renderDiffText } = require('./adapter');

function escapeHtml(value) {
  return String(value ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function styles(nonce) {
  return (
    '<style nonce="' +
    escapeHtml(nonce) +
    '">' +
    'body{font-family:var(--vscode-font-family);padding:12px;color:var(--vscode-foreground);background:var(--vscode-editor-background);}' +
    'h1{font-size:1.1em;margin:0 0 8px;}h2{font-size:1em;margin:16px 0 6px;}' +
    '.meta{opacity:.8;font-size:.9em;margin-bottom:10px;}' +
    '.item{border:1px solid var(--vscode-panel-border);border-radius:4px;padding:8px;margin:8px 0;white-space:pre-wrap;word-break:break-word;}' +
    '.user{border-left:4px solid var(--vscode-textLink-foreground);}' +
    '.assistant{border-left:4px solid var(--vscode-testing-iconPassed);}' +
    '.reasoning{opacity:.8;font-style:italic;}' +
    '.tool{border-left:4px solid var(--vscode-editorWarning-foreground);}' +
    '.error{border-left:4px solid var(--vscode-errorForeground);}' +
    '.diff{margin:8px 0;padding:8px;border:1px solid var(--vscode-panel-border);border-radius:4px;}' +
    '.diff pre{margin:0;white-space:pre-wrap;font-family:var(--vscode-editor-font-family);}' +
    '.add{color:var(--vscode-gitDecoration-addedResourceForeground);}' +
    '.del{color:var(--vscode-gitDecoration-deletedResourceForeground);}' +
    '.pending{border:1px dashed var(--vscode-editorWarning-foreground);padding:8px;margin:8px 0;}' +
    '</style>'
  );
}

function nonceAttribute(nonce) {
  return 'nonce="' + escapeHtml(nonce) + '"';
}

function renderDiffBody(diff) {
  const text = renderDiffText(diff);
  if (!text) return '<p>No valid diff was recorded.</p>';
  const lines = text.split('\n').map((line) => {
    const cls = line.startsWith('+') ? 'add' : line.startsWith('-') ? 'del' : '';
    return cls ? '<span class="' + cls + '">' + escapeHtml(line) + '</span>' : escapeHtml(line);
  });
  return '<pre>' + lines.join('\n') + '</pre>';
}

function renderPanelHtml(state, options = {}) {
  const nonce = escapeHtml(options.nonce || '');
  const csp =
    "default-src 'none'; style-src 'nonce-" +
    nonce +
    "'; img-src 'self' data:; font-src 'none'; script-src 'none'";
  const parts = [
    '<!DOCTYPE html><html><head><meta charset="utf-8">',
    '<meta http-equiv="Content-Security-Policy" content="' + escapeHtml(csp) + '">',
    styles(nonce),
    '</head><body>',
  ];
  const title = state.title || state.session || 'Replen';
  parts.push('<h1>' + escapeHtml(title) + '</h1>');
  parts.push(
    '<div class="meta">session ' +
      escapeHtml(state.session || 'disconnected') +
      ' | status ' +
      escapeHtml(state.status || 'idle') +
      (state.stop ? ' | stop ' + escapeHtml(state.stop) : '') +
      '</div>',
  );
  const pendingPermissions = Array.isArray(state.pendingPermissions)
    ? state.pendingPermissions
    : [];
  if (pendingPermissions.length > 0) {
    parts.push('<h2>Pending approvals</h2>');
    for (const pending of pendingPermissions) {
      parts.push(
        '<div class="pending">Approval requested: ' +
          escapeHtml(pending.action) +
          ' on ' +
          escapeHtml(pending.resource) +
          ' (ask ' +
          escapeHtml(pending.ask) +
          '). Answer through the host prompt; this view never approves automatically.</div>',
      );
    }
  }
  const pendingAsks = Array.isArray(state.pendingAsks) ? state.pendingAsks : [];
  if (pendingAsks.length > 0) {
    parts.push('<h2>Pending questions</h2>');
    for (const pending of pendingAsks) {
      parts.push(
        '<div class="pending">Question: ' +
          escapeHtml(pending.prompt) +
          (pending.options.length ? ' [' + pending.options.map(escapeHtml).join(', ') + ']' : '') +
          '</div>',
      );
    }
  }
  if (state.trust && Array.isArray(state.trust.delta) && state.trust.delta.length > 0) {
    parts.push('<h2>Workspace trust</h2>');
    for (const artifact of state.trust.delta) {
      parts.push(
        '<div class="pending">' +
          escapeHtml(artifact.artifact) +
          ' (' +
          escapeHtml(artifact.path) +
          '): ' +
          escapeHtml(artifact.risk) +
          '</div>',
      );
    }
  }
  parts.push('<h2>Transcript</h2>');
  for (const item of Array.isArray(state.items) ? state.items : []) {
    if (item.kind === 'user') {
      parts.push(
        '<div class="item user"><strong>You:</strong> ' + escapeHtml(item.text) + '</div>',
      );
    } else if (item.kind === 'assistant') {
      parts.push('<div class="item assistant">' + escapeHtml(item.text) + '</div>');
    } else if (item.kind === 'reasoning') {
      parts.push('<div class="item reasoning">' + escapeHtml(item.text) + '</div>');
    } else if (item.kind === 'tool') {
      parts.push(
        '<div class="item tool"><strong>' +
          escapeHtml(item.tool) +
          ' [' +
          escapeHtml(item.status) +
          ']:</strong> ' +
          escapeHtml(item.summary || item.arguments || '') +
          '</div>',
      );
    } else if (item.kind === 'diff') {
      parts.push(
        '<div class="item diff">Diff: ' +
          escapeHtml(item.path) +
          (item.created ? ' (created)' : '') +
          ' (' +
          escapeHtml(String(item.hunkCount)) +
          ' hunks)</div>',
      );
    } else if (item.kind === 'error') {
      parts.push(
        '<div class="item error"><strong>' +
          escapeHtml(item.code) +
          ':</strong> ' +
          escapeHtml(item.message) +
          '</div>',
      );
    }
  }
  parts.push('</body></html>');
  return parts.join('');
}

function renderDiffHtml(diff, options = {}) {
  const nonce = escapeHtml(options.nonce || '');
  return (
    '<!DOCTYPE html><html><head><meta charset="utf-8">' +
    '<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; style-src \'nonce-' +
    nonce +
    "'; script-src 'none'\">" +
    styles(nonce) +
    '</head><body><h1>Diff ' +
    escapeHtml(diff && diff.path ? diff.path : '') +
    '</h1>' +
    '<div class="diff">' +
    renderDiffBody(diff) +
    '</div></body></html>'
  );
}

module.exports = { escapeHtml, nonceAttribute, renderDiffBody, renderDiffHtml, renderPanelHtml };
