import { describe, expect, it } from 'vitest';

import { IDLE_RUN, NO_LIVE_REPLY, byAttention, childLineStep, childProgressLine, isStreamPiece, liveReasoningTail, liveReplySaved, liveReplyStep, rateLimitText, runStateReducer, stalledText, statusPrefix, alwaysLabel, clip, contextTabs, delegationLine, delegationOf, diffLineClass, eventNote, mergeCommand, describeApproval, describeToolCall, requestOrigin, requestsLabel, ruleTokens, runNotes, scopeForNode, switcherOptions, threadLabel, threadName, threadTitle, threadTree, timeAgo, unloggedSkips, wrapChip, packTokens, toggleable, togglePart } from './agentView.js';
import type { AgentEvent, AgentThreadHeader, AgentThreadStatus, TranscriptEntry } from '../api/types.js';

describe('agent view helpers', () => {
  it('scopes folders to themselves and files to their folder', () => {
    expect(scopeForNode({ kind: 'folder', folder: 'apps/cli' })).toBe('apps/cli');
    expect(scopeForNode({ kind: 'file', folder: 'apps/cli/src/main.rs' })).toBe('apps/cli/src');
    expect(scopeForNode({ kind: 'file', folder: 'Cargo.toml' })).toBe('.');
    expect(scopeForNode({ kind: 'folder', folder: '' })).toBe('.');
  });

  it('describes approvals', () => {
    const write = { kind: 'write' as const, path: 'b/x.rs', reason: 'outside scope `a`' };
    const command = { kind: 'command' as const, argv: ['cargo', 'fmt'] };
    expect(describeApproval(write)).toBe('Write b/x.rs: outside scope `a`');
    expect(describeApproval(command)).toBe('Run `cargo fmt` (not on the verify allowlist)');
    expect(alwaysLabel(write)).toBe('Widen scope');
    expect(alwaysLabel(command)).toBe('Allow in this thread');
  });

  it('clips tool calls', () => {
    const entry = { kind: 'tool_call' as const, id: 'c1', name: 'read_file', input: { path: 'a.rs' } };
    expect(describeToolCall(entry)).toBe('read_file {"path":"a.rs"}');
    expect(clip('abcdef', 3)).toBe('abc…');
  });

  it('collects run notes: the context receipt; notice events are in the transcript', () => {
    const events = [
      { type: 'context', items: [{ source: 'AGENTS.md', tokens: 120, rule: true }, { source: 'goal', tokens: 5, rule: false }], total_tokens: 125 },
      { type: 'notice', text: 'turn served by fallback model `x`' },
      { type: 'scope_changed', scope: '.' },
      { type: 'usage', usage: {} },
      { type: 'compacted', summary: 's', removed_messages: 4 },
      { type: 'hook', event: 'pre_tool', command: 'guard.sh', outcome: 'block', text: 'no writes' },
      { type: 'check', run: { component: 'a', command: 'cargo test', ok: true, output: '' } },
      { type: 'check', run: { component: 'a', command: 'npm test', ok: false, output: '1 failed' } },
      { type: 'step_limit', steps: 30 },
      { type: 'delegated', tool_call_id: 'c1', child_thread: 'abc', component: 'a/b', status: 'done' },
      { type: 'done', stop: 'max_tokens' },
      { type: 'done', stop: { refusal: 'unsafe' } },
      { type: 'done', stop: 'end_turn' },
    ];
    expect(runNotes({ end: 'step_limit', events })).toEqual(['Context ~125 tokens: AGENTS.md 120, goal 5']);
    expect(events.map(eventNote).filter((n) => n !== null)).toEqual([
      'turn served by fallback model `x`',
      'Scope widened to .',
      'Compacted 4 older message(s) into the summary',
      'Hook pre_tool (guard.sh) block: no writes',
      'Check passed: cargo test (a)',
      'Check failed: npm test (a); the model sees it next turn: 1 failed',
      'Stopped at the step limit. Send a message to continue.',
      'Delegated to a/b (thread abc): done',
      'Stopped: the output token limit was reached.',
      'Declined: unsafe',
    ]);
  });

  it('says only the mention skips the thread keeps no note of', () => {
    expect(unloggedSkips([{ path: 'a.bin', reason: 'binary' }, { path: 'big.log', reason: 'too large' }])).toBeNull();
    expect(unloggedSkips([{ path: 'src', reason: 'a folder' }, { path: 'a.bin', reason: 'binary' }])).toBe('not attached: src (a folder)');
  });

  it('describes unsandboxed retries', () => {
    const retry = { kind: 'unsandboxed' as const, argv: ['npm', 'install'], output: 'EPERM: /x' };
    expect(describeApproval(retry)).toBe(
      'The sandbox blocked a write by `npm install`. Run it without the sandbox?\nEPERM: /x',
    );
    expect(alwaysLabel(retry)).toBe('Always run unsandboxed');
  });

  it('describes MCP tool calls', () => {
    const mcp = { kind: 'mcp' as const, server: 'docs', tool: 'search', input: { q: 'axum' } };
    expect(describeApproval(mcp)).toBe('Call MCP tool `search` of server `docs` with {"q":"axum"}');
    expect(alwaysLabel(mcp)).toBe('Always allow this MCP tool');
  });

  it('scopes a file without a folder to the root', () => {
    expect(scopeForNode({ kind: 'file', folder: '' })).toBe('.');
    expect(scopeForNode({ kind: 'file', folder: '/x.rs' })).toBe('.');
  });

  it('trims before clipping and caps long tool calls', () => {
    expect(clip('  abc  ', 3)).toBe('abc');
    expect(clip('', 0)).toBe('');
    const entry = { kind: 'tool_call' as const, id: 'c1', name: 'write_file', input: { content: 'x'.repeat(500) } };
    const text = describeToolCall(entry, 20);
    expect(text).toBe(`write_file {"content…`);
    expect(text).toHaveLength(21);
  });

  it('notes a blocked prompt and skips malformed events', () => {
    const notes = runNotes({
      end: 'blocked',
      events: [
        { type: 'notice', text: 42 },
        { type: 'context', items: 'nope', total_tokens: 1 },
        { type: 'compacted', removed_messages: '3' },
        { type: 'scope_changed' },
        { type: 'hook', event: 'turn_end', command: 'check.sh', outcome: 'continue' },
      ] as never,
    });
    expect(notes).toEqual(['A prompt hook blocked this message; nothing was sent.']);
    expect(eventNote({ type: 'notice', text: 42 } as never)).toBeNull();
    expect(eventNote({ type: 'compacted', removed_messages: '3' } as never)).toBeNull();
    expect(eventNote({ type: 'scope_changed' } as never)).toBeNull();
    expect(eventNote({ type: 'hook', event: 'turn_end', command: 'check.sh', outcome: 'continue' } as never)).toBe('Hook turn_end (check.sh) continue');
    expect(runNotes({ end: 'done', events: [] })).toEqual([]);
  });
});

