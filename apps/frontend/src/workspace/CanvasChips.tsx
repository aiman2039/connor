interface Props {
  picking: boolean;
  onCancelPick: () => void;
  routeShown: boolean;
  onClearRoute: () => void;
  traceShown: boolean;
  onClearTrace: () => void;
  checking: boolean;
  /** The browser has no session: say how to get one. */
  noSession: boolean;
}

/** Chips over the chart (cancel a route pick, clear a route or trace, checking) and the no-session note. */
export function CanvasChips({ picking, onCancelPick, routeShown, onClearRoute, traceShown, onClearTrace, checking, noSession }: Props) {
  return (
    <>
      <div className="canvas-chips">
        {picking && (
          <button className="chip on" title="Click a target node, or click here to cancel" onClick={onCancelPick}>
            Pick target…
          </button>
        )}
        {routeShown && (
          <button className="chip" onClick={onClearRoute}>
            Clear route
          </button>
        )}
        {traceShown && (
          <button className="chip" onClick={onClearTrace}>
            Clear trace
          </button>
        )}
        {checking && <span className="chip-text" title="connor check runs on the rules">Checking the rules…</span>}
      </div>
      {noSession && (
        <div className="empty-state chart-auth">
          <h3>This browser has no session</h3>
          <p>Open the URL that Connor printed when the server started. It carries the session token.</p>
        </div>
      )}
    </>
  );
}
