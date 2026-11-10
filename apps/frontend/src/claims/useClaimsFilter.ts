import { useCallback, useState } from 'react';
import { readStored, writeStored } from '../ui/safeStorage.js';
import { FILTER_KEY, readFilter, type ClaimsFilter } from './panel.js';

/** The claims panel's filters, kept in `safeStorage` under `connor.claimsFilter`. */
export function useClaimsFilter(): [ClaimsFilter, (filter: ClaimsFilter) => void] {
  const [filter, setState] = useState(() => readFilter(readStored(FILTER_KEY)));
  const setFilter = useCallback((next: ClaimsFilter) => {
    setState(next);
    writeStored(FILTER_KEY, JSON.stringify(next));
  }, []);
  return [filter, setFilter];
}
