import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { AgentThreadView, PromptPreview, RunActionView } from '../../api/types.js';
import type { PrState } from '../../forge/PrPanel.js';
import { NO_LIVE_REPLY, promptWarning, RULES_BUDGET_TOKENS } from '../agentView.js';
import type { RunActionsState } from '../RunOutput.js';
import { Composer, StopTreeButton } from './Composer.js';
import { ActionsMenu, StatusStrip } from './StatusStrip.js';
import { Transcript } from './Transcript.js';
import { InterruptedWaitBanner } from './ApprovalBanner.js';
import { ThreadDialogs } from './ThreadDialogs.js';
import { partKind, previewSummary } from './ScopePreview.js';
import { ThreadMenu } from './ThreadHeader.js';
import type { ComposerState } from './useComposer.js';

const noop = () => undefined;
const asyncNoop = async () => undefined;

const thread = (over: Partial<AgentThreadView> = {}) =>
  ({
    id: 't1',
    goal: 'goal',
    scope: 'apps/web',
    provider: 'anthropic',
    model: 'm',
    transcript: [],
    contextTokens: 12_000,
    worktree: { path: '.connor-state/worktrees/t1', branch: 'connor/t1', base: 'abcdef0123456', exists: true },
    ...over,
  }) as unknown as AgentThreadView;

const action = (name: string, state: RunActionView['state']): RunActionView => ({ name, command: `npm run ${name}`, state, exitCode: null, output: '' });

const runState = (actions: RunActionView[]): RunActionsState => ({ actions, open: null, setOpen: noop, error: '', act: noop });

const prState = (over: Partial<PrState> = {}): PrState => ({
  forge: {},
  draft: null,
  setDraft: noop,
  panel: null,
  work: '',
  error: '',
  toggleDraft: noop,
  toggleChecks: noop,
  loadChecks: asyncNoop,
  confirm: noop,
  fix: noop,
  onPrompt: noop,
  ...over,
});

const preview = (over: Partial<PromptPreview> = {}): PromptPreview => ({ userMessage: '', system: '', items: [], totalTokens: 0, wraps: [], promptHooks: [], pack: '', tools: [], toolsTokens: 0, ...over });

function strip(t: AgentThreadView) {
  return renderToStaticMarkup(
    <StatusStrip
      thread={t}
      mainId={null}
      busy=""
      diff={null}
      toggleDiff={asyncNoop}
      removing="idle"
      setRemoving={noop}
      removeWorktree={asyncNoop}
      deleting={null}
      setDeleting={noop}
      deleteThread={asyncNoop}
      setNotes={noop}
      setInput={noop}
      onApplied={noop}
      requestsLabel={null}
      requestsOpen={false}
      toggleRequests={noop}
    />,
  );
}

function composer(p: { preview?: PromptPreview | null; plan?: boolean }) {
  const state = {
    input: '',
    images: [],
    mentionItems: [],
    popupCommands: [],
    history: [],
    hintsOpen: false,
    composerRef: { current: null },
  } as unknown as ComposerState;
  return renderToStaticMarkup(
    <Composer
      thread={thread({ plan: p.plan ?? false } as Partial<AgentThreadView>)}
      busy=""
      running={false}
      error=""
      model={{ label: 'claude-x', title: 'This thread: anthropic claude-x' }}
      onModel={noop}
      center={null}
      setCenter={noop}
      preview={p.preview ?? null}
      contextBox={null}
      setContextBox={noop}
      saveContext={asyncNoop}
      composer={state}
      queued={[]}
      dropQueued={asyncNoop}
      sendQueue={noop}
      setPlan={asyncNoop}
      plan={{ onShow: noop }}
      stopRun={asyncNoop}
      submit={noop}
      pickCommand={noop}
    />,
  );
}