describe('threadTitle', () => {
  it('prefers the title, then the goal, then the first user message, never the id', () => {
    expect(threadTitle({ id: 't0', title: ' Inspect work ', goal: 'Fix the gate' })).toBe('Inspect work');
    expect(threadTitle({ id: 't0', title: '  ', goal: 'Fix the gate' })).toBe('Fix the gate');
    expect(threadTitle({ id: 't1', goal: '  Fix the gate  ' })).toBe('Fix the gate');
    expect(
      threadTitle({
        id: 't2',
        goal: '',
        transcript: [
          { kind: 'assistant', text: 'hi' },
          { kind: 'user', text: 'Please\nrename   the crate' },
        ],
      }),
    ).toBe('Please rename the crate');
    expect(threadTitle({ id: 't3', goal: '' })).toBe('Empty thread');
    expect(threadTitle({ id: 't5', goal: '', preview: 'Fix the parser' })).toBe('Fix the parser');
    expect(threadTitle({ id: 't6', goal: '', transcript: [{ kind: 'user', text: '[context] [file a.rs]' }] })).toBe('Empty thread');
    expect(threadTitle({ id: 't4', goal: 'x'.repeat(80) }, 10)).toBe(`${'x'.repeat(10)}…`);
  });
});

describe('prompt preview chips', () => {
  it('names the active wraps and sums rule tokens', () => {
    expect(wrapChip(null)).toBeNull();
    expect(wrapChip({ wraps: [] })).toBeNull();
    expect(wrapChip({ wraps: [{ folder: '.', prompt: { userPrefix: 'Be brief.' } }] })).toBe('prefix active');
    expect(
      wrapChip({ wraps: [{ folder: '.', prompt: { userPrefix: 'a' } }, { folder: 'a', prompt: { systemSuffix: 'b' } }] }),
    ).toBe('prefix + suffix active');
    expect(wrapChip({ wraps: [{ folder: '.', prompt: { userSuffix: '  ' } }] })).toBeNull();
    expect(
      ruleTokens({ items: [{ source: 'AGENTS.md', tokens: 120, rule: true, pack: false, pin: false, off: false }, { source: 'goal', tokens: 5, rule: false, pack: false, pin: false, off: false }] }),
    ).toBe(120);
  });
});

