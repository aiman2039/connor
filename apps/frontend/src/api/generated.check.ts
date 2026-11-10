// Compile-time checks: each server reply type from `generated.ts` must fit the hand-written
// type the UI reads. `tsc` fails here when the Rust types and `types.ts` drift apart.
// These types stay hand-written because the UI builds them itself (optional fields) or
// narrows them (`GraphResponse.mode`).
import type * as Gen from './generated';
import type {
  AgentEvent,
  AgentModelChoice,
  AgentModels,
  AgentRunEnded,
  AgentRunStarted,
  AgentThreadStatus,
  AgentThreadView,
  ChangeRequest,
  CheckClaim,
  CheckCycle,
  CheckDiagnostic,
  CheckResponse,
  CommandCatalog,
  CommandSpec,
  ExploredLevel,
  FlowEdge,
  FlowNode,
  GraphResponse,
  HarnessConfig,
  MentionsResponse,
  RefreshResult,
  RepoSearch,
  ReviewItem,
  SpecEndpoint,
  SpecFlow,
  SpecMachine,
  SpecNamed,
  SpecView,
  ThreadStatus,
  TraceResult,
  TranscriptEntry,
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
  // `GET /api/check`: the UI reads a part of each spec and cycle, and finding codes as
  // plain strings (test fixtures build them).
  Fits<Gen.CheckDiagnostic, CheckDiagnostic>,
  Fits<Gen.CheckClaim, CheckClaim>,
  Fits<Gen.CheckCycle, CheckCycle>,
  Fits<Gen.SpecEndpoint, SpecEndpoint>,
  Fits<Gen.SpecFlow, SpecFlow>,
  Fits<Gen.SpecNamed, SpecNamed>,
  Fits<Gen.SpecMachine, SpecMachine>,
  Fits<Gen.SpecView, SpecView>,
  Fits<Gen.CheckResponse, CheckResponse>,
  // The UI's `FlowNode` has optional fields; the UI narrows `kind` and `source`.
  Fits<Omit<Gen.ExploredLevel, 'kind'>, Omit<ExploredLevel, 'kind'>>,
  Fits<Gen.RefreshResult, RefreshResult>,
  Fits<Gen.RepoSearch, RepoSearch>,
  Fits<Omit<Gen.HarnessConfig, 'source' | 'model'>, Omit<HarnessConfig, 'source' | 'model'>>,
  Fits<Gen.ModelOverride, AgentModelChoice>,
  // The UI adds `custom` to a catalog entry for a custom command.
  Fits<Gen.CommandSpec, CommandSpec>,
  Fits<Gen.CommandCatalog, CommandCatalog>,
  // Agent threads: the UI reads a few event kinds and keeps a catch-all for the rest, and
  // marks fields optional that the server always sends.
  Fits<Gen.AgentEvent, AgentEvent>,
  Fits<Gen.TranscriptEntry, TranscriptEntry>,
  Fits<Gen.AgentThreadView, AgentThreadView>,
  Fits<Gen.MentionsResponse, MentionsResponse>,
  Fits<Gen.AgentRunStarted, AgentRunStarted>,
  // The `end` message of a failed run: `AgentRunEnded` without `end`.
  Fits<Gen.AgentRunFailed, Pick<AgentRunEnded, 'error' | 'thread'>>,
];
