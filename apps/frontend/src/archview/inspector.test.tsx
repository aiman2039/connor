import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { cardStatus } from './cardStatus.js';
import { coveredLine, layerTag } from './inspector.js';
import { EdgeCalls, InspectorHead, SpecCoverage } from './InspectorBlocks.js';

const noop = () => undefined;

describe('inspector blocks', () => {
  it('writes the layer as L<n> and its name, and nothing for a card with no layer', () => {
    const order = ['interface', 'orchestration', 'core'];
    expect(layerTag(1, order)).toBe('L2 · Orchestration');
    expect(layerTag(null, order)).toBeNull();
    expect(layerTag(3, order)).toBeNull();
  });

  it('shows the head with icon, name, layer and the status pill of the component', () => {
    const status = cardStatus({ status: 'approved', freshness: { state: 'unreviewed' } }, true);
    const html = renderToStaticMarkup(
      <InspectorHead title="Agent" folderIcon iconPath="apps/backend/src/agent" layer="L2 · orchestration" path="apps/backend/src/agent/.connor.jsonc" status={status} pill={{ text: 'x', className: '' }} />,
    );
    expect(html).toContain('<svg');
    expect(html).toContain('Agent');
    expect(html).toContain('L2 · orchestration');
    expect(html).toContain('is-needs-ok');
    expect(html).toContain('◐ Needs OK');
  });

  it('shows the spec coverage with percent, bar, counts and the items not covered', () => {
    expect(coveredLine(7, 9)).toBe('7 of 9 items covered');
    expect(coveredLine(1, 1)).toBe('1 of 1 item covered');
    const html = renderToStaticMarkup(
      <SpecCoverage
        checked
        onOpen={noop}
        coverage={{ covered: 3, total: 4, percent: 75, items: [{ key: 'k', text: 'apps/x: no `never` line', file: 'apps/x/.connor.md', line: 1 }] }}
      />,
    );
    expect(html).toContain('Spec coverage');
    expect(html).toContain('75%');
    expect(html).toContain('width:75%');
    expect(html).toContain('3 of 4 items covered');
    expect(html).toContain('apps/x: no `never` line');
    // No check: no made-up numbers.
    const none = renderToStaticMarkup(<SpecCoverage checked={false} onOpen={noop} coverage={null} />);
    expect(none).toContain('Run a check');
    expect(none).not.toContain('%');
  });

  it('lists the calls behind an edge with where each one is', () => {
    const html = renderToStaticMarkup(<EdgeCalls labels={['run']} calls={[{ label: 'Runner::run', file: 'apps/a/src/lib.rs', line: 12 }]} onOpen={noop} />);
    expect(html).toContain('Runner::run');
    expect(html).toContain('apps/a/src/lib.rs:12');
    expect(renderToStaticMarkup(<EdgeCalls labels={[]} calls={[]} onOpen={noop} />)).toContain('No call evidence');
  });
});