describe('threadLabel', () => {
  const hour = 3_600_000;
  const now = 100 * hour;
  const t = (over: Partial<AgentThreadHeader>): AgentThreadHeader => ({ id: '82107ed8d58c', goal: '', provider: 'p', model: 'm', created_ms: 1, ...over });
  const ctx = { nowMs: now, scope: 'apps/cli', mainId: 'main' };

  it('names a thread status that is not idle', () => {
    expect(threadLabel(t({ last_ms: now - hour, status: 'done', scope: 'apps/cli' }), ctx).detail).toBe('done · 1h ago');
    expect(threadLabel(t({ last_ms: now - hour, status: 'blocked', scope: 'apps/cli' }), ctx).detail).toBe('blocked · 1h ago');
    expect(threadLabel(t({ last_ms: now - hour, status: 'idle', scope: 'apps/cli' }), ctx).detail).toBe('1h ago');
  });

  it('labels with the preview and a muted age and scope, never the raw id', () => {
    expect(threadLabel(t({ preview: 'Fix the parser', last_ms: now - 3 * hour, scope: 'apps/cli' }), ctx)).toEqual({ label: 'Fix the parser', detail: '3h ago' });
    expect(threadLabel(t({ last_ms: now - 2 * 24 * hour, scope: 'apps/web' }), ctx)).toEqual({ label: 'Empty thread', detail: '2d ago · apps/web' });
    expect(threadLabel(t({ id: 'main', last_ms: now, archived: true, delegated_by_call: 'c1' }), ctx)).toEqual({
      label: 'Main · you',
      detail: 'just now · delegated · archived',
    });
    expect(threadLabel(t({ title: 'Named', goal: 'goal', preview: 'p', created_ms: now - 5 * 60_000 }), { ...ctx, scope: null }).label).toBe('Named');
    expect(threadLabel(t({ created_ms: now - 5 * 60_000, scope: 'x' }), { ...ctx, scope: null }).detail).toBe('5m ago');
  });

  it('adds the tokens and estimated cost, and nothing for a CLI instance', () => {
    const usage = { input_tokens: 10_000, output_tokens: 2_000, cache_read_tokens: 0, cache_write_tokens: 0 };
    const priced = { tokensReported: true, microUsd: 80_000, priceSource: 'built-in 2026-11-10' };
    expect(threadLabel(t({ last_ms: now - hour, scope: 'apps/cli', usage, cost: priced }), ctx).detail).toBe('1h ago · 12.0k tok · ~$0.08');
    const cli = { tokensReported: false, microUsd: null, priceSource: null };
    expect(threadLabel(t({ provider: 'cli:claude', last_ms: now - hour, scope: 'apps/cli', usage: { ...usage, input_tokens: 0, output_tokens: 0 }, cost: cli }), ctx).detail).toBe('1h ago');
  });

  it('reads ages as relative time', () => {
    expect(timeAgo(now, now + 10)).toBe('just now');
    expect(timeAgo(now, now - 59 * 60_000)).toBe('59m ago');
    expect(timeAgo(now, now - 100 * 24 * hour)).toBe('3mo ago');
    expect(timeAgo(1000 * 24 * hour, 0)).toBe('2y ago');
  });
});

