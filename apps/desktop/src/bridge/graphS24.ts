import { invoke } from "@tauri-apps/api/core";
import { isTauriHost } from "./commands";
import type { SubgraphPayload } from "../features/graph/syntheticGraph";

export interface RequestAtSource { method: string; path: string }

export function sourceRequestsAtByte(workspaceId: string, relativePath: string, baseHash: string, byteOffset: number) {
  return invoke<RequestAtSource[]>("source_requests_at_byte", { workspaceId, relativePath, baseHash, byteOffset });
}

export interface EndpointSummaryDto {
  endpointId: string;
  framework: "fastapi" | "flask" | "django" | "express" | "nextjs" | "spring-boot";
  httpMethod: string;
  rawPath: string;
  normalizedPath: string;
  handlerName: string;
  relativePath: string;
  startByte: number;
  endByte: number;
  resolutionStatus: "resolved" | "partial" | "unknown";
  middlewares: string[];
  depends: string[];
  tags: string[];
  workspaceLabel?: string;
  workspacePath?: string;
  isLinked?: boolean;
}

export interface EndpointChainStepDto {
  stage: "middleware" | "depends" | "handler" | "service" | "model" | "test";
  id: string | null;
  label: string;
  file: string | null;
  byteStart?: number;
  byteEnd?: number;
  workspaceLabel?: string;
  workspacePath?: string;
}

export interface FrontendApiCallDto {
  api: "fetch" | "axios";
  httpMethod: string;
  normalizedPath: string;
  relativePath: string;
  startByte: number;
  endByte: number;
  callerLabel: string | null;
  workspaceLabel?: string;
  workspacePath?: string;
  status: "inferred" | "ambiguous";
  candidates: EndpointSummaryDto[];
}

export interface EndpointChainDto {
  snapshotId: string;
  endpoint: EndpointSummaryDto;
  steps: EndpointChainStepDto[];
  frontendCalls: FrontendApiCallDto[];
  recommendedTests: string[];
  unknownGaps: string[];
  subgraph: SubgraphPayload;
}

export interface CrossRepoCallerDto {
  workspaceLabel: string;
  workspacePath: string;
  relativePath: string;
  api: "fetch" | "axios";
  httpMethod: string;
  normalizedPath: string;
  startByte: number;
  endByte: number;
  targetEndpointId: string;
}

export interface ImpactRadiusDto {
  snapshotId: string;
  changedNodeIds: string[];
  affectedSymbols: { id: string; label: string; kind: string; file: string; hop: number }[];
  affectedEndpoints: EndpointSummaryDto[];
  crossRepoCallers?: CrossRepoCallerDto[];
  recommendedTests: string[];
  subgraph: SubgraphPayload;
}

export interface GraphAnalyticsDto {
  snapshotId: string;
  orphanNodeIds: string[];
  hubs: { id: string; label: string; inDegree: number }[];
  cycleCount: number;
  cycleNodeIds: string[];
  cycles: { members: string[]; edges: { source: string; target: string }[] }[];
  endpointCount: number;
  dependencies: { ecosystem: string; packageName: string; versionSpec: string; isExact: boolean; sourceFile: string }[];
}

export interface TraceFrameDto {
  index: number;
  relativePath: string | null;
  line: number;
  nodeId: string | null;
}

export interface StackTraceDto {
  linkedPath?: string | null;
  sourceLabel?: string | null;
  sourceSession?: string;
  filteredExternalFrames: number;
  terminalReferences: string;
  frames: TraceFrameDto[];
  subgraph: SubgraphPayload | null;
}

export interface ModelEndpointsDto {
  model: { identityId: string; label: string; file: string; framework: string | null };
  endpoints: EndpointSummaryDto[];
}

export async function traceErrorStack(rawStack: string, source?: { workspaceId: string; sessionId: string }): Promise<StackTraceDto> {
  return invoke<StackTraceDto>("trace_error_stack_cmd", { rawStack, ...source });
}

