// Compile-time checks: each server reply type from `generated.ts` must fit the hand-written
// type the UI reads. `tsc` fails here when the Rust types and `types.ts` drift apart.
// These types stay hand-written because the UI builds them itself (optional fields) or
// narrows them (`GraphResponse.mode`).
import type * as Gen from './generated';
import type {
  AgentModelChoice,
  AgentThreadStatus,
  AgentModels,
  ChangeRequest,
  FlowEdge,
  FlowNode,
  GraphResponse,
  ReviewItem,
  ThreadStatus,
  TraceResult,
  UsageLogEntry,
  WitnessHop,
} from './types';

/** Compiles only when `From` is assignable to `To`. */
type Fits<From extends To, To> = [From, To];

export type GeneratedFitsHandWritten = [
  Fits<Gen.FlowNode, FlowNode>,
  Fits<Gen.FlowEdge, FlowEdge>,
  Fits<Gen.TraceResult, TraceResult>,
  // The server sends `mode` as a plain string; the UI narrows it to `GraphMode`.
  Fits<Omit<Gen.GraphApiResponse, 'mode'>, Omit<GraphResponse, 'mode'>>,
  Fits<Gen.ReviewItem, ReviewItem>,
  Fits<Gen.UsageLogEntry, UsageLogEntry>,
  Fits<Gen.ModelChoice, AgentModelChoice>,
  Fits<Gen.AgentModels, AgentModels>,
  Fits<Gen.ThreadStatus, ThreadStatus>,
  Fits<Gen.ChangeRequest, ChangeRequest>,
  Fits<Gen.WitnessHop, WitnessHop>,
  Fits<Gen.ThreadRunStatus, AgentThreadStatus>,
];
