import type { ReactNode } from 'react';
import { AgentSettingsEditor } from './agentSettings/AgentSettingsEditor.js';
import { edgeDetails, evidenceFor, statusLabel, type Proposal, type proposalsByVisiblePair } from './chart/chartView.js';
import type { OverlayEdge } from './chart/claims.js';
import { EdgeFindings } from './lens/EdgeFindings.js';
import { ComponentEdges } from './lens/ComponentEdges.js';
import { EdgeMarks } from './lens/EdgeMarks.js';
import { pairMarks, runtimePairs } from './lens/marks.js';
import { CardFindings } from './fixthread/FixButtons.js';
import { DeclareUsesButton, ExposeButton } from './specedit/SpecButtons.js';
import { canDrill, hasSymbols } from './chart/componentLevel.js';
import { EvidenceGroups } from './chart/EvidenceGroups.js';
import { isUnexposed, unexposedUses } from './chart/exposure.js';
import { META_FILE, SPEC_FILE, componentFile } from './files/componentFiles.js';
import { cardStatus } from './archview/cardStatus.js';
import { layerTag } from './archview/inspector.js';
import { ArchBlock, EdgeCalls, InspectorHead, SpecCoverage } from './archview/InspectorBlocks.js';
import { componentCoverage, gapText } from './claims/coverage.js';
import { layerIndex, layerModel } from './layers/layers.js';
import type { NodeUi } from './chart/nodeUi.js';
import type { CheckDiagnostic, FilePreview, FlowEdge, FlowNode } from './api/types.js';
import { RulesSection, type RulesContext } from './claims/RulesSection.js';

/** Evidence not already in the grouped list: incoming only for components. */
function isExtraEvidence(e: FlowEdge, node: FlowNode): boolean {
  if (!e.evidence) return false;
  return node.kind === 'folder' ? e.to === node.id : e.from === node.id || e.to === node.id;
}

/** What opening a card does, for its button label. */
export const openLabel = (node: FlowNode) => (node.kind !== 'file' ? 'Drill in' : hasSymbols(node.folder) ? 'Open symbols' : 'Open file');

interface Props {
  selected: FlowNode | null;
  selectedEdge: { from: string; to: string } | null;
  selectedUi: NodeUi;
  nodes: FlowNode[];
  edges: FlowEdge[];
  /** Root level: the declared `uses` and flow steps, for pairs with no code edge. */
  declared: FlowEdge[];
  /** The imported runtime trace on the visible cards; null when none is loaded. */
  runtimeSeen: readonly { from: string; to: string }[] | null;
  overlayEdges: OverlayEdge[];
  /** Findings of the last check run (C0019 marks uses of symbols that are not exposed). */
  diagnostics: CheckDiagnostic[];
  /** The check run behind the `Rules` section of a card or an edge. */
  rules: RulesContext;
  proposals: ReturnType<typeof proposalsByVisiblePair>;
  graphCommit: string;
  level: { kind: string; nodes: FlowNode[] };
  levelOwner: FlowNode | null;
  noSubComponents: boolean;
  preview: FilePreview | null;
  descOpenFor: string | null;
  setDescOpenFor: (update: (id: string | null) => string | null) => void;
  nodeCommentDraft: string;
  setNodeCommentDraft: (value: string) => void;
  openFileAt: (file: string, line: number) => void;
  openFileSelected: (node: FlowNode) => boolean;
  openCard: (node: FlowNode) => void;
  /** `Show in code`: opens the component folder in the code tree. */
  showInCode: (node: FlowNode) => void;
  /** Selects the edge between two cards (the component's Dependencies list). */
  onSelectEdge: (from: string, to: string) => void;
  decideProposal: (p: Proposal, approve: boolean) => Promise<void>;
  openScopedThreadForNode: (node: FlowNode) => Promise<void>;
  onAgentHere: (node: FlowNode) => void;
  expandNode: (node: FlowNode) => Promise<void>;
  reviseNode: () => Promise<void>;
  patchUi: (id: string, patch: Partial<NodeUi>) => void;
  /** Sections for the selected card from other views (the state machines list). */
  extraSections?: ReactNode;
}