export async function getModelEndpoints(modelIdentity: string): Promise<ModelEndpointsDto> {
  return invoke<ModelEndpointsDto>("get_model_endpoints_cmd", { modelIdentity });
}

export async function listWorkspaceEndpoints(): Promise<EndpointSummaryDto[]> {
  if (!isTauriHost()) return [];
  return invoke<EndpointSummaryDto[]>("list_workspace_endpoints");
}

export async function getEndpointChain(endpointQuery: string, maxDepth = 6): Promise<EndpointChainDto> {
  return invoke<EndpointChainDto>("get_endpoint_chain_cmd", { endpointQuery, maxDepth });
}

export async function getImpactRadius(changedFiles: string[], identityIds?: string[], workspaceId?: string): Promise<ImpactRadiusDto> {
  return invoke<ImpactRadiusDto>("get_impact_radius_cmd", { changedFiles, identityIds, workspaceId });
}

export interface AgentsSyncPreviewDto {
  relativePath: string;
  exists: boolean;
  mode: "create" | "append" | "replace" | "blocked";
  changed: boolean;
  baseHash: string;
  blockHash: string;
  diff: string;
  markerError: string | null;
}

export interface ArchitectureSummaryDto {
  snapshotId: string | null;
  fullSummary: string;
  agentsBlock: string;
  agentsSync: AgentsSyncPreviewDto;
}

export interface AgentsSyncApplyResultDto {
  relativePath: string;
  written: boolean;
  mode: "create" | "append" | "replace";
  baseHash: string;
}

export async function previewArchitectureSummary(workspaceId?: string): Promise<ArchitectureSummaryDto> {
  return invoke<ArchitectureSummaryDto>("preview_architecture_summary_cmd", { workspaceId: workspaceId ?? null });
}

export async function applyAgentsMdSync(
  workspaceId: string,
  expectedBaseHash: string,
  expectedBlockHash: string,
): Promise<AgentsSyncApplyResultDto> {
  return invoke<AgentsSyncApplyResultDto>("apply_agents_md_sync_cmd", {
    workspaceId,
    expectedBaseHash,
    expectedBlockHash,
  });
}

export async function listLinkedEndpoints(workspaceId?: string): Promise<EndpointSummaryDto[]> {
  if (!isTauriHost()) return [];
  return invoke<EndpointSummaryDto[]>("list_linked_endpoints_cmd", { workspaceId: workspaceId ?? null });
}

export async function getLinkedEndpointChain(
  endpointQuery: string,
  opts?: { workspaceId?: string; ownerWorkspacePath?: string; maxDepth?: number },
): Promise<EndpointChainDto> {
  return invoke<EndpointChainDto>("get_linked_endpoint_chain_cmd", {
    workspaceId: opts?.workspaceId ?? null,
    endpointQuery,
    ownerWorkspacePath: opts?.ownerWorkspacePath ?? null,
    maxDepth: opts?.maxDepth ?? 6,
  });
}

export async function getLinkedImpactRadius(
  changedFiles: string[],
  opts?: { workspaceId?: string; identityIds?: string[] },
): Promise<ImpactRadiusDto> {
  return invoke<ImpactRadiusDto>("get_linked_impact_radius_cmd", {
    workspaceId: opts?.workspaceId ?? null,
    changedFiles,
    identityIds: opts?.identityIds,
  });
}

export async function openLinkedDocument(
  workspaceId: string,
  targetWorkspacePath: string,
  relativePath: string,
): Promise<import("./commands").DocumentDto> {
  return invoke<import("./commands").DocumentDto>("open_linked_document_cmd", {
    workspaceId,
    targetWorkspacePath,
    relativePath,
  });
}

export async function getGraphAnalytics(): Promise<GraphAnalyticsDto | null> {
  if (!isTauriHost()) return null;
  try {
    return await invoke<GraphAnalyticsDto>("get_graph_analytics");
  } catch {
    return null;
  }
}
