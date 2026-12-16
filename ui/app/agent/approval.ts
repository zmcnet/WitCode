/**
 * Maps WitCode's Rust `witcode://approval-requested` payload onto the ZCode v4
 * `pendingInteractions` permission shape and resolves dialog answers back to
 * the closed-set `approval_answer` Rust command.
 */
import type { PendingInteraction } from "@zcode/shared/zcode-protocol-v4";
import {
  isRecord,
  readNonEmptyString,
  readString,
  readStringArray,
  safeJsonStringify,
  truncateText,
} from "./util.js";

export type ApprovalKind = "command" | "edit" | "delete" | "mcp";

export interface ApprovalCommand {
  argv: string[];
  cwd: string;
  [key: string]: unknown;
}

export interface ApprovalEdit {
  path: string;
  diff: string;
  [key: string]: unknown;
}

export interface ApprovalDelete {
  paths: string[];
  [key: string]: unknown;
}

export interface ApprovalMcp {
  server_id: string;
  tool_name: string;
  args: unknown;
  [key: string]: unknown;
}

export interface ApprovalRequestPayload {
  sessionId: string;
  itemId: string;
  correlationId: string;
  agentId: string;
  reason: string;
  argsHash: string;
  kind: ApprovalKind;
  title: string;
  riskLevel: string;
  actions: string[];
  command: ApprovalCommand | null;
  edit: ApprovalEdit | null;
  delete: ApprovalDelete | null;
  mcp: ApprovalMcp | null;
  /** Original snake_case payload kept for the permission dialog detail view. */
  raw: Record<string, unknown>;
}

export interface PendingApprovalRecord {
  correlationId: string;
  interactionId: string;
  sessionId: string;
  toolCallId: string;
  toolName: string;
  kind: ApprovalKind;
  createdAt: number;
  request: ApprovalRequestPayload;
}

export const PERMISSION_OPTIONS: ReadonlyArray<{
  optionId: string;
  label: string;
  kind: "allowOnce" | "allowAlways" | "deny" | "custom";
}> = [
  { optionId: "approve", label: "允许一次", kind: "allowOnce" },
  { optionId: "approve_for_session", label: "本会话内允许", kind: "allowAlways" },
  { optionId: "deny", label: "拒绝", kind: "deny" },
  { optionId: "abort", label: "中止", kind: "deny" },
];

const APPROVAL_KINDS: ReadonlySet<string> = new Set(["command", "edit", "delete", "mcp"]);

function defaultTitleForKind(kind: ApprovalKind): string {
  switch (kind) {
    case "command":
      return "命令审批";
    case "edit":
      return "编辑文件审批";
    case "delete":
      return "删除文件审批";
    default:
      return "工具审批";
  }
}

function riskLabel(riskLevel: string): string {
  switch (riskLevel.trim().toLowerCase()) {
    case "low":
      return "低";
    case "medium":
      return "中";
    case "high":
      return "高";
    case "critical":
      return "严重";
    default:
      return riskLevel.trim();
  }
}

export function normalizeApprovalRequest(raw: unknown): ApprovalRequestPayload | null {
  if (!isRecord(raw)) return null;
  const sessionId = readNonEmptyString(raw.session_id) ?? readNonEmptyString(raw.sessionId);
  const correlationId =
    readNonEmptyString(raw.correlation_id) ??
    readNonEmptyString(raw.correlationId) ??
    readNonEmptyString(raw.item_id) ??
    readNonEmptyString(raw.itemId);
  if (!sessionId || !correlationId) return null;

  const rawKind = readString(raw.kind)?.trim().toLowerCase() ?? "";
  const kind: ApprovalKind = APPROVAL_KINDS.has(rawKind) ? (rawKind as ApprovalKind) : "mcp";

  let command: ApprovalCommand | null = null;
  if (isRecord(raw.command)) {
    command = {
      ...raw.command,
      argv: readStringArray(raw.command.argv),
      cwd: readString(raw.command.cwd) ?? "",
    };
  }
  let edit: ApprovalEdit | null = null;
  if (isRecord(raw.edit)) {
    edit = {
      ...raw.edit,
      path: readString(raw.edit.path) ?? "",
      diff: readString(raw.edit.diff) ?? "",
    };
  }
  let deleteInfo: ApprovalDelete | null = null;
  if (isRecord(raw.delete)) {
    deleteInfo = {
      ...raw.delete,
      paths: readStringArray(raw.delete.paths),
    };
  }
  let mcp: ApprovalMcp | null = null;
  if (isRecord(raw.mcp)) {
    mcp = {
      ...raw.mcp,
      server_id: readString(raw.mcp.server_id) ?? readString(raw.mcp.serverId) ?? "",
      tool_name: readString(raw.mcp.tool_name) ?? readString(raw.mcp.toolName) ?? "",
      args: raw.mcp.args ?? {},
    };
  }

  const actions = readStringArray(raw.actions);
  return {
    sessionId,
    itemId: readNonEmptyString(raw.item_id) ?? readNonEmptyString(raw.itemId) ?? correlationId,
    correlationId,
    agentId: readString(raw.agent_id) ?? readString(raw.agentId) ?? "",
    reason: readString(raw.reason) ?? "",
    argsHash: readString(raw.args_hash) ?? readString(raw.argsHash) ?? "",
    kind,
    title: readNonEmptyString(raw.title) ?? defaultTitleForKind(kind),
    riskLevel: readString(raw.risk_level) ?? readString(raw.riskLevel) ?? "medium",
    actions:
      actions.length > 0 ? actions : ["approve", "approve_for_session", "deny", "abort"],
    command,
    edit,
    delete: deleteInfo,
    mcp,
    raw: { ...raw },
  };
}

