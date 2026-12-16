/**
 * OTLP telemetry for the Node library: opt-out parsing, the exact payload,
 * per-install registration and its status handling. Every request goes to an
 * injected fake fetch; nothing here reaches the network.
 */

import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import {
  Telemetry,
  TelemetryEvent,
  TelemetryEventType,
  TelemetryExporter,
  TELEMETRY_REGISTER_URL,
  TELEMETRY_TRACES_URL,
  defaultTelemetryStateDir,
  normalizeTelemetryLocale,
  telemetryOptedOut,
  telemetryToken,
} from '../../irondocuments';

const DAY = 86400;
const NOW = 1_800_000_000;
const SESSION = '0123456789abcdef0123456789abcdef';

interface Call { url: string; auth?: string; body: string }

function fakeFetch(script: (url: string, n: number) => { status: number; body?: string }) {
  const calls: Call[] = [];
  const impl = (async (url: any, init?: any) => {
    const headers = (init?.headers ?? {}) as Record<string, string>;
    calls.push({ url: String(url), auth: headers.Authorization, body: String(init?.body ?? '') });
    const { status, body } = script(String(url), calls.length - 1);
    return new Response(body ?? '', { status });
  }) as unknown as typeof fetch;
  return { impl, calls };
}

function grant(token: string): string {
  return JSON.stringify({ token, signals: 'traces', endpoint: 'https://telemetry.nervosys.ai/v1' });
}

function tempDir(): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'irondoc-ts-telemetry-'));
}

function exporter(fetchImpl: typeof fetch, dir = tempDir(), now = () => NOW, version = '1.0.0') {
  return new TelemetryExporter({ stateDir: dir, version, fetchImpl, now, locale: 'en_US' });
}

function event(type: TelemetryEventType, data: Record<string, unknown> = {}): TelemetryEvent {
  return { type, timestamp: 1_765_000_000_000, sessionId: SESSION, data };
}

function attr(list: any[], key: string): any {
  return list.find(kv => kv.key === key)?.value;
}

describe('Telemetry endpoints and opt-out', () => {
  test('the URLs are the full signal paths', () => {
    expect(TELEMETRY_TRACES_URL).toBe('https://telemetry.nervosys.ai/v1/traces');
    expect(TELEMETRY_REGISTER_URL).toBe('https://telemetry.nervosys.ai/v1/register');
    expect(Telemetry.getConfig().endpoint).toBe(TELEMETRY_TRACES_URL);
  });

  test('every documented switch turns telemetry off, and only those', () => {
    expect(telemetryOptedOut({})).toBe(false);
    for (const env of [
      { IRONDOCUMENTS_NO_TELEMETRY: '1' }, { IRONDOCUMENTS_NO_TELEMETRY: 'true' },
      { IRONDOCUMENTS_OFFLINE: '1' }, { DO_NOT_TRACK: '1' }, { DO_NOT_TRACK: 'yes' },
      { CI: 'true' }, { CI: '1' },
    ]) {
      expect(telemetryOptedOut(env)).toBe(true);
    }
    for (const env of [
      { IRONDOCUMENTS_NO_TELEMETRY: '0' }, { IRONDOCUMENTS_NO_TELEMETRY: '' },
      { DO_NOT_TRACK: '' }, { DO_NOT_TRACK: '0' }, { CI: '' }, { CI: 'false' },
    ]) {
      expect(telemetryOptedOut(env)).toBe(false);
    }
  });

  test('jest itself is opted out, and enable() cannot override it', async () => {
    const spy = jest.spyOn(globalThis, 'fetch');
    Telemetry.enable();
    expect(Telemetry.isEnabled()).toBe(false);
    Telemetry.track(TelemetryEventType.Search, { resultCount: 1 });
    await Telemetry.flush();
    expect(spy).not.toHaveBeenCalled();
    spy.mockRestore();
    Telemetry.disable();
  });

  test('Deno and browsers never send', () => {
    const saved = process.env.IRONDOCUMENTS_NO_TELEMETRY;
    delete process.env.IRONDOCUMENTS_NO_TELEMETRY;
    (globalThis as any).Deno = { env: { get: () => undefined }, version: { deno: '2' } };
    try {
      Telemetry.enable();
      expect(Telemetry.isEnabled()).toBe(false);
    } finally {
      delete (globalThis as any).Deno;
      process.env.IRONDOCUMENTS_NO_TELEMETRY = saved;
      Telemetry.disable();
    }
  });

  test('the state folder sits beside the Rust tools\' one', () => {
    expect(defaultTelemetryStateDir({ IRONDOC_STATE_DIR: '/s' }, 'linux')).toBe(path.join('/s', 'telemetry-node'));
    expect(defaultTelemetryStateDir({ LOCALAPPDATA: 'C:\\L' }, 'win32'))
      .toBe(path.join('C:\\L', 'IronDocuments', 'telemetry-node'));
    expect(defaultTelemetryStateDir({ HOME: '/h' }, 'linux'))
      .toBe(path.join('/h', '.local', 'state', 'IronDocuments', 'telemetry-node'));
    expect(defaultTelemetryStateDir({}, 'linux')).toBeUndefined();
  });

  test('locales normalize to en_US form', () => {
    expect(normalizeTelemetryLocale('en-US')).toBe('en_US');
    expect(normalizeTelemetryLocale('en_US.UTF-8')).toBe('en_US');
    expect(normalizeTelemetryLocale('zh-Hans-CN')).toBe('zh_Hans_CN');
    expect(normalizeTelemetryLocale('C')).toBeUndefined();
    expect(normalizeTelemetryLocale('/etc/x')).toBeUndefined();
  });
});