describe('agent panel chrome', () => {
  it('shows the worktree, GitHub and run rows as one status strip with an Actions menu', () => {
    const html = strip(thread());
    expect(html.match(/class="agent-strip"/g)).toHaveLength(1);
    // A worktree thread shows its branch (the scope is in the title); Diff, Copy cd and
    // Open in terminal moved into the Actions menu.
    expect(html).toContain('connor/t1');
    expect(html).not.toContain('>Diff<');
    expect(html).not.toContain('>Copy cd<');
    expect(html).not.toContain('>Open in terminal<');
    expect(html).toContain('Actions ▾');
    // The actions are in the closed menu, not in rows of their own.
    expect(html).not.toContain('Draft PR');
    expect(html).not.toContain('Copy merge');
    expect(html).not.toContain('aria-label="GitHub"');
    expect(html).not.toContain('aria-label="Run actions"');
  });

  it('keeps one Actions menu (the thread actions only) for a thread without a worktree folder', () => {
    const html = strip(thread({ worktree: null } as Partial<AgentThreadView>));
    expect(html).toContain('apps/web');
    expect(html.match(/Actions ▾/g)).toHaveLength(1);
    expect(html).toContain('Thread actions: inspect');
    expect(html).not.toContain('>Diff<');
    expect(html).not.toContain('Copy cd');
    expect(html).not.toContain('Open in terminal');
  });

  it('lists merge, apply, run actions and the pull request in the Actions menu', () => {
    const items = (pr: PrState) =>
      [...renderToStaticMarkup(<ActionsMenu applying={false} run={runState([action('dev', 'running'), action('test', 'exited')])} pr={pr} close={noop} diffOpen={false} onDiff={noop} onCopyCd={noop} onTerminal={noop} onCopyMerge={noop} onApply={noop} />).matchAll(/role="menuitem"[^>]*>([^<]*)</g)].map(
        (m) => m[1],
      );
    expect(items(prState())).toEqual(['Show diff', 'Copy cd', 'Open in terminal', 'Copy merge command', 'Apply to main checkout…', 'Stop dev', 'running', 'Start test', 'exited 0', 'Draft PR…']);
    const linked = prState({ forge: { pr: { repo: 'o/r', number: 7, title: 'x', url: 'u' } } });
    expect(items(linked).slice(-2)).toEqual(['Push…', 'Checks']);
  });

  it('puts the model chip beside Plan in the composer footer, without the context pills', () => {
    const html = composer({});
    const bar = html.slice(html.indexOf('agent-input-bar'));
    expect(bar).toContain('aria-label="Model claude-x; change the model"');
    expect(bar.indexOf('agent-model-chip')).toBeLessThan(bar.indexOf('plan-toggle'));
    expect(html).not.toContain('role="tablist"');
    expect(html).not.toContain('prompt-warn');
  });

  it('keeps a prompt warning in the composer when a prefix or suffix wraps the prompt', () => {
    const wraps = preview({ wraps: [{ path: '.connor.jsonc', prompt: { userPrefix: 'Be brief.' } }] as unknown as PromptPreview['wraps'] });
    expect(composer({ preview: wraps })).toMatch(/class="sm ghost prompt-warn"[^>]*>⚠ prefix active</);
  });

  it('opens the prompt views from Inspect prompt… in the thread menu', () => {
    const html = renderToStaticMarkup(
      <ThreadMenu
        thread={thread()}
        threads={[]}
        threadPicker={0}
        showArchived={false}
        setShowArchived={noop}
        mainId={null}
        labelContext={{ nowMs: 0, scope: '.', mainId: null }}
        busy=""
        models={null}
        threadModel={null}
        removing="idle"
        setRemoving={noop}
        open={asyncNoop}
        setForkDraft={noop}
        setNewDraft={noop}
        refreshModels={asyncNoop}
        run={asyncNoop}
        setThread={noop}
        setNotes={noop}
        refreshList={asyncNoop}
        showError={noop}
        archiveThread={asyncNoop}
        onDelete={noop}
        onInspectPrompt={noop}
        close={noop}
      />,
    );
    expect(html).toMatch(/role="menuitem"[^>]*>Inspect prompt…</);
  });
});

describe('promptWarning', () => {
  it('warns when rules are over budget, then when the prompt is wrapped, else not', () => {
    expect(promptWarning(null)).toBeNull();
    expect(promptWarning(preview())).toBeNull();
    const over = preview({ items: [{ source: 'AGENTS.md', tokens: RULES_BUDGET_TOKENS + 1, rule: true, pack: false }] as PromptPreview['items'] });
    expect(promptWarning(over)?.tab).toBe('rules');
    const wrapped = preview({ wraps: [{ path: 'x', prompt: { systemSuffix: 's' } }] as unknown as PromptPreview['wraps'] });
    expect(promptWarning(wrapped)).toMatchObject({ tab: 'wraps', label: 'suffix active' });
  });
});

describe('new thread dialog (#657)', () => {
  const dialog = (orchestrate?: boolean) =>
    renderToStaticMarkup(
      <ThreadDialogs
        thread={null}
        threads={[]}
        busy=""
        models={null}
        threadModel={null}
        showArchived={false}
        mainId={null}
        labelContext={{ nowMs: 1, scope: null, mainId: null }}
        rewindOpen={false}
        setRewindOpen={noop}
        forkDraft={null}
        setForkDraft={noop}
        selectionDraft={null}
        setSelectionDraft={noop}
        newDraft={{ scope: '.', goal: '', model: '', orchestrate }}
        setNewDraft={noop}
        fork={asyncNoop}
        startThread={asyncNoop}
        continueWith={asyncNoop}
      />,
    );

  it('has a Lead thread switch, off unless the user turns it on, and no native select', () => {
    const off = dialog();
    expect(off).toContain('<span>Lead thread</span>');
    expect(off).toMatch(/role="switch" aria-checked="false"/);
    expect(off).not.toMatch(/<sel[e]ct/);
    expect(dialog(true)).toMatch(/role="switch" aria-checked="true" class="choice on"/);
    expect(dialog(true)).toContain('On: this thread may start threads');
  });
});