describe('thread switcher', () => {
  const ctx = { nowMs: 10_000_000, scope: null, mainId: 'main' };
  const t = (id: string, over: Partial<AgentThreadHeader> = {}): AgentThreadHeader => ({ id, provider: 'p', model: 'm', created_ms: 1, goal: '', ...over }) as AgentThreadHeader;

  it('names the main thread, an earlier main thread and a titled thread apart', () => {
    expect(threadName(t('main', { goal: 'Main' }), 'main')).toBe('Main · you');
    expect(threadName(t('old', { goal: 'Main' }), 'main')).toBe('Main (earlier)');
    expect(threadName(t('named', { goal: 'Main', title: 'Main' }), 'main')).toBe('Main');
    expect(threadName(t('x', { goal: 'Fix it' }), 'main')).toBe('Fix it');
  });

  it('folds empty threads into one disabled row, but keeps the open one, main and fork parents', () => {
    const rows = [t('main'), t('e1'), t('e2'), t('open'), t('parent'), t('kid', { goal: 'Try', parent: 'parent' }), t('work', { goal: 'Work' })].map((thread) => ({ thread, depth: thread.parent ? 1 : 0 }));
    const options = switcherOptions(rows, 'open', ctx);
    expect(options.map((o) => o.value)).toEqual(['main', 'open', 'parent', 'kid', 'work', '']);
    expect(options.at(-1)).toMatchObject({ label: '2 empty threads (in the Threads drawer)', disabled: true });
    expect(options.find((o) => o.value === 'kid')?.label).toBe('\u2003└ Try');
    expect(switcherOptions(rows.slice(0, 1), null, ctx).some((o) => o.disabled)).toBe(false);
  });
});

describe('threadTree', () => {
  it('sorts by last activity, newest first, with main pinned on top', () => {
    const t = (id: string, created_ms: number, last_ms: number) => ({ id, goal: id, provider: 'p', model: 'm', created_ms, last_ms });
    const tree = threadTree([t('a', 1, 50), t('main', 2, 3), t('b', 3, 40), t('c', 4, 4)], 'main');
    expect(tree.map((n) => n.thread.id)).toEqual(['main', 'a', 'b', 'c']);
  });

  it('puts the main thread first and nests forks under their parent', () => {
    const t = (id: string, created_ms: number, parent?: string) => ({ id, goal: id, provider: 'p', model: 'm', created_ms, parent });
    const tree = threadTree([t('old', 1), t('main', 2), t('fork', 3, 'main'), t('fork2', 4, 'fork'), t('new', 5), t('orphan', 6, 'gone')], 'main');
    expect(tree.map((n) => `${n.depth}:${n.thread.id}`)).toEqual(['0:main', '1:fork', '2:fork2', '0:orphan', '0:new', '0:old']);
  });

  it('puts threads that need the user first: blocked, error, done, working, then idle', () => {
    const t = (id: string, last_ms: number, status: AgentThreadStatus, parent?: string) => ({ id, goal: id, provider: 'p', model: 'm', created_ms: 1, last_ms, status, parent });
    const tree = threadTree(
      [t('main', 9, 'idle'), t('run', 8, 'working'), t('fin', 7, 'done'), t('old', 1, 'idle'), t('ask', 1, 'blocked', 'old'), t('bad', 2, 'error')],
      'main',
    );
    expect(tree.map((n) => n.thread.id)).toEqual(['old', 'ask', 'bad', 'fin', 'run', 'main']);
  });

  it('prefixes a row with its state unless idle', () => {
    expect(statusPrefix({ status: 'error' })).toBe('error · ');
    expect(statusPrefix({ status: 'idle' })).toBe('');
    expect(statusPrefix({ status: 'idle', interrupted_wait: true })).toBe('interrupted wait · ');
    expect(statusPrefix({ status: 'working', interrupted_wait: true })).toBe('working · ');
    expect(statusPrefix({})).toBe('');
  });

  it('says how long a stalled run has been quiet', () => {
    expect(statusPrefix({ status: 'working', stalled_secs: 150 })).toBe('working · stalled 3 min · ');
    expect(stalledText(45)).toBe('stalled 45 s');
  });

  it('adds a rate limit and its reset time in local time', () => {
    const reset = new Date();
    reset.setHours(23, 59, 0, 0);
    const time = reset.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
    const limit = { status: 429, reset_ms: reset.getTime(), at_ms: 1, message: 'slow down' };
    expect(statusPrefix({ status: 'error', rate_limit: limit })).toBe(`error · rate limit, resets ${time} · `);
    expect(rateLimitText({ at_ms: 1, message: '' })).toBe('rate limit · ');
    expect(rateLimitText(undefined)).toBe('');
  });

  it('sorts a flat list by attention, then newest first', () => {
    const t = (id: string, last_ms: number, status?: AgentThreadStatus) => ({ id, goal: id, provider: 'p', model: 'm', created_ms: 1, last_ms, status });
    expect(byAttention([t('a', 9), t('b', 1, 'done'), t('c', 5, 'blocked'), t('d', 3, 'done')]).map((x) => x.id)).toEqual(['c', 'd', 'b', 'a']);
  });
});