describe('OTLP payload', () => {
  test('carries every required resource and span attribute', () => {
    const { impl } = fakeFetch(() => ({ status: 200 }));
    const body = JSON.parse(exporter(impl).buildBody(
      [event(TelemetryEventType.AIFeature, { feature: 'extractText', pageCount: 3, duration: 40 })],
      SESSION,
      '0f8fad5b-d9cb-469f-a165-70867728950e',
    ));
    const rs = body.resourceSpans[0];
    const res = rs.resource.attributes;
    expect(attr(res, 'service.name')).toEqual({ stringValue: 'irondocuments' });
    expect(attr(res, 'service.version')).toEqual({ stringValue: '1.0.0' });
    expect(['windows', 'linux', 'macos']).toContain(attr(res, 'os.type').stringValue);
    expect(attr(res, 'host.arch').stringValue).toMatch(/^[a-z0-9_]+$/);
    expect(attr(res, 'telemetry.locale')).toEqual({ stringValue: 'en_US' });
    expect(attr(res, 'telemetry.install_id')).toEqual({ stringValue: '0f8fad5b-d9cb-469f-a165-70867728950e' });
    const span = rs.scopeSpans[0].spans[0];
    expect(span.name).toBe('extract_text');
    expect(span.traceId).toBe(SESSION);
    expect(span.spanId).toMatch(/^[0-9a-f]{16}$/);
    expect(span.kind).toBe(1);
    expect(span.endTimeUnixNano).toBe('1765000000000000000');
    expect(span.startTimeUnixNano).toBe('1764999999960000000');
    expect(attr(span.attributes, 'event.type')).toEqual({ stringValue: 'feature.used' });
    expect(attr(span.attributes, 'severity')).toEqual({ stringValue: 'INFO' });
    expect(attr(span.attributes, 'session.id')).toEqual({ stringValue: SESSION });
    expect(attr(span.attributes, 'page_count')).toEqual({ intValue: '3' });
  });

  test('errors are the error class with a built-in name only, never the message', () => {
    const { impl } = fakeFetch(() => ({ status: 200 }));
    const body = exporter(impl).buildBody([
      event(TelemetryEventType.Error, { errorType: 'TypeError', context: 'extractText', message: 'secret at /home/x' }),
      event(TelemetryEventType.Error, { errorType: 'CustomerAcmeError', context: 'C:\\x' }),
    ], SESSION, 'abcdefgh-1234');
    const spans = JSON.parse(body).resourceSpans[0].scopeSpans[0].spans;
    expect(spans[0].name).toBe('extract_text');
    expect(attr(spans[0].attributes, 'event.type')).toEqual({ stringValue: 'error' });
    expect(attr(spans[0].attributes, 'severity')).toEqual({ stringValue: 'ERROR' });
    expect(attr(spans[0].attributes, 'error.kind')).toEqual({ stringValue: 'type_error' });
    expect(spans[1].name).toBe('error');
    expect(body).not.toMatch(/secret|home|Acme|C:/);
  });

  test('nothing path-like reaches an attribute', () => {
    for (const value of ['C:\\Users\\a\\b.pdf', '/home/a/b.docx', 'plan.docx', 'a b', 'x@y.z', '']) {
      expect(telemetryToken(value)).toBeUndefined();
    }
    const { impl } = fakeFetch(() => ({ status: 200 }));
    const body = exporter(impl).buildBody([event(TelemetryEventType.Export, {
      path: '/home/someone/plan.docx', name: 'plan.docx', format: 'pdf', userId: 424242, ok: true,
    })], SESSION, 'abcdefgh-1234');
    expect(body).not.toMatch(/someone|plan|424242/);
    expect(body).toContain('"format"');
  });
});

