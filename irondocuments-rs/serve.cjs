const http = require('http');
const path = require('path');
const { requestPath, sendFile } = require('./serve-static.cjs');

const PORT = 8080;
const ROOT = path.resolve(__dirname);

const MIME = {
  '.html': 'text/html',
  '.js': 'application/javascript',
  '.wasm': 'application/wasm',
  '.pdf': 'application/pdf',
  '.json': 'application/json',
  '.css': 'text/css',
  '.ts': 'text/plain',
};

http.createServer((req, res) => {
  const pathname = requestPath(req, res);
  if (pathname === null) return;
  return sendFile(ROOT, pathname === '/' ? '/demo.html' : pathname, MIME, res);
}).listen(PORT, '127.0.0.1', () => {
  console.log(`Serving at http://127.0.0.1:${PORT}/demo.html`);
});
