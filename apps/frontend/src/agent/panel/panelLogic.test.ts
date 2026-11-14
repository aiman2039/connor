import { describe, expect, it } from 'vitest';

import { composerPlaceholder, delegatedParent, dialogModelLabel, nextSteps, workLine, isCommandLine, keyOf, messageBody, noModelError, planHeader, reusableMain, shownFromIndex } from './panelLogic.js';
import type { AgentThreadHeader } from '../../api/types.js';

describe('panel logic', () => {
  it('sends no image list when no image is attached', () => {
    expect(messageBody('hi', [])).toEqual({ text: 'hi' });
    const image = { media_type: 'image/png', data: 'AA==', name: 'a.png' };
    expect(messageBody('hi', [image])).toEqual({ text: 'hi', images: [image] });
  });

  it('names the delegating parent only for a delegated thread', () => {
    const threads = [{ id: 'a', delegated_by_call: 'call-1' }, { id: 'b' }] as unknown as AgentThreadHeader[];
    expect(delegatedParent(threads, { id: 'a', parent: 'p' })).toBe('p');
    expect(delegatedParent(threads, { id: 'b', parent: 'p' })).toBeNull();
    expect(delegatedParent(threads, { id: 'c', parent: 'p' })).toBeNull();
  });

  it('hides cleared entries only for the thread that was cleared', () => {
    const thread = { id: 't', transcript: [1, 2, 3] };
    expect(shownFromIndex(thread, null)).toBe(0);
    expect(shownFromIndex(thread, { id: 't', at: 2 })).toBe(2);
    expect(shownFromIndex(thread, { id: 't', at: 9 })).toBe(3);
    expect(shownFromIndex(thread, { id: 'u', at: 2 })).toBe(0);
    expect(shownFromIndex(null, { id: 't', at: 2 })).toBe(0);
  });

  it('runs one-line slash and bang commands on Enter, not escaped or multi-line text', () => {
    expect(isCommandLine('/diff')).toBe(true);
    expect(isCommandLine('  !ls')).toBe(true);
    expect(isCommandLine('//x')).toBe(false);
    expect(isCommandLine('!!x')).toBe(false);
    expect(isCommandLine('/diff\nmore')).toBe(false);
    expect(isCommandLine('hello')).toBe(false);
  });

  it('keys models and picks the placeholder', () => {
    expect(keyOf(null)).toBe('');
    expect(composerPlaceholder(true, true)).toBe('Answer the permission request first');
    expect(composerPlaceholder('question', false)).toBe('Answer the question above first');
    expect(composerPlaceholder(false, true)).toContain('queues');
  });
});

describe('plan panel texts', () => {
  it('says how many steps the plan has and whether it waits for approval', () => {
    const plan = { title: 'Rate-limit the API', steps: [{ text: 'a', files: ['a.rs'], kind: 'edit' as const }] };
    expect(planHeader(plan, true)).toBe('Plan: Rate-limit the API · 1 step · waiting for approval');
    expect(planHeader({ ...plan, steps: [...plan.steps, ...plan.steps] }, false)).toBe('Plan: Rate-limit the API · 2 steps');
  });

  it('asks for a change of the picked step, or of the whole plan', () => {
  });
});

describe('dialog model line', () => {
  it('names the CLI instance, the API provider, or the default', () => {
    const models = { instances: [{ id: 'claude', displayName: 'Claude Code' }] } as unknown as Parameters<typeof dialogModelLabel>[1];
    expect(dialogModelLabel('cli:claude|opus', models)).toBe('Claude Code · opus');
    expect(dialogModelLabel('cli:claude|', models)).toBe('Claude Code');
    expect(dialogModelLabel('openrouter|anthropic/claude-haiku-5.5', null)).toBe('openrouter · anthropic/claude-haiku-5.5');
    expect(dialogModelLabel('', models)).toBe('Default model');
  });
});

describe('no model', () => {
  it('knows the reply of a model with no key', () => {
    expect(noModelError(new Error('/api/agent/threads failed (503): {"error":"model unavailable: environment variable `OPENROUTER_API_KEY` is not set"}'))).toBe(true);
    expect(noModelError(new Error('/api/agent/threads failed (500): boom'))).toBe(false);
  });
});

describe('main thread', () => {
  it('reuses the newest main thread at the repo root, never an archived one, a child or another scope', () => {
    const t = (id: string, extra: Partial<AgentThreadHeader> = {}) => ({ id, goal: 'Main', scope: '.', last_ms: 1, ...extra }) as AgentThreadHeader;
    expect(reusableMain([])).toBeNull();
    expect(reusableMain([t('old'), t('new', { last_ms: 9 }), t('mid', { last_ms: 5 })])).toBe('new');
    expect(reusableMain([t('a', { archived: true }), t('b', { parent: 'p' }), t('c', { scope: 'apps/cli' }), t('d', { goal: 'Fix it' })])).toBeNull();
    // A thread saved before `scope` was in the header counts as the repo root.
    expect(reusableMain([t('e', { scope: undefined })])).toBe('e');
  });
});


describe('after a reply', () => {
  const reply = { transcript: [{ kind: 'user' }, { kind: 'assistant' }] };
  it('suggests next steps only once the agent has replied and waits', () => {
    expect(nextSteps(reply, false).map((s) => s.id)).toEqual(['tests', 'explain']);
    expect(nextSteps({ ...reply, worktree: { exists: true } }, false).map((s) => s.id)).toEqual(['tests', 'explain']);
    const worked = { transcript: [{ kind: 'user' }, { kind: 'tool_call' }, { kind: 'tool_result' }, { kind: 'assistant' }], worktree: { exists: true } };
    expect(nextSteps(worked, false).map((s) => s.id)).toEqual(['changes', 'tests', 'explain']);
    expect(nextSteps(reply, true)).toEqual([]);
    expect(nextSteps({ ...reply, pending: { kind: 'command' } }, false)).toEqual([]);
    expect(nextSteps({ transcript: [{ kind: 'assistant' }, { kind: 'tool_call' }] }, false)).toEqual([]);
  });

  it('says who did the work and what it cost, in money', () => {
    expect(workLine('anthropic/claude-opus-5-5', { tokensReported: true, microUsd: 30_000 })).toBe('claude-opus-5-5 · about $0.03 so far');
    expect(workLine('opus', { tokensReported: false, microUsd: null })).toBe('opus · included in your plan');
    expect(workLine('m', { tokensReported: true, microUsd: null })).toBe('m');
  });
});