describe('worktree helpers', () => {
  it('classifies diff lines and builds the merge command', () => {
    expect(['diff --git a/x b/x', '--- a/x', '+++ b/x', '@@ -1 +1 @@', '+new', '-old', ' same'].map(diffLineClass)).toEqual([
      'file',
      'file',
      'file',
      'hunk',
      'add',
      'del',
      '',
    ]);
    expect(mergeCommand('connor/abc')).toBe('git merge connor/abc');
  });
});

describe('change request helpers', () => {
  it('labels open requests and their origin', () => {
    expect(requestsLabel([])).toBeNull();
    expect(requestsLabel([{ status: 'dismissed' }])).toBeNull();
    expect(requestsLabel([{ status: 'open' }, { status: 'accepted' }, { status: 'open' }])).toBe('Requests (2)');
    expect(requestOrigin({ from_scope: 'apps/cli', from_thread: 'abc' })).toBe('from apps/cli · thread abc');
    expect(requestOrigin({ from_scope: '.', from_thread: 'abc' })).toBe('from repo root · thread abc');
  });
});

describe('contextTabs', () => {
  it('labels each tab with its size', () => {
    const preview = {
      totalTokens: 674,
      items: [
        { source: 'AGENTS.md', tokens: 470, rule: true, pack: false, pin: false, off: false },
        { source: 'instructions', tokens: 95, rule: false, pack: false, pin: false, off: false },
        { source: 'pack: spec', tokens: 60, rule: false, pack: true, pin: false, off: false },
        { source: 'pack: edges', tokens: 49, rule: false, pack: true, pin: false, off: false },
      ],
      wraps: [{ folder: '.', prompt: { userPrefix: 'Be brief.' } }],
      tools: [{ name: 'read_file', description: 'Read', inputSchema: {}, tokens: 40 }],
      toolsTokens: 40,
    };
    expect(contextTabs(preview, { messages: 4, contextTokens: 3200, summary: 'x' }).map((t) => t.label)).toEqual([
      'Message',
      'System ~674',
      'Pack ~109',
      'Prefix/suffix · 1',
      'Rules ~470',
      'Tools ~40',
      'History · 4 + summary',
    ]);
    expect(contextTabs(null, { messages: 0, contextTokens: 0, summary: null }).map((t) => t.label)).toEqual([
      'Message',
      'System',
      'Pack',
      'Prefix/suffix',
      'Rules',
      'Tools',
      'History',
    ]);
  });
});