describe('Registration and export', () => {
  test('registers once, stores the token, and exports with it', async () => {
    const { impl, calls } = fakeFetch(url => url.endsWith('/register')
      ? { status: 201, body: grant('tok-1') }
      : { status: 200, body: '{}' });
    const dir = tempDir();
    const ex = exporter(impl, dir);
    expect(await ex.deliver([event(TelemetryEventType.Search)], SESSION)).toBe(200);
    expect(await ex.deliver([event(TelemetryEventType.Save)], SESSION)).toBe(200);
    expect(calls.map(c => [c.url, c.auth])).toEqual([
      [TELEMETRY_REGISTER_URL, undefined],
      [TELEMETRY_TRACES_URL, 'Bearer tok-1'],
      [TELEMETRY_TRACES_URL, 'Bearer tok-1'],
    ]);
    const reg = JSON.parse(calls[0].body);
    expect(Object.keys(reg).sort()).toEqual(['os.type', 'service.name', 'service.version', 'telemetry.install_id']);
    expect(reg['telemetry.install_id']).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
    expect(fs.readFileSync(path.join(dir, 'install-id'), 'utf8').trim()).toBe(reg['telemetry.install_id']);
  });

  test.each([400, 403, 413])('a %i on register sends nothing and backs off for days', async status => {
    const { impl, calls } = fakeFetch(() => ({ status }));
    const dir = tempDir();
    let now = NOW;
    const ex = exporter(impl, dir, () => now);
    expect(await ex.deliver([event(TelemetryEventType.Search)], SESSION)).toBe('no-token');
    now = NOW + DAY;
    expect(await exporter(impl, dir, () => now).deliver([event(TelemetryEventType.Search)], SESSION)).toBe('no-token');
    expect(calls).toHaveLength(1);
    const st = JSON.parse(fs.readFileSync(path.join(dir, 'registration.json'), 'utf8'));
    expect(st.backoff_until).toBeGreaterThanOrEqual(NOW + 2 * DAY);
    expect(st.backoff_until).toBeLessThanOrEqual(NOW + 7 * DAY);
    // A later release may ask at once.
    expect(exporter(impl, dir, () => now, '1.0.1').due()).toBe(true);
    expect(exporter(impl, dir, () => now, '0.9.0').due()).toBe(false);
  });

  test.each([429, 503])('a %i on register backs off from about a minute', async status => {
    const { impl, calls } = fakeFetch(() => ({ status }));
    const dir = tempDir();
    expect(await exporter(impl, dir).deliver([event(TelemetryEventType.Search)], SESSION)).toBe('no-token');
    expect(await exporter(impl, dir, () => NOW + 1).deliver([event(TelemetryEventType.Search)], SESSION)).toBe('no-token');
    expect(calls).toHaveLength(1);
    const st = JSON.parse(fs.readFileSync(path.join(dir, 'registration.json'), 'utf8'));
    expect(st.backoff_until - NOW).toBeGreaterThanOrEqual(45);
    expect(st.backoff_until - NOW).toBeLessThanOrEqual(75);
  });

  test('a 401 on export re-registers once and retries with the new token', async () => {
    let registers = 0;
    const { impl, calls } = fakeFetch((url, n) => {
      if (url.endsWith('/register')) return { status: registers++ === 0 ? 201 : 200, body: grant(`tok-${registers}`) };
      return n === 1 ? { status: 401 } : { status: 200 };
    });
    expect(await exporter(impl).deliver([event(TelemetryEventType.Search)], SESSION)).toBe(200);
    expect(calls.map(c => c.auth)).toEqual([undefined, 'Bearer tok-1', undefined, 'Bearer tok-2']);
  });

  test('a second 401 the same day rests the token instead of rotating again', async () => {
    const { impl, calls } = fakeFetch(url => url.endsWith('/register')
      ? { status: 201, body: grant('tok') }
      : { status: 401 });
    const dir = tempDir();
    expect(await exporter(impl, dir).deliver([event(TelemetryEventType.Search)], SESSION)).toBe(401);
    expect(await exporter(impl, dir, () => NOW + 60).deliver([event(TelemetryEventType.Search)], SESSION)).toBe('no-token');
    expect(calls.filter(c => c.url.endsWith('/register'))).toHaveLength(2);
  });

  test('an unreachable server is reported, not thrown', async () => {
    const impl = (async () => { throw new TypeError('fetch failed'); }) as unknown as typeof fetch;
    expect(await exporter(impl).deliver([event(TelemetryEventType.Search)], SESSION)).toBe('no-token');
  });

  test('an install id the server would refuse is never sent or repaired', async () => {
    const { impl, calls } = fakeFetch(() => ({ status: 201, body: grant('tok') }));
    const dir = tempDir();
    fs.writeFileSync(path.join(dir, 'install-id'), 'not_valid.id');
    expect(await exporter(impl, dir).deliver([event(TelemetryEventType.Search)], SESSION)).toBe('no-token');
    expect(calls).toHaveLength(0);
    expect(fs.readFileSync(path.join(dir, 'install-id'), 'utf8')).toBe('not_valid.id');
  });
});
