import type { CheckClaim } from '../api/types.js';
import type { Placement } from '../chart/claims.js';
import { Select } from '../ui/Select.js';
import { ClaimList } from './ClaimList.js';
import { CountLinks } from './CountLinks.js';
import { NO_FILTER, filterClaims, placementLinks, placementText, showAction, verdictLinks, type ClaimsFilter, type ShowAction } from './panel.js';
import type { RulesContext } from './RulesSection.js';
import type { ClaimGroup } from './select.js';

interface Props {
  rules: RulesContext;
  /** Where each claim is on this view; `null` outside the components view. */
  placements: ReadonlyMap<string, Placement> | null;
  filter: ClaimsFilter;
  setFilter: (filter: ClaimsFilter) => void;
  onShow: (action: ShowAction) => void;
}

const KINDS = [
  { value: 'uses', label: 'uses' },
  { value: 'never', label: 'never' },
  { value: 'expose', label: 'expose' },
  { value: 'flow_step', label: 'flow step' },
  { value: 'transition', label: 'transition' },
  { value: 'forbid', label: 'forbid' },
  { value: 'guard', label: 'guard' },
  { value: 'holds', label: 'holds' },
  { value: 'unverified', label: 'unverified' },
];

/** Claims in check order, one group per component. */
function byComponent(claims: readonly CheckClaim[]): ClaimGroup[] {
  const groups: ClaimGroup[] = [];
  for (const claim of claims) {
    const last = groups[groups.length - 1];
    if (last?.title === claim.component) last.claims.push(claim);
    else groups.push({ title: claim.component, claims: [claim] });
  }
  return groups;
}

/** The Claims dock tab: every claim of the last check, with filters and a way from each
 *  claim to its place on the chart. */
export function ClaimsPanel({ rules, placements, filter, setFilter, onShow }: Props) {
  const { check } = rules;
  if (!check) {
    return (
      <div className="empty-state">
        <h3>No check run yet</h3>
        <p>The claims list comes from `connor check`.</p>
        <button disabled={rules.checking} onClick={rules.runCheck}>
          {rules.checking ? 'Checking…' : 'Run the check'}
        </button>
      </div>
    );
  }
  const places = placements ?? new Map<string, Placement>();
  const shown = filterClaims(check.claims, places, filter);
  const set = (patch: Partial<ClaimsFilter>) => setFilter({ ...filter, ...patch });
  const components = [...new Set(check.claims.map((c) => c.component))].sort();
  // The chosen hiding filter stays a choice after `Show` empties it.
  const hiddenFilters = [...new Set([...placementLinks(places).hidden.map((l) => l.filter.placement!), ...(filter.placement.startsWith('hidden:') ? [filter.placement] : [])])];
  const actions = (claim: CheckClaim) => {
    const place = places.get(claim.id);
    const action = showAction(claim, place, rules.visible);
    if (!place) return null;
    return (
      <span className="claim-actions">
        <span className="claim-place">{placementText(place)}</span>
        {action && (
          <button className="linkish" title={place.kind === 'hidden' ? `Hidden by ${place.filter}` : 'Select it on the chart'} onClick={() => onShow(action)}>
            {place.kind === 'hidden' ? 'Show' : 'Select'}
          </button>
        )}
      </span>
    );
  };
  return (
    <div className="claims-panel">
      <div className="claims-counts">
        <div>
          <CountLinks links={verdictLinks(check.claims)} onPick={(f) => setFilter({ ...NO_FILTER, ...f })} />
        </div>
        {placements && (
          <div>
            <CountLinks links={placementLinks(places).main} onPick={(f) => setFilter({ ...NO_FILTER, ...f })} />
          </div>
        )}
      </div>
      <div className="claims-filters">
        <Select
          aria-label="Verdict"
          value={filter.verdict}
          options={[{ value: '', label: 'Verdict: all' }, ...['proven', 'violated', 'open', 'excepted', 'unchecked'].map((v) => ({ value: v, label: v }))]}
          onChange={(v) => set({ verdict: v })}
        />
        <Select aria-label="Kind" value={filter.kind} options={[{ value: '', label: 'Kind: all' }, ...KINDS]} onChange={(v) => set({ kind: v })} />
        <Select
          aria-label="Component"
          value={filter.component}
          options={[{ value: '', label: 'Component: all' }, ...components.map((c) => ({ value: c, label: c }))]}
          onChange={(v) => set({ component: v })}
        />
        <Select
          aria-label="Placement"
          value={filter.placement}
          disabled={!placements}
          title={placements ? undefined : 'Placement needs the components view'}
          options={[
            { value: '', label: 'Placement: all' },
            { value: 'drawn', label: 'drawn' },
            { value: 'rolled', label: 'rolled' },
            { value: 'hidden', label: 'hidden' },
            ...hiddenFilters.map((k) => ({ value: k, label: `hidden by ${k.slice('hidden:'.length)}` })),
          ]}
          onChange={(v) => set({ placement: v })}
        />
      </div>
      <div className="claims-shown muted">
        {shown.length} of {check.claims.length} claims
        {JSON.stringify(filter) !== JSON.stringify(NO_FILTER) && (
          <>
            {' · '}
            <button className="linkish" onClick={() => setFilter(NO_FILTER)}>
              Clear filters
            </button>
          </>
        )}
      </div>
      <ClaimList groups={byComponent(shown)} onOpen={rules.onOpen} actions={actions} />
    </div>
  );
}
