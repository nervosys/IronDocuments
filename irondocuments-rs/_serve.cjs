const http = require('http');
const path = require('path');
const { requestPath, sendFile } = require('./serve-static.cjs');
const root = path.resolve(__dirname, '..');
const mimes = {
  '.html': 'text/html',
  '.js': 'application/javascript',
  '.wasm': 'application/wasm',
  '.pdf': 'application/pdf',
  '.json': 'application/json',
};
const srv = http.createServer((req, res) => {
  const pathname = requestPath(req, res);
  if (pathname === null) return;
  if (pathname.startsWith('/../demos/')) {
    return sendFile(path.join(root, 'demos'), `/${path.basename(pathname)}`, mimes, res);
  }
  return sendFile(path.join(root, 'irondocuments-rs'), pathname, mimes, res);
});
srv.listen(8080, '127.0.0.1', () => {
  console.log('Serving at http://127.0.0.1:8080/demo.html');
});