function inferToolName(payload: ApprovalRequestPayload): string {
  const explicit =
    readNonEmptyString(payload.raw.tool_name) ?? readNonEmptyString(payload.raw.toolName);
  if (explicit) return explicit;
  const title = payload.title.trim();
  switch (payload.kind) {
    case "edit": {
      if (title.startsWith("写入文件")) return "write_file";
      if (title.startsWith("编辑文件")) return "edit";
      return "edit";
    }
    case "command": {
      const marker = "执行命令：";
      const index = title.indexOf(marker);
      if (index >= 0) {
        const name = title.slice(index + marker.length).trim();
        if (name) return name;
      }
      return "shell_exec";
    }
    case "delete":
      return "delete_file";
    default:
      return payload.mcp?.tool_name || "mcp_tool";
  }
}

function describeCommand(command: ApprovalCommand): string {
  const argv = command.argv.map((part) => part.trim()).filter((part) => part.length > 0);
  const commandText = argv.join(" ");
  const cwd = command.cwd.trim();
  if (commandText && cwd) return `${commandText}（工作目录：${cwd}）`;
  if (commandText) return commandText;
  if (cwd) return `工作目录：${cwd}`;
  return "";
}

function describeMcpArgs(args: unknown): string {
  if (args === undefined || args === null) return "";
  if (typeof args === "string") return truncateText(args, 160);
  if (isRecord(args) && Object.keys(args).length === 0) return "";
  return truncateText(safeJsonStringify(args), 160);
}

export function describeApprovalDetail(payload: ApprovalRequestPayload): string {
  switch (payload.kind) {
    case "command":
      return payload.command ? describeCommand(payload.command) : "";
    case "edit":
      return payload.edit?.path.trim() ?? "";
    case "delete": {
      const paths = payload.delete?.paths ?? [];
      return paths.join("、");
    }
    default: {
      const name = payload.mcp?.tool_name || inferToolName(payload);
      const argsText = describeMcpArgs(payload.mcp?.args);
      return argsText ? `${name}（${argsText}）` : name;
    }
  }
}

export function summarizeApproval(payload: ApprovalRequestPayload): string {
  const title = payload.title.trim() || defaultTitleForKind(payload.kind);
  const detail = describeApprovalDetail(payload);
  let summary = title;
  if (detail && !title.includes(detail)) {
    summary = `${title}（${detail}）`;
  }
  const risk = riskLabel(payload.riskLevel);
  if (risk) summary += `，风险：${risk}`;
  const reason = payload.reason.trim();
  if (reason && !summary.includes(reason)) summary += `；说明：${reason}`;
  return summary;
}

