import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { describeApprovalPlain, NO_LIVE_REPLY } from './agent/agentView.js';
import { Transcript } from './agent/panel/Transcript.js';
import { ApprovalBanner } from './agent/panel/ApprovalBanner.js';
import { cardFace, cardStatus } from './archview/cardStatus.js';
import { UiModeProvider, type UiMode } from './ui/uiMode.js';
import { CenterTabBar } from './workspace/CenterTabBar.js';
import { centerTabs } from './workspace/centerTabs.js';
import { TopBar } from './workspace/toolbar/TopBar.js';

const noop = () => undefined;
const inMode = (mode: UiMode, node: React.ReactNode) => renderToStaticMarkup(<UiModeProvider initial={mode}>{node}</UiModeProvider>);
const tabs = (mode: UiMode) =>
  inMode(mode, <CenterTabBar tabs={centerTabs('diff', { thread: true, worktree: true, file: null })} active="diff" onPick={noop} />);
const top = (mode: UiMode, extra: Partial<React.ComponentProps<typeof TopBar>> = {}) =>
  inMode(
    mode,
    <TopBar
      activeTab="workspace"
      setActiveTab={noop}
      repo="connor / main"
      scope={null}
      onScope={noop}
      onSearch={noop}
      attention={0}
      onRefreshUsage={noop}
      health="no model"
      healthState="no-model"
      modelAnswered={false}
      gateOff="repo not trusted"
      source="repo-static+scip"
      graphCommit="94dce9b3aa"
      onRescan={noop}
      busy={false}
      {...extra}
    />,
  );

describe('Simple mode', () => {
  it('names the center views in plain words; Expert keeps the terms', () => {
    const simple = tabs('simple');
    for (const w of ['Map<', 'All tasks<', 'See changes<']) expect(simple).toContain(w);
    const expert = tabs('expert');
    for (const w of ['Chart<', 'Fleet<', 'Diff<']) expect(expert).toContain(w);
  });

  it('folds what is missing into one setup checklist and hides the commit; Expert shows the chips', () => {
    const simple = top('simple');
    expect(simple).toContain('Finish setup · 2 of 4');
    expect(simple).not.toContain('Gate off');
    expect(simple).not.toContain('94dce9b3');
    const expert = top('expert');
    expect(expert).toContain('No model');
    expect(expert).toContain('Gate off: repo not trusted');
    expect(expert).toContain('94dce9b3');
  });

  it('shows a signed-in CLI as the AI, not "No model", when there is no API key', () => {
    const models = {
      default: null,
      available: [],
      providers: [],
      instances: [{ id: 'codex', driver: 'codex-cli', displayName: 'Codex CLI', available: true, configDir: '~/.codex' }],
    };
    for (const mode of ['simple', 'expert'] as const) {
      const html = top(mode, { gateOff: null, models });
      expect(html).toContain('Codex CLI');
      expect(html).not.toContain('No model');
      expect(html).not.toContain('Connect an AI');
    }
  });

  it('gives each card status a plain name', () => {
    const face = (status: 'approved' | 'draft', hasSpec: boolean | null) => cardFace(cardStatus({ status, freshness: { state: 'fresh' } } as never, hasSpec), 90).plain;
    expect([face('approved', true), face('draft', true), face('draft', false)]).toEqual(['Reviewed', 'Needs your review', 'Not described yet']);
  });
});

describe('Simple mode conversation', () => {
  it('says what a permission request is about, in plain words', () => {
    const tests = describeApprovalPlain({ kind: 'command', argv: ['npx', 'vitest', 'run'] } as never);
    expect(tests).toMatchObject({ title: 'The agent wants to run the tests', subject: 'npx vitest run', allow: 'Allow once', deny: "Don't run" });
    expect(describeApprovalPlain({ kind: 'command', argv: ['rm', 'x'] } as never).title).toBe('The agent wants to run a command');
    expect(describeApprovalPlain({ kind: 'turn_gate', reason: 'tests failed' } as never)).toMatchObject({ allow: 'Finish anyway', always: null, deny: 'Let it fix them' });
    expect(describeApprovalPlain({ kind: 'write', path: 'apps/x.rs', reason: 'outside scope' } as never).always).toBe('Let it work there too');
  });

  it('folds tool calls into one activity row and offers next steps after the reply', () => {
    const transcript = [
      { kind: 'user', text: 'fix it' },
      { kind: 'tool_call', id: '1', name: 'read_file', input: { path: 'src/a.ts' } },
      { kind: 'tool_result', id: '1', content: 'x', is_error: false },
      { kind: 'tool_call', id: '2', name: 'edit_file', input: { path: 'src/a.ts' } },
      { kind: 'tool_result', id: '2', content: 'ok', is_error: false },
      { kind: 'assistant', text: 'Done.' },
    ];
    const thread = { id: 't', scope: '.', model: 'anthropic/claude-opus-5-5', transcript, permissions: 'ask', notices: [] } as never;
    const render = (mode: UiMode) =>
      inMode(
        mode,
        <Transcript
          thread={thread}
          threads={[]}
          requests={[]}
          requestsOpen={false}
          busy=""
          running={false}
          live={NO_LIVE_REPLY}
          childLine={null}
          shownFrom={0}
          setClearedAt={noop}
          notes={[]}
          threadModel={null}
          composerRef={{ current: null }}
          setInput={noop}
          setForkDraft={noop}
          open={async () => undefined}
          acceptRequest={async () => undefined}
          dismissRequest={async () => undefined}
        />,
      );
    const simple = render('simple');
    expect(simple).toContain('Read 1 file · changed 1 file');
    expect(simple).not.toContain('read_file {');
    expect(simple).toContain('Run the tests');
    expect(simple).toContain('claude-opus-5-5 · included in your plan');
    const expert = render('expert');
    expect(expert).toContain('read_file {');
    expect(expert).not.toContain('Run the tests');
  });
});

describe('ask_user question', () => {
  it('shows the choices and a note in both modes, and waits for a pick', () => {
    const pending = { kind: 'question', question: 'Remember the folder for whom?', choices: [{ label: 'Just me', detail: 'This browser' }, { label: 'Everyone' }], allow_note: true };
    const thread = { id: 't', running: false, pending } as never;
    for (const mode of ['simple', 'expert'] as const) {
      const html = inMode(mode, <ApprovalBanner thread={thread} busy="" decide={noop} open={async () => undefined} />);
      expect(html).toContain('Remember the folder for whom?');
      expect(html).toContain('Just me');
      expect(html).toContain('This browser');
      expect(html).toContain('aria-label="Note"');
      expect(html).toMatch(/<button class="primary" disabled="">Send answer<\/button>/);
      expect(html).toContain('Let the agent decide');
    }
  });
});