describe('delegation', () => {
  const transcript: TranscriptEntry[] = [
    { kind: 'tool_call' as const, id: 'd1', name: 'delegate', input: { component: 'a/c', task: 'x' } },
    { kind: 'tool_result' as const, id: 'd1', content: 'done', is_error: false },
    { kind: 'tool_call' as const, id: 'd2', name: 'delegate', input: { component: 'a/e', task: 'y' } },
    { kind: 'tool_call' as const, id: 'r1', name: 'read_file', input: { path: 'a' } },
  ];
  const threads = [
    { id: 'p', goal: '', provider: 'anthropic', model: 'm', created_ms: 1 },
    { id: 'c1', goal: 'x', provider: 'anthropic', model: 'm', created_ms: 2, parent: 'p', delegated_by_call: 'd1' },
  ];

  it('links a delegate call to its child thread and outcome', () => {
    const call = (i: number) => transcript[i] as Extract<TranscriptEntry, { kind: 'tool_call' }>;
    const done = delegationOf(call(0), transcript, threads, 'p');
    expect(done).toEqual({ component: 'a/c', child: threads[1], outcome: 'ok' });
    expect(delegationLine(done!)).toBe('→ delegated to a/c (thread c1) ✓');
    const running = delegationOf(call(2), transcript, threads, 'p');
    expect(delegationLine(running!)).toBe('→ delegated to a/e …');
    expect(delegationOf(call(3), transcript, threads, 'p')).toBeNull();
    expect(delegationLine({ component: 'a/c', child: null, outcome: 'failed' })).toBe('→ delegated to a/c ✗');
  });
});

describe('event notes', () => {
  it('shows compaction', () => {
    const note = eventNote({ type: 'compacted', summary: 's', removed_messages: 3, tokens_before: 50, tokens_after: 10 });
    expect(note).toBe('Compacted: ~50 → ~10 tokens (3 older message(s) into the summary)');
  });

  it('shows pruning', () => {
    expect(eventNote({ type: 'pruned', results: 2, chars_before: 50, chars_after: 10 })).toBe('Pruned 2 old tool result(s) (50 → 10 chars)');
  });
});

describe('runStateReducer', () => {
  it('runs an operation to the end', () => {
    const on = runStateReducer(IDLE_RUN, { type: 'op', label: 'Forking…' });
    expect(on).toEqual({ kind: 'op', label: 'Forking…' });
    expect(runStateReducer(on, { type: 'op-end' })).toEqual(IDLE_RUN);
  });

  it('keeps a run when an operation starts or ends during it', () => {
    const running = runStateReducer(IDLE_RUN, { type: 'run', label: 'Agent working…' });
    expect(runStateReducer(running, { type: 'op', label: 'Other' })).toBe(running);
    expect(runStateReducer(running, { type: 'op-end' })).toBe(running);
    expect(runStateReducer(running, { type: 'run-end' })).toEqual(IDLE_RUN);
  });

  it('lets a run follow an operation that is still open', () => {
    const op = runStateReducer(IDLE_RUN, { type: 'op', label: 'Starting…' });
    const running = runStateReducer(op, { type: 'run', label: 'Agent working…' });
    expect(running.kind).toBe('running');
    // The run ends, then the operation's `finally` clears nothing further.
    expect(runStateReducer(runStateReducer(running, { type: 'run-end' }), { type: 'op-end' })).toEqual(IDLE_RUN);
  });
});

describe('the live reply of a model call that streams', () => {
  const run = (events: AgentEvent[], from = NO_LIVE_REPLY) => events.reduce(liveReplyStep, from);
  const text = (t: string): AgentEvent => ({ type: 'message_delta', text: t });
  const reasoning = (t: string): AgentEvent => ({ type: 'reasoning_delta', text: t });

  it('grows piece by piece and is dropped when the stream starts again', () => {
    const live = run([reasoning('look '), reasoning('first'), text('Hel'), text('lo')]);
    expect(live).toEqual({ text: 'Hello', reasoning: 'look first', settled: false });
    expect(run([{ type: 'stream_reset' }, text('Again')], live)).toEqual({ text: 'Again', reasoning: '', settled: false });
    expect(run([{ type: 'usage', usage: {} }], live)).toBe(live);
  });

  it('stays until the saved transcript has the reply, then gives way to it', () => {
    const live = run([text('Hello')]);
    // An older transcript read (before the call ended) keeps the live text on screen.
    expect(liveReplySaved(live)).toBe(live);
    const ended = run([{ type: 'message', text: 'Hello' }, { type: 'phase', machine: 'm', phase: 'ended', last: null }], live);
    expect(ended).toEqual({ text: 'Hello', reasoning: '', settled: true });
    expect(liveReplySaved(ended)).toBe(NO_LIVE_REPLY);
    // The next model call starts a new reply.
    expect(run([text('Next')], ended)).toEqual({ text: 'Next', reasoning: '', settled: false });
    // A call with no pieces settles nothing.
    expect(run([{ type: 'tool_call', id: 'c', name: 'n', input: {} }])).toBe(NO_LIVE_REPLY);
  });

  it('names the pieces, which are never kept, and shows the end of long reasoning', () => {
    expect([text('a'), reasoning('b'), { type: 'stream_reset' }, { type: 'message', text: 'a' }].map(isStreamPiece)).toEqual([true, true, true, false]);
    expect(liveReasoningTail(' short ')).toBe('short');
    const long = `${'x'.repeat(700)}\nlast line`;
    expect(liveReasoningTail(long)).toBe('…last line');
    expect(liveReasoningTail('y'.repeat(700))).toBe(`…${'y'.repeat(600)}`);
  });
});