describe('context before Start (#728)', () => {
  const dialogs = (over: Partial<Parameters<typeof ThreadDialogs>[0]>) =>
    renderToStaticMarkup(
      <ThreadDialogs
        thread={null}
        threads={[]}
        busy=""
        models={null}
        threadModel={null}
        showArchived={false}
        mainId={null}
        labelContext={{ nowMs: 1, scope: null, mainId: null }}
        rewindOpen={false}
        setRewindOpen={noop}
        forkDraft={null}
        setForkDraft={noop}
        selectionDraft={null}
        setSelectionDraft={noop}
        newDraft={null}
        setNewDraft={noop}
        fork={asyncNoop}
        startThread={asyncNoop}
        continueWith={asyncNoop}
        {...over}
      />,
    );

  it('the new-thread dialog and "Context for this component" show the scope\'s context', () => {
    const html = dialogs({ newDraft: { scope: 'apps/web', goal: '', model: '', title: 'Context for this component' } });
    expect(html).toContain('<h3>Context for this component</h3>');
    expect(html).toContain('Context for apps/web');
    expect(html).toContain('Loading the context…');
  });

  it('"Agent with this selection" shows it for a new thread only', () => {
    const draft = { scope: 'apps/web', goal: '', context: 'sel', where: 'new' as const, target: '', model: '' };
    expect(dialogs({ selectionDraft: draft })).toContain('Context for apps/web');
    expect(dialogs({ selectionDraft: { ...draft, where: 'continue' } })).not.toContain('Context for apps/web');
  });

  it('sums the parts sent, without the parts turned off', () => {
    const item = (source: string, tokens: number, over: Partial<PromptPreview['items'][number]> = {}) => ({ source, tokens, rule: false, pack: false, pin: false, off: false, ...over });
    const items = [item('instructions', 100), item('AGENTS.md', 50, { rule: true }), item('a/AGENTS.md', 30, { rule: true, off: true }), item('pack: spec', 40, { pack: true })];
    expect(previewSummary({ items, totalTokens: 190 })).toBe('System prompt ~190 tokens · 1 rule part ~50 · scope pack ~40');
    expect(partKind(item('pin: x', 1, { pin: true }))).toBe('pinned');
  });
});

describe('interrupted wait banner (#657)', () => {
  it('asks to resume a lead whose wait a restart interrupted, and hides during a run', () => {
    const banner = (over: Partial<AgentThreadView>) =>
      renderToStaticMarkup(<InterruptedWaitBanner thread={thread(over)} busy="" resume={noop} />);
    const html = banner({ interruptedWait: { threads: 2, remainingSecs: 300 } });
    expect(html).toContain('Interrupted wait — Resume?');
    expect(html).toContain('waited on 2 threads (5 min left)');
    expect(html).toContain('>Resume</button>');
    expect(banner({ interruptedWait: { threads: 1, remainingSecs: 0 } })).toContain('its time is up');
    expect(banner({ interruptedWait: { threads: 1, remainingSecs: 9 }, running: true })).toBe('');
    expect(banner({})).toBe('');
  });

  it('offers a lead Stop all, which asks before it stops the lead and its children', () => {
    const closed = renderToStaticMarkup(<StopTreeButton stopTree={asyncNoop} />);
    expect(closed).toContain('>Stop all</button>');
    expect(closed).not.toContain('alertdialog');
    const asking = renderToStaticMarkup(<StopTreeButton stopTree={asyncNoop} asking />);
    expect(asking).toMatch(/role="alertdialog" aria-label="Stop lead and children"/);
    expect(asking).toContain('>Stop lead and children</button>');
    expect(asking).toContain('>Cancel</button>');
  });
});

describe('saved reasoning', () => {
  it('shows a collapsed Thinking section before the reply', () => {
    const t = thread({ transcript: [{ kind: 'reasoning', text: 'Read a.rs first.' }, { kind: 'assistant', text: 'Done.' }] } as Partial<AgentThreadView>);
    const html = renderToStaticMarkup(
      <Transcript
        thread={t}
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
        open={asyncNoop}
        acceptRequest={asyncNoop}
        dismissRequest={asyncNoop}
      />,
    );
    expect(html).toMatch(/<details data-entry="0" class="agent-thinking"><summary>Thinking<\/summary><div class="agent-thinking-text">Read a.rs first.<\/div><\/details>/);
    // Each line carries its transcript index, so a thread search result can scroll to it.
    expect(html).toMatch(/<div data-entry="1" class="chat-msg assistant">/);
    expect(html.indexOf('agent-thinking')).toBeLessThan(html.indexOf('Done.'));
  });
});