/** The Inspector dock tab: details and evidence for the selected card or edge. */
export function InspectorTab({
  selected,
  selectedEdge,
  selectedUi,
  nodes,
  edges,
  declared,
  runtimeSeen,
  overlayEdges,
  diagnostics,
  rules,
  proposals,
  graphCommit,
  level,
  levelOwner,
  noSubComponents,
  preview,
  descOpenFor,
  setDescOpenFor,
  nodeCommentDraft,
  setNodeCommentDraft,
  openFileAt,
  openFileSelected,
  openCard,
  showInCode,
  onSelectEdge,
  decideProposal,
  openScopedThreadForNode,
  onAgentHere,
  expandNode,
  reviseNode,
  patchUi,
  extraSections,
}: Props) {
  return (
    <>
      {!selected && selectedEdge && (() => {
        const from = nodes.find((n) => n.id === selectedEdge.from);
        const to = nodes.find((n) => n.id === selectedEdge.to);
        const d = edgeDetails(edges, selectedEdge.from, selectedEdge.to);
        const spec = overlayEdges.find((o) => o.from === from?.folder && o.to === to?.folder);
        const hidden = from && to ? unexposedUses(diagnostics, from.folder, to.folder) : [];
        const seen = runtimePairs(runtimeSeen).has(`${from?.folder}→${to?.folder}`);
        const marks = pairMarks([...edges, ...declared], selectedEdge.from, selectedEdge.to, seen);
        return (
          <div className="edge-inspector">
            <div className="inspector-head">
              <div>
                <h3>
                  {from?.title ?? selectedEdge.from} → {to?.title ?? selectedEdge.to}
                </h3>
                <span className="mono">
                  {from?.folder} → {to?.folder}
                </span>
              </div>
              {spec && <span className={`status overlay-${spec.status}`}>{spec.status}</span>}
            </div>
            {spec && <EdgeFindings edge={spec} diagnostics={diagnostics} openFileAt={openFileAt} />}
            <EdgeMarks marks={marks} traceLoaded={runtimeSeen !== null} />
            {d.kinds.length === 0 && <p className="muted">No dependency facts on this edge (overlay or containment).</p>}
            {d.kinds.length > 0 && (
              <div className="inspector-section">
                <h4>Kind</h4>
                <p>
                  {d.kinds.join(', ')}
                  {d.inferred ? ' · inferred (not resolved from code)' : ''}
                </p>
              </div>
            )}
            {d.labels.length > 0 && (
              <div className="inspector-section">
                <h4>Calls / labels</h4>
                <ul className="evidence-list">{d.labels.map((l) => <li key={l} className="mono">{l}</li>)}</ul>
              </div>
            )}
            {d.types.length > 0 && (
              <div className="inspector-section">
                <h4>Types crossing</h4>
                <ul className="evidence-list">{d.types.map((t) => <li key={t} className="mono">{t}</li>)}</ul>
              </div>
            )}
            {hidden.length > 0 && (
              <div className="inspector-section">
                <h4>Not exposed (C0019)</h4>
                <ul className="evidence-list">
                  {hidden.map((h) => (
                    <li key={`${h.file}:${h.line}`} className="not-exposed">
                      <button className="linkish mono" title={h.help ?? undefined} onClick={() => openFileAt(h.file, h.line ?? 1)}>
                        {h.message}
                      </button>{' '}
                      <ExposeButton finding={h} />
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {d.evidence.length > 0 && (
              <div className="inspector-section">
                <h4>Evidence{graphCommit ? ` @ ${graphCommit.slice(0, 8)}` : ''}</h4>
                <ul className="evidence-list">
                  {d.evidence.map((ev, i) => (
                    <li key={i} className={isUnexposed(hidden, ev.file, ev.line) ? 'not-exposed' : undefined}>
                      <button className="linkish mono" onClick={() => openFileAt(ev.file, ev.line ?? 1)}>
                        {ev.file}
                        {ev.line !== null ? `:${ev.line}` : ''}
                      </button>
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {(() => {
              const group = proposals.get(`${from?.folder}\u2192${to?.folder}`);
              if (!group) return null;
              return (
                <div className="inspector-section">
                  <h4>Proposed by the model · review</h4>
                  <ul className="evidence-list">
                    {group.items.map((p) => (
                      <li key={p.evidence + p.toFolder} className="proposal-item">
                        <div>
                          {p.fromFolder} → {p.toFolder}: {p.label}
                          {p.dataType ? <span className="muted"> ({p.dataType})</span> : null}
                        </div>
                        <button className="linkish mono" onClick={() => openFileAt(p.evidence.replace(/:\d+$/, ''), Number(/:(\d+)$/.exec(p.evidence)?.[1] ?? 1))}>
                          {p.evidence}
                        </button>
                        <div className="row">
                          <button className="primary" onClick={() => void decideProposal(p, true)}>Approve</button>
                          <button className="danger" onClick={() => void decideProposal(p, false)}>Reject</button>
                        </div>
                      </li>
                    ))}
                  </ul>
                </div>
              );
            })()}
            {from?.kind === 'folder' && to?.kind === 'folder' && <RulesSection rules={rules} target={{ edge: { from: from.folder, to: to.folder } }} />}
          </div>
        );
      })()}

      {!selected && !selectedEdge && (
        <div className="empty-state">
          {levelOwner ? (
            <>
              <h3>Inside {levelOwner.title}</h3>
              <p>{levelOwner.oneLiner}</p>
              {noSubComponents && <p className="muted">This component has no sub-components, so the chart shows its files.</p>}
              <p className="note">Click a card or an edge to inspect it.</p>
            </>
          ) : (
            <>
              <h3>Nothing selected</h3>
              <p>Click a node or an edge on the canvas to inspect it.</p>
            </>
          )}
        </div>
      )}

      {selected && (() => {
        const isComponent = selected.kind === 'folder';
        const check = rules.check;
        const hasSpec = check ? check.specs.some((s) => s.component === selected.folder) : null;
        const layers = check ? layerModel(check.specs) : null;
        const cov = isComponent ? componentCoverage(check?.coverage, selected.folder) : null;
        return (
          <>
            <InspectorHead
              title={selected.title}
              folderIcon={selected.kind === 'folder'}
              iconPath={selected.folder}
              icon={isComponent ? check?.specs.find((s) => s.component === selected.folder)?.icon?.name : undefined}
              layer={isComponent && layers ? layerTag(layerIndex(layers, selected.folder), layers.order) : null}
              path={isComponent ? componentFile(selected.folder, META_FILE) : selected.kind === 'file' ? selected.folder : `${selected.folder}:${selected.line ?? '?'}`}
              status={isComponent ? cardStatus(selected, hasSpec) : null}
              pill={{
                className: `status-${selectedUi.status}`,
                text: selected.kind === 'file' ? statusLabel(selectedUi.status, selected) : (selected.kind ?? 'symbol'),
              }}
            />

            <ArchBlock title="Purpose">
              <div className="inspector-summary">
                <p className="lead">{selected.oneLiner}</p>
                <p className={descOpenFor === selected.id ? '' : 'clamp'}>{selected.paragraph}</p>
                {selected.paragraph.length > 180 && (
                  <button className="linkish" onClick={() => setDescOpenFor((id) => (id === selected.id ? null : selected.id))}>
                    {descOpenFor === selected.id ? 'Show less' : 'Show more'}
                  </button>
                )}
              </div>
            </ArchBlock>

            {selected.kind === 'folder' && (
              <ComponentEdges
                id={selected.id}
                edges={[...edges, ...declared]}
                runtimeSeen={runtimeSeen}
                titleOf={(id) => nodes.find((n) => n.id === id)?.title ?? id}
                folderOf={(id) => nodes.find((n) => n.id === id)?.folder}
                cards={nodes.map((n) => n.id)}
                onSelectEdge={onSelectEdge}
                declare={(from, to) => <DeclareUsesButton from={from} to={to} />}
                calls={(from, to) => {
                  const d = edgeDetails(edges, from, to);
                  return <EdgeCalls labels={d.labels} calls={d.evidence} onOpen={openFileAt} />;
                }}
              />
            )}

            {isComponent && (
              <SpecCoverage
                checked={check !== null}
                onOpen={openFileAt}
                coverage={
                  cov && {
                    ...cov,
                    items: cov.gaps.map(({ rule, gap }) => ({ key: `${rule.rule}|${gap.component}|${gap.target}`, text: gapText(rule.rule, gap), file: gap.file, line: gap.line })),
                  }
                }
              />
            )}

            {isComponent && (
              <div className="row arch-actions">
                <button
                  className="primary"
                  disabled={hasSpec === false}
                  title={hasSpec === false ? 'This component has no .connor.md spec block' : componentFile(selected.folder, SPEC_FILE)}
                  onClick={() => openFileAt(componentFile(selected.folder, SPEC_FILE), 1)}
                >
                  Open spec
                </button>
                <button title={selected.folder} onClick={() => showInCode(selected)}>
                  Show in code
                </button>
              </div>
            )}

            {canDrill(selected) && (
              <div className="row">
                <button
                  className="primary"
                  onClick={() => onAgentHere(selected)}
                >
                  Agent here
                </button>
                <button onClick={() => void openScopedThreadForNode(selected)}>
                  Review queue here
                </button>
                {!openFileSelected(selected) && (
                  <button onClick={() => openCard(selected)}>
                    {openLabel(selected)}
                  </button>
                )}
              </div>
            )}

            {!canDrill(selected) && (
              <div className="row">
                <button className="primary" onClick={() => openFileAt(selected.folder, selected.line ?? 1)}>
                  Open code
                </button>
              </div>
            )}

            {preview && selected.kind === 'file' && (
              <p className="muted">
                {preview.size} bytes{level.kind === 'file' && level.nodes.length === 0 ? ' · no symbols' : ''} · open in the center editor
              </p>
            )}

            {selected.kind === 'folder' && evidenceFor(edges, selected.id).length > 0 && (
              <div className="inspector-section">
                <h4>
                  Evidence{graphCommit ? ` @ ${graphCommit.slice(0, 8)}` : ''}
                </h4>
                <EvidenceGroups
                  evidence={evidenceFor(edges, selected.id)}
                  folder={selected.folder}
                  folderOf={(id) => nodes.find((n) => n.id === id)?.folder}
                  titleOf={(id) => nodes.find((n) => n.id === id)?.title ?? id}
                  onOpen={openFileAt}
                />
              </div>
            )}

            {selected.kind === 'folder' && <RulesSection rules={rules} target={{ folder: selected.folder }} />}
            {selected.kind === 'folder' && (
              <details className="inspector-section as-inspector">
                <summary>
                  <h4>Agent settings</h4>
                </summary>
                <AgentSettingsEditor folder={selected.folder} />
              </details>
            )}
            {selected.kind === 'folder' && <CardFindings diagnostics={diagnostics} folder={selected.folder} onOpen={openFileAt} />}

            {selected.spec.length > 0 && (
              <div className="inspector-section">
                <h4>Old notes (not checked)</h4>
                <ul className="spec-list">
                  {selected.spec.map((s, i) => (
                    <li key={i}>{s}</li>
                  ))}
                </ul>
              </div>
            )}

            {extraSections}

            {edges.some((e) => isExtraEvidence(e, selected)) && (
              <div className="inspector-section">
                <h4>{selected.kind === 'folder' ? 'Incoming evidence' : 'Code evidence'}</h4>
                <ul className="evidence-list">
                  {edges
                    .filter((e) => isExtraEvidence(e, selected))
                    .map((e, idx) => (
                      <li key={idx}>
                        <span>{e.label ?? e.kind}</span>
                        <code>{e.evidence}</code>
                      </li>
                    ))}
                </ul>
              </div>
            )}

            <h4 className="inspector-subhead">Review</h4>
            <div className="row inspector-review">
              {level.kind === 'root' && (
                <>
                  <button onClick={() => expandNode(selected)}>Expand sub-steps</button>
                  <button onClick={reviseNode}>Revise & save</button>
                </>
              )}
              <button
                onClick={() =>
                  patchUi(selected.id, {
                    status: selectedUi.status === 'locked' ? selected.status : 'locked',
                  })
                }
              >
                {selectedUi.status === 'locked' ? 'Unlock' : 'Lock'}
              </button>
            </div>

            <div className="inline-form">
              <input
                value={nodeCommentDraft}
                placeholder="Comment on this node…"
                onChange={(e) => setNodeCommentDraft(e.target.value)}
              />
              <button
                onClick={() => {
                  if (!nodeCommentDraft.trim()) return;
                  patchUi(selected.id, {
                    comments: [...selectedUi.comments, nodeCommentDraft.trim()],
                  });
                  setNodeCommentDraft('');
                }}
              >
                Add
              </button>
            </div>

            {selectedUi.comments.length > 0 && (
              <div className="comments">
                {selectedUi.comments.map((c, idx) => (
                  <span key={idx} className="pill">
                    {c}
                  </span>
                ))}
              </div>
            )}
          </>
        );
      })()}
    </>
  );
}
