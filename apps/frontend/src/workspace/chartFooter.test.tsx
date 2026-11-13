import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { ChartFooter } from './ChartFooter.js';

const noop = () => undefined;
const footer = (checkStale: boolean, checking = false) =>
  renderToStaticMarkup(
    <ChartFooter
      text="4 components"
      noSubComponents={false}
      moreCount={null}
      onShowMore={noop}
      outsideHidden={0}
      denseHint={false}
      offscreen={0}
      onFitAll={noop}
      hubs={0}
      dirty={false}
      checkStale={checkStale}
      onRecheck={noop}
      checking={checking}
      threadText={null}
      claims={null}
      coverage={null}
      boundaries={null}
      legend={null}
      legendOpen={false}
      onLegend={noop}
      selectedCount={0}
    />,
  );

describe('chart footer', () => {
  it('turns a stale check into a Recheck button, disabled while it runs', () => {
    expect(footer(false)).not.toContain('recheck');
    expect(footer(true)).toMatch(/<button class="linkish recheck"[^>]*>Check out of date: Recheck<\/button>/);
    expect(footer(true, true)).toMatch(/<button class="linkish recheck" disabled=""[^>]*>Rechecking…<\/button>/);
  });
});
