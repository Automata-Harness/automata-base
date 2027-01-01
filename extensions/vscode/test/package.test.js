// SPDX-License-Identifier: MIT OR Apache-2.0
'use strict';

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');

const helpers = require('./helpers');

const EXTENSION = path.resolve(__dirname, '..');
const PACKAGER = path.join(EXTENSION, 'scripts', 'package_vsix.py');

function inspectZip(file) {
  const script =
    'import json, sys, zipfile\n' +
    'with zipfile.ZipFile(sys.argv[1]) as z:\n' +
    '    names = z.namelist()\n' +
    "    manifest = z.read('extension.vsixmanifest').decode('utf-8')\n" +
    "    pkg = z.read('extension/package.json').decode('utf-8')\n" +
    "    print(json.dumps({'names': names, 'manifest': manifest, 'pkg': json.loads(pkg)}))";
  const output = execFileSync('python3', ['-c', script, file], { encoding: 'utf8' });
  return JSON.parse(output);
}

test('packager builds a deterministic VSIX with manifest and payload', () => {
  const tmp = helpers.makeTempDir();
  const first = path.join(tmp, 'first.vsix');
  const second = path.join(tmp, 'second.vsix');
  execFileSync('python3', [PACKAGER, '--out', first], { encoding: 'utf8' });
  execFileSync('python3', [PACKAGER, '--out', second], { encoding: 'utf8' });
  assert.equal(fs.readFileSync(first, 'utf8').startsWith('PK'), true);
  assert.deepEqual(fs.readFileSync(first), fs.readFileSync(second));
  const info = inspectZip(first);
  for (const required of [
    '[Content_Types].xml',
    'extension.vsixmanifest',
    'extension/package.json',
    'extension/README.md',
    'extension/src/extension.js',
    'extension/src/client.js',
    'extension/src/adapter.js',
    'extension/src/webview.js',
    'extension/src/controller.js',
    'extension/src/socket.js',
  ]) {
    assert.ok(info.names.includes(required), 'missing ' + required);
  }
  assert.match(info.manifest, /Publisher="replen-harness"/);
  assert.match(info.manifest, /Id="replen-vscode"/);
  assert.equal(info.pkg.main, './src/extension.js');
  assert.equal(info.pkg.contributes.commands.length, 8);
});
