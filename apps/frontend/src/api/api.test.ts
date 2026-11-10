import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { api } from './api.js';
import { defaultConfig } from './types.js';

interface Call {
  url: string;
  method: string;
  body: unknown;
  contentType: string | null;
}

let calls: Call[] = [];
let reply: { status: number; body: unknown } = { status: 200, body: {} };

beforeEach(() => {
  calls = [];
  reply = { status: 200, body: { ok: true } };
  vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
    const headers = new Headers(init?.headers);
    calls.push({
      url,
      method: init?.method ?? 'GET',
      body: typeof init?.body === 'string' ? JSON.parse(init.body) : undefined,
      contentType: headers.get('content-type'),
    });
    const text = typeof reply.body === 'string' ? reply.body : JSON.stringify(reply.body);
    return new Response(text, { status: reply.status });
  });
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('api client', () => {
  it('asks for a lead thread only when the user turns it on (#657)', async () => {
    await api.createAgentThread('.', 'g');
    await api.createAgentThread('a', 'lead', { provider: 'openai', model: 'gpt-5' }, true);
    expect(calls.map((c) => c.body)).toEqual([
      { scope: '.', goal: 'g' },
      { scope: 'a', goal: 'lead', provider: 'openai', model: 'gpt-5', orchestrate: true },
    ]);
  });

  it('GETs with the mode and encodes paths and ids in the query', async () => {
    await api.graph();
    await api.graph('files');
    await api.trace('a b/c?d&e');
    await api.explore('src/a b.ts');
    await api.file('a/#x.ts');
    await api.compare('HEAD~1');
    expect(calls.map((c) => [c.method, c.url])).toEqual([
      ['GET', '/api/graph?mode=components'],
      ['GET', '/api/graph?mode=files'],
      ['GET', '/api/graph/trace?mode=functions&from=a%20b%2Fc%3Fd%26e'],
      ['GET', '/api/explore?path=src%2Fa%20b.ts'],
      ['GET', '/api/file?path=a%2F%23x.ts'],
      ['GET', '/api/graph/compare?base=HEAD~1'],
    ]);
  });

  it('returns the parsed JSON body', async () => {
    reply = { status: 200, body: { ok: true, workspaceRoot: '/w', model: { ok: false, detail: 'no key' } } };
    await expect(api.health()).resolves.toEqual({ ok: true, workspaceRoot: '/w', model: { ok: false, detail: 'no key' } });
  });

  it('POSTs JSON bodies, and an empty object when there is none', async () => {
    const config = defaultConfig();
    await api.compile('goal', 'apps/cli', config);
    await api.queueSubmit('t1');
    await api.queueSubmit('t1', ['b/x.rs'], []);
    await api.acceptStatements('a', ['Saves once']);
    await api.acceptStatements('a', [], 'New summary');
    await api.saveLayout('files', { a: [1, 2] });
    expect(calls).toEqual([
      { url: '/api/compile', method: 'POST', body: { goal: 'goal', scopeFolder: 'apps/cli', config }, contentType: 'application/json' },
      { url: '/api/agent/threads/t1/queue/submit', method: 'POST', body: {}, contentType: 'application/json' },
      {
        url: '/api/agent/threads/t1/queue/submit',
        method: 'POST',
        body: { allowTargets: ['b/x.rs'], statements: [] },
        contentType: 'application/json',
      },
      { url: '/api/graph/statements', method: 'POST', body: { folder: 'a', statements: ['Saves once'] }, contentType: 'application/json' },
      {
        url: '/api/graph/statements',
        method: 'POST',
        body: { folder: 'a', statements: [], purpose: 'New summary' },
        contentType: 'application/json',
      },
      { url: '/api/graph/layout?mode=files', method: 'POST', body: { positions: { a: [1, 2] }, replace: false }, contentType: 'application/json' },
    ]);
  });

  it('PUTs file saves with the SHA the edit started from', async () => {
    reply = { status: 200, body: { sha: 'new' } };
    await expect(api.saveFile('a/x.rs', 'text', 'old')).resolves.toEqual({ sha: 'new' });
    await api.setAgentSummary('t1', 'sum');
    expect(calls).toEqual([
      { url: '/api/file', method: 'PUT', body: { path: 'a/x.rs', text: 'text', sha: 'old' }, contentType: 'application/json' },
      { url: '/api/agent/threads/t1/summary', method: 'PUT', body: { summary: 'sum' }, contentType: 'application/json' },
    ]);
  });

  it('throws with the URL, status and server text on failure', async () => {
    reply = { status: 409, body: '{"error":"conflict: changed"}' };
    await expect(api.saveFile('a', 'b', 'c')).rejects.toThrow('/api/file failed (409): {"error":"conflict: changed"}');
    reply = { status: 400, body: 'bad path' };
    await expect(api.file('../x')).rejects.toThrow('/api/file?path=..%2Fx failed (400): bad path');
    reply = { status: 503, body: 'down' };
    await expect(api.createAgentThread('.', 'g')).rejects.toThrow('/api/agent/threads failed (503): down');
  });

  it('sends agent decisions and messages to the thread', async () => {
    await api.startAgent('t9', { message: { text: 'hi' } });
    await api.startAgent('t9', { message: { text: '', images: [{ media_type: 'image/png', data: 'aGk=', name: 'a.png' }] } });
    await api.startAgent('t9', { decision: { decision: 'allow_once' } });
    await api.decideInferred('a', 'b', 'a/x.rs:3', true);
    expect(calls.map((c) => [c.url, c.body])).toEqual([
      ['/api/agent/threads/t9/start', { message: { text: 'hi' } }],
      ['/api/agent/threads/t9/start', { message: { text: '', images: [{ media_type: 'image/png', data: 'aGk=', name: 'a.png' }] } }],
      ['/api/agent/threads/t9/start', { decision: { decision: 'allow_once' } }],
      ['/api/graph/inferred', { folder: 'a', to: 'b', evidence: 'a/x.rs:3', approve: true }],
    ]);
  });
});
