import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { cardFace, cardStatus } from './archview/cardStatus.js';
import { UiModeProvider, type UiMode } from './ui/uiMode.js';
import { CenterTabBar } from './workspace/CenterTabBar.js';
import { centerTabs } from './workspace/centerTabs.js';
import { TopBar } from './workspace/toolbar/TopBar.js';

const noop = () => undefined;
const inMode = (mode: UiMode, node: React.ReactNode) => renderToStaticMarkup(<UiModeProvider initial={mode}>{node}</UiModeProvider>);
const tabs = (mode: UiMode) =>
  inMode(mode, <CenterTabBar tabs={centerTabs('diff', { thread: true, worktree: true, file: null })} active="diff" onPick={noop} />);
const top = (mode: UiMode) =>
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
    />,
  );

describe('Simple mode', () => {
  it('names the center views in plain words; Expert keeps the terms', () => {
    const simple = tabs('simple');
    for (const w of ['Map<', 'All tasks<', 'See changes<']) expect(simple).toContain(w);
    const expert = tabs('expert');
    for (const w of ['Chart<', 'Fleet<', 'Diff<']) expect(expert).toContain(w);
  });

  it('says what is missing in the top bar and hides the commit; Expert shows both', () => {
    const simple = top('simple');
    expect(simple).toContain('Connect an AI');
    expect(simple).toContain("Connor can&#x27;t run tests here yet");
    expect(simple).not.toContain('94dce9b3');
    const expert = top('expert');
    expect(expert).toContain('No model');
    expect(expert).toContain('Gate off: repo not trusted');
    expect(expert).toContain('94dce9b3');
  });

  it('gives each card status a plain name', () => {
    const face = (status: 'approved' | 'draft', hasSpec: boolean | null) => cardFace(cardStatus({ status, freshness: { state: 'fresh' } } as never, hasSpec), 90).plain;
    expect([face('approved', true), face('draft', true), face('draft', false)]).toEqual(['Reviewed', 'Needs your review', 'Not described yet']);
  });
});