function buildPermissionDetail(record: PendingApprovalRecord): Record<string, unknown> {
  const { request, toolName, toolCallId } = record;
  const detail: Record<string, unknown> = {
    ...request.raw,
    kind: request.kind,
    riskLevel: request.riskLevel,
    argsHash: request.argsHash,
    reason: request.reason,
    toolCallId,
    toolName,
  };
  if (request.kind === "command" && request.command) {
    detail.input = {
      command: request.command.argv.join(" "),
      ...(request.command.cwd ? { cwd: request.command.cwd } : {}),
    };
  } else if (request.kind === "edit" && request.edit) {
    detail.input = { path: request.edit.path };
  } else if (request.kind === "delete" && request.delete) {
    detail.input = { paths: request.delete.paths };
  } else if (request.kind === "mcp" && request.mcp) {
    detail.input = isRecord(request.mcp.args) ? request.mcp.args : {};
  }
  return detail;
}

export function buildPendingApprovalRecord(
  payload: ApprovalRequestPayload,
  now: number,
): PendingApprovalRecord {
  return {
    correlationId: payload.correlationId,
    interactionId: payload.correlationId,
    sessionId: payload.sessionId,
    toolCallId: payload.correlationId,
    toolName: inferToolName(payload),
    kind: payload.kind,
    createdAt: now,
    request: payload,
  };
}

export function toPendingInteraction(record: PendingApprovalRecord): PendingInteraction {
  const summary = summarizeApproval(record.request);
  const detail = buildPermissionDetail(record);
  return {
    interactionId: record.interactionId,
    kind: "permission",
    anchorRowId: null,
    createdAt: record.createdAt,
    payload: {
      kind: "permission",
      toolCallId: record.toolCallId,
      toolName: record.toolName,
      summary,
      detail,
      freeText: true,
      options: PERMISSION_OPTIONS.map((option) => ({ ...option })),
    },
  };
}

export function buildPendingInteractions(
  approvals: readonly PendingApprovalRecord[],
): PendingInteraction[] {
  const seen = new Set<string>();
  const interactions: PendingInteraction[] = [];
  for (const record of approvals) {
    if (seen.has(record.interactionId)) continue;
    seen.add(record.interactionId);
    interactions.push(toPendingInteraction(record));
  }
  return interactions;
}

/** True when a pending approval plausibly belongs to the given tool call name. */
export function approvalMatchesCallName(record: PendingApprovalRecord, callName: string): boolean {
  const normalized = callName.trim().toLowerCase();
  if (!normalized) return false;
  const expected = record.toolName.trim().toLowerCase();
  if (expected && normalized === expected) return true;
  switch (record.kind) {
    case "command":
      return (
        normalized === "shell_exec" ||
        normalized === "sandbox_exec" ||
        normalized === "write_stdin" ||
        normalized === "bash" ||
        normalized === "command" ||
        normalized === "execute_command" ||
        normalized === "run_command" ||
        normalized.includes("shell") ||
        normalized.includes("exec")
      );
    case "edit":
      return (
        normalized === "write_file" ||
        normalized === "edit" ||
        normalized === "patch" ||
        normalized.includes("write") ||
        normalized.includes("edit") ||
        normalized.includes("patch")
      );
    case "delete":
      return (
        normalized.includes("delete") ||
        normalized.includes("remove") ||
        normalized.includes("unlink")
      );
    default:
      return Boolean(expected) && (normalized.includes(expected) || expected.includes(normalized));
  }
}

export interface PermissionAnswerInput {
  optionId?: unknown;
  freeText?: unknown;
  content?: unknown;
}

export interface ResolvedPermissionAnswer {
  optionId: string;
  decision: "approve" | "approve_for_session" | "deny" | "abort";
  reason?: string;
  scope?: "session";
}

/**
 * Closed-set option mapping for `resolveInteraction`. Unknown option ids throw
 * instead of guessing an approval decision.
 */
export function resolvePermissionAnswer(answer: unknown): ResolvedPermissionAnswer {
  if (!isRecord(answer)) {
    throw new Error("审批应答格式无效：缺少 answer 对象");
  }
  const optionId = readString(answer.optionId)?.trim() ?? "";
  if (!optionId) {
    throw new Error("审批应答缺少选项标识（optionId）");
  }
  const freeText = readString(answer.freeText)?.trim() ?? "";
  switch (optionId) {
    case "approve":
      return { optionId, decision: "approve" };
    case "approve_for_session":
      return { optionId, decision: "approve_for_session", scope: "session" };
    case "deny":
      return freeText
        ? { optionId, decision: "deny", reason: freeText }
        : { optionId, decision: "deny" };
    case "abort":
      return { optionId, decision: "abort" };
    default:
      throw new Error(`未知的审批选项：${optionId}`);
  }
}