describe('the live status of a delegated child', () => {
  const progress = (steps: number, tool: string | null, todos = 0): AgentEvent => ({
    type: 'delegate_progress',
    tool_call_id: 'd1',
    child_thread: 'c9',
    component: 'a/c',
    progress: { steps, phase: tool ? 'running_tools' : 'calling_model', tool, todos_done: todos ? 1 : 0, todos_total: todos },
  });

  it('shows the step, the active tool or the phase, and the todo count', () => {
    expect(childLineStep(null, progress(1, null))).toBe('⇢ a/c (thread c9): step 1 · thinking');
    expect(childLineStep('old', progress(3, 'read_file', 5))).toBe('⇢ a/c (thread c9): step 3 · read_file · todo 1/5');
    expect(childProgressLine({ component: 'x', child_thread: 't', progress: { steps: 2, phase: 'paused', tool: null, todos_done: 0, todos_total: 0 } })).toBe(
      '⇢ x (thread t): step 2 · waiting for approval',
    );
  });

  it('goes when the delegation pauses or ends, and stays for other events', () => {
    const line = childLineStep(null, progress(1, null));
    expect(childLineStep(line, { type: 'usage', usage: {} })).toBe(line);
    expect(childLineStep(line, { type: 'delegated', tool_call_id: 'd1', child_thread: 'c9', component: 'a/c', status: 'done' })).toBeNull();
    expect(childLineStep(line, { type: 'tool_result', id: 'x', content: '', is_error: false })).toBe(line);
  });

  it('shows waiting on N threads while a lead waits, until the result (#657)', () => {
    const waiting = childLineStep(null, { type: 'threads_waiting', tool_call_id: 'w1', threads: 3 });
    expect(waiting).toBe('⏳ waiting on 3 threads');
    expect(childLineStep(null, { type: 'threads_waiting', tool_call_id: 'w1', threads: 1 })).toBe('⏳ waiting on 1 thread');
    expect(childLineStep(waiting, { type: 'usage', usage: {} })).toBe(waiting);
    expect(childLineStep(waiting, { type: 'tool_result', id: 'w1', content: 'wait ended', is_error: false })).toBeNull();
  });
});

describe('prompt part toggles (#728)', () => {
  it('only rules and pack sections can be turned off, and a toggle flips one source', () => {
    expect(toggleable({ rule: true, pack: false })).toBe(true);
    expect(toggleable({ rule: false, pack: true })).toBe(true);
    expect(toggleable({ rule: false, pack: false })).toBe(false);
    expect(togglePart(['a'], 'b')).toEqual(['a', 'b']);
    expect(togglePart(['a', 'b'], 'a')).toEqual(['b']);
  });

  it('rule and pack sizes leave out the parts turned off', () => {
    const items = [
      { source: 'AGENTS.md', tokens: 10, rule: true, pack: false, pin: false, off: false },
      { source: 'a/AGENTS.md', tokens: 5, rule: true, pack: false, pin: false, off: true },
      { source: 'pack: edges', tokens: 7, rule: false, pack: true, pin: false, off: true },
    ];
    expect(ruleTokens({ items })).toBe(10);
    expect(packTokens({ items })).toBe(0);
  });
});
