import type { TranscriptEntry } from '../api/types.js';
import { clip } from './agentView.js';

/** What a tool call did, as Simple mode counts it. */
export type StepKind = 'read' | 'look' | 'change' | 'command' | 'other';

/** One tool call of a run, with its result. */
export interface ActivityStep {
  /** Transcript index of the call. */
  call: number;
  /** Transcript index of its result; null while it runs (or when there is none). */
  result: number | null;
  label: string;
  kind: StepKind;
  failed: boolean;
}

/** A transcript line shown as it is, or a run of tool calls folded into one activity row. */
export type Segment = { kind: 'entry'; index: number } | { kind: 'activity'; first: number; steps: ActivityStep[]; summary: string };

const base = (path: unknown) => (typeof path === 'string' && path ? (path.split('/').filter(Boolean).pop() ?? path) : 'a file');
const text = (v: unknown) => (typeof v === 'string' ? v : '');

/** A tool call in plain words: `Read FileEditor.tsx`, `Ran npx vitest run`, `Searched for "x"`. */
export function toolLabel(name: string, input: unknown): { label: string; kind: StepKind } {
  const i = (input && typeof input === 'object' ? input : {}) as Record<string, unknown>;
  switch (name) {
    case 'read_file':
      return { label: `Read ${base(i.path)}`, kind: 'read' };
    case 'list_dir':
      return { label: `Looked in ${text(i.path) || 'the project'}`, kind: 'look' };
    case 'glob':
      return { label: `Looked for files ${text(i.pattern)}`.trim(), kind: 'look' };
    case 'grep':
      return { label: `Searched for "${clip(text(i.pattern), 40)}"`, kind: 'look' };
    case 'scip_query':
      return { label: 'Looked up the code', kind: 'look' };
    case 'load_rules':
      return { label: `Read the rules${i.component ? ` of ${text(i.component)}` : ''}`, kind: 'read' };
    case 'write_file':
      return { label: `Wrote ${base(i.path)}`, kind: 'change' };
    case 'edit_file':
      return { label: `Changed ${base(i.path)}`, kind: 'change' };
    case 'run_command': {
      const argv = Array.isArray(i.argv) ? i.argv.map(String).join(' ') : text(i.command);
      return { label: `Ran ${clip(argv, 60)}`, kind: 'command' };
    }
    case 'connor_check':
      return { label: 'Checked the project rules', kind: 'command' };
    case 'todo':
      return { label: 'Updated the to-do list', kind: 'other' };
    case 'propose_plan':
      return { label: `Proposed a plan${i.title ? `: ${clip(text(i.title), 50)}` : ''}`, kind: 'other' };
    case 'request_change':
      return { label: `Asked ${text(i.component) || 'another part'} for a change`, kind: 'other' };
    case 'spawn_thread':
      return { label: 'Started a task', kind: 'other' };
    case 'wait_threads':
      return { label: 'Waited for its tasks', kind: 'other' };
    default: {
      const mcp = /^mcp__([^_]+(?:_[^_]+)*)__(.+)$/.exec(name);
      if (mcp) return { label: `Used ${mcp[2]} (${mcp[1]})`, kind: 'other' };
      return { label: name.replace(/_/g, ' '), kind: 'other' };
    }
  }
}

const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/** `Read 3 files · changed 1 file · ran 2 commands · 1 failed`. */
export function activitySummary(steps: readonly ActivityStep[]): string {
  const count = (k: StepKind) => steps.filter((s) => s.kind === k).length;
  const parts = [
    count('read') && `read ${plural(count('read'), 'file', 'files')}`,
    count('look') && `looked in ${plural(count('look'), 'place', 'places')}`,
    count('change') && `changed ${plural(count('change'), 'file', 'files')}`,
    count('command') && `ran ${plural(count('command'), 'command', 'commands')}`,
    count('other') && plural(count('other'), 'other step', 'other steps'),
    steps.some((s) => s.failed) && `${steps.filter((s) => s.failed).length} failed`,
  ].filter((p): p is string => Boolean(p));
  const line = parts.join(' · ');
  return line ? line.charAt(0).toUpperCase() + line.slice(1) : 'Worked';
}

/** The transcript from `from` on, with each run of tool calls and results folded into one
 *  activity row. A call `keep` returns true for (a delegation, shown as a link) stays a line. */
export function segments(transcript: readonly TranscriptEntry[], from: number, keep: (index: number) => boolean = () => false): Segment[] {
  const out: Segment[] = [];
  let run: ActivityStep[] = [];
  const flush = () => {
    if (run.length) out.push({ kind: 'activity', first: run[0]!.call, steps: run, summary: activitySummary(run) });
    run = [];
  };
  for (let i = from; i < transcript.length; i++) {
    const e = transcript[i]!;
    if (e.kind === 'tool_call' && !keep(i)) {
      run.push({ call: i, result: null, ...toolLabel(e.name, e.input), failed: false });
    } else if (e.kind === 'tool_result' && run.length) {
      const step = run.find((s) => s.result === null && (transcript[s.call] as { id?: string }).id === e.id);
      if (step) {
        step.result = i;
        step.failed = e.is_error;
      } else run.push({ call: i, result: i, label: 'Got a result', kind: 'other', failed: e.is_error });
    } else {
      flush();
      out.push({ kind: 'entry', index: i });
    }
  }
  flush();
  return out;
}
