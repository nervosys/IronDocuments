// SPDX-License-Identifier: AGPL-3.0-or-later
const fs = require('node:fs/promises');
const path = require('node:path');

function sendError(response, status, message) {
  response.writeHead(status, { 'Content-Type': 'text/plain; charset=utf-8' });
  response.end(message);
}

function requestPath(request, response) {
  try {
    const pathname = decodeURIComponent(request.url.split('?', 1)[0]);
    if (pathname.startsWith('/') && !pathname.includes('\0')) return pathname;
  } catch {
    // Invalid percent encoding is a bad request.
  }
  sendError(response, 400, 'Bad request');
  return null;
}

async function sendFile(root, pathname, mime, response) {
  const file = path.resolve(root, `.${pathname}`);
  if (!file.startsWith(root + path.sep)) {
    sendError(response, 403, 'Forbidden');
    return;
  }

  let data;
  try {
    const realRoot = await fs.realpath(root);
    const realFile = await fs.realpath(file);
    if (!realFile.startsWith(realRoot + path.sep)) {
      sendError(response, 403, 'Forbidden');
      return;
    }
    data = await fs.readFile(realFile);
  } catch {
    sendError(response, 404, 'Not found');
    return;
  }

  response.writeHead(200, { 'Content-Type': mime[path.extname(file)] ?? 'application/octet-stream' });
  response.end(data);
}

module.exports = { requestPath, sendFile };
