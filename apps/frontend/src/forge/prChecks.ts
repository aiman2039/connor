import type { PrCheck, PrComment } from '../api/types.js';

/** One mark per check state. */
export function checkMark(c: PrCheck): string {
  if (c.failed) return '✗';
  if (c.status !== 'completed') return '…';
  return c.conclusion === 'success' ? '✓' : '–';
}

/** Short state text: `running`, or the conclusion. */
export function checkState(c: PrCheck): string {
  if (c.status !== 'completed') return c.status === 'queued' ? 'queued' : 'running';
  return (c.conclusion ?? 'done').replace('_', ' ');
}

/** "Answer review comment": the comment, where it is, and what to do. */
export function answerPrompt(pr: number, c: PrComment): string {
  const where = c.path ? ` on \`${c.path}${c.line ? `:${c.line}` : ''}\`` : '';
  const quoted = c.body.trim().split('\n').map((l) => `> ${l}`).join('\n');
  return `Answer this review comment by @${c.author}${where} on pull request #${pr} (${c.url}):\n\n${quoted}\n\nChange the code if it asks for a change, then say what you did so I can reply.`;
}

/** Keep polling while a check is not done. */
export const checksPending = (checks: PrCheck[]) => checks.some((c) => c.status !== 'completed');
