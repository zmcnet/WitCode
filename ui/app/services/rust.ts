import type {
  FileEntry,
  FileStat,
  FileTextSlice,
  SystemInfo,
} from "@zcode/shared";

/**
 * WitCode Rust 后端（src-tauri）序列化类型的镜像与防御性归一化。
 *
 * 注意：`zcode_*` 命令由并行后端任务新增，字段形状以约定为准；这里对常见别名做
 * 宽松归一化，避免某个字段大小写/包裹层差异导致整个界面初始化失败。
 */

export type RustProviderProtocol = "openai_compatible" | "anthropic";

export interface RustPricingConfig {
  input_per_mtok: number;
  cached_input_per_mtok: number;
  cache_write_per_mtok: number;
  output_per_mtok: number;
  currency: string;
  version: string;
  [key: string]: unknown;
}

export interface RustProviderConfig {
  id: string;
  display_name: string;
  protocol: RustProviderProtocol;
  base_url: string;
  model: string;
  context_window?: number;
  max_input_tokens?: number;
  max_output_tokens?: number;
  cost_class?: string;
  request_timeout_secs?: number;
  stream_idle_timeout_secs?: number;
  pricing?: RustPricingConfig;
  embedding_model?: string | null;
  [key: string]: unknown;
}

export interface RustMemoryPolicy {
  auto_extract?: string;
  require_review?: boolean;
  inject_top_k?: number;
  min_score?: number;
  incognito_default?: boolean;
  scopes_enabled?: string[];
  [key: string]: unknown;
}

/** 与 `serde(deny_unknown_fields)` 对应的 Settings（不含 SettingsView 附加字段）。 */
export interface RustSettings {
  version: number;
  active_provider: string | null;
  providers: RustProviderConfig[];
  workspace_root: string | null;
  session_budget_usd: number | null;
  max_steps_per_turn: number;
  system_prompt: string;
  memory_policy: RustMemoryPolicy;
  streaming_enabled: boolean;
}

export interface RustSecretsStatus {
  initialized: boolean;
  unlocked: boolean;
}

/** `settings_get` 返回的 SettingsView：flatten Settings + secrets + configured_providers。 */
export interface RustSettingsView extends RustSettings {
  secrets: RustSecretsStatus;
  configured_providers: string[];
}

export interface RustSessionSummary {
  id: string;
  title: string;
  workspace: string;
  /** Rust 侧 RFC3339 字符串（保留原始值，映射任务元数据时转毫秒）。 */
  createdAt: string;
  updatedAt: string;
  status: "active" | "closed" | string;
  lastSeq: number;
  running: boolean;
}

export interface WorkspaceEnsureResult {
  path: string;
  created: boolean;
}

export interface ProviderTestResult {
  ok: boolean;
  latencyMs?: number;
  model?: string;
  error?: string;
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function readString(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

function readNonEmptyString(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

const DEFAULT_MEMORY_POLICY: RustMemoryPolicy = {
  auto_extract: "ask",
  require_review: false,
  inject_top_k: 10,
  min_score: 0.7,
  incognito_default: false,
  scopes_enabled: [],
};

function normalizeProviderConfig(raw: unknown): RustProviderConfig | null {
  if (!isRecord(raw)) return null;
  const id = readNonEmptyString(raw.id);
  if (!id) return null;
  const displayName = readNonEmptyString(raw.display_name) ?? readNonEmptyString(raw.displayName) ?? id;
  return {
    ...raw,
    id,
    display_name: displayName,
    protocol: raw.protocol === "anthropic" ? "anthropic" : "openai_compatible",
    base_url: readString(raw.base_url) ?? readString(raw.baseUrl) ?? "",
    model: readString(raw.model) ?? "",
  } as RustProviderConfig;
}

/**
 * 归一化 `settings_get` 返回值。非对象输入抛出中文错误；缺失字段使用与 Rust 默认一致的值。
 */
export function normalizeRustSettingsView(raw: unknown): RustSettingsView {
  if (!isRecord(raw)) {
    throw new Error("WitCode 后端 settings_get 返回了无效的设置数据（期望对象）");
  }

  const version =
    typeof raw.version === "number" && Number.isInteger(raw.version) && raw.version > 0
      ? raw.version
      : 1;

  const rawProviders = Array.isArray(raw.providers) ? raw.providers : [];
  const providers = rawProviders
    .map(normalizeProviderConfig)
    .filter((provider): provider is RustProviderConfig => provider !== null);

  const activeProviderRaw = readNonEmptyString(raw.active_provider ?? raw.activeProvider);
  const activeProvider =
    activeProviderRaw && providers.some((provider) => provider.id === activeProviderRaw)
      ? activeProviderRaw
      : null;

  const workspaceRootRaw = readString(raw.workspace_root ?? raw.workspaceRoot);
  const workspaceRoot = workspaceRootRaw && workspaceRootRaw.trim().length > 0 ? workspaceRootRaw : null;

  const budgetRaw = raw.session_budget_usd ?? raw.sessionBudgetUsd;
  const sessionBudgetUsd =
    typeof budgetRaw === "number" && Number.isFinite(budgetRaw) && budgetRaw > 0
      ? budgetRaw
      : null;

  const stepsRaw = raw.max_steps_per_turn ?? raw.maxStepsPerTurn;
  const maxStepsPerTurn =
    typeof stepsRaw === "number" && Number.isInteger(stepsRaw) && stepsRaw > 0
      ? stepsRaw
      : 16;

  const systemPrompt = readString(raw.system_prompt ?? raw.systemPrompt) ?? "";

  const memoryPolicyRaw = raw.memory_policy ?? raw.memoryPolicy;
  const memoryPolicy: RustMemoryPolicy = isRecord(memoryPolicyRaw)
    ? { ...memoryPolicyRaw }
    : { ...DEFAULT_MEMORY_POLICY };

  const streamingEnabledRaw = raw.streaming_enabled ?? raw.streamingEnabled;
  const streamingEnabled =
    typeof streamingEnabledRaw === "boolean" ? streamingEnabledRaw : true;

  const secretsRaw = isRecord(raw.secrets) ? raw.secrets : {};
  const secrets: RustSecretsStatus = {
    initialized: secretsRaw.initialized === true,
    unlocked: secretsRaw.unlocked === true,
  };

  const configuredRaw = Array.isArray(raw.configured_providers)
    ? raw.configured_providers
    : Array.isArray(raw.configuredProviders)
      ? raw.configuredProviders
      : [];
  const configuredProviders = Array.from(
    new Set(
      configuredRaw
        .map((value) => (typeof value === "string" ? value.trim() : ""))
        .filter((value) => value.length > 0),
    ),
  );

  return {
    version,
    active_provider: activeProvider,
    providers,
    workspace_root: workspaceRoot,
    session_budget_usd: sessionBudgetUsd,
    max_steps_per_turn: maxStepsPerTurn,
    system_prompt: systemPrompt,
    memory_policy: memoryPolicy,
    streaming_enabled: streamingEnabled,
    secrets,
    configured_providers: configuredProviders,
  };
}

/** 把 `settings_get` 的视图剥离为可安全回传 `settings_save` 的 Settings 对象。 */
export function stripSettingsView(view: RustSettingsView): RustSettings {
  return {
    version: view.version,
    active_provider: view.active_provider,
    providers: view.providers.map((provider) => ({ ...provider })),
    workspace_root: view.workspace_root,
    session_budget_usd: view.session_budget_usd,
    max_steps_per_turn: view.max_steps_per_turn,
    system_prompt: view.system_prompt,
    memory_policy: { ...view.memory_policy },
    streaming_enabled: view.streaming_enabled,
  };
}

/** 解析时间戳为毫秒；支持数字毫秒、数字字符串与 ISO/RFC3339 字符串。 */
export function parseTimestampMs(value: unknown, fallbackMs: number): number {
  if (typeof value === "number" && Number.isFinite(value)) {
    return value > 0 ? Math.trunc(value) : fallbackMs;
  }
  if (typeof value === "string") {
    const trimmed = value.trim();
    if (!trimmed) return fallbackMs;
    const numeric = Number(trimmed);
    if (Number.isFinite(numeric) && /^-?\d+(?:\.\d+)?$/.test(trimmed)) {
      return numeric > 0 ? Math.trunc(numeric) : fallbackMs;
    }
    const parsed = Date.parse(trimmed);
    if (Number.isFinite(parsed) && parsed > 0) return parsed;
  }
  return fallbackMs;
}

export function normalizeRustSessionSummary(
  raw: unknown,
  fallbackNowMs: number,
): RustSessionSummary | null {
  if (!isRecord(raw)) return null;
  const id = readNonEmptyString(raw.id ?? raw.sessionId ?? raw.session_id);
  if (!id) return null;

  const title = readString(raw.title)?.trim() || "新会话";
  const workspace =
    readString(raw.workspace ?? raw.workspacePath ?? raw.workspace_path)?.trim() ?? "";
  const createdAt = readString(raw.createdAt ?? raw.created_at) ?? "";
  const updatedAt = readString(raw.updatedAt ?? raw.updated_at) ?? createdAt;

  const lastSeqRaw = raw.lastSeq ?? raw.last_seq;
  const lastSeq =
    typeof lastSeqRaw === "number" && Number.isFinite(lastSeqRaw) && lastSeqRaw >= 0
      ? Math.trunc(lastSeqRaw)
      : 0;
  const running = raw.running === true || raw.status === "running";

  let status: "active" | "closed" | string = "active";
  if (typeof raw.status === "string") {
    if (raw.status === "closed" || raw.status === "archived" || raw.status === "deleted") {
      status = "closed";
    } else if (raw.status === "active" || raw.status === "running") {
      status = "active";
    } else {
      status = raw.status;
    }
  }
  if (createdAt === "" && updatedAt === "") {
    // 保持空字符串交由映射层 fallback nowMs；不在这里伪造时间戳字符串。
  }
  void fallbackNowMs;
  return { id, title, workspace, createdAt, updatedAt, status, lastSeq, running };
}

export function normalizeWorkspaceEnsureResult(raw: unknown): WorkspaceEnsureResult | null {
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    return trimmed ? { path: trimmed, created: false } : null;
  }
  if (!isRecord(raw)) return null;
  const direct = readNonEmptyString(raw.path ?? raw.workspacePath ?? raw.workspace_path);
  if (direct) {
    return { path: direct, created: raw.created === true };
  }
  const nested = isRecord(raw.workspace) ? raw.workspace : null;
  if (nested) {
    const nestedPath = readNonEmptyString(nested.path ?? nested.workspacePath ?? nested.workspace_path);
    if (nestedPath) return { path: nestedPath, created: raw.created === true };
  }
  const result = isRecord(raw.result) ? raw.result : null;
  if (result) return normalizeWorkspaceEnsureResult(result);
  return null;
}

function joinPath(parentPath: string, name: string): string {
  if (!parentPath) return name;
  const last = parentPath[parentPath.length - 1];
  if (last === "/" || last === "\\") return `${parentPath}${name}`;
  const separator = parentPath.includes("\\") && !parentPath.includes("/") ? "\\" : "/";
  return `${parentPath}${separator}${name}`;
}

function normalizeFileEntry(raw: unknown, parentPath: string): FileEntry | null {
  if (!isRecord(raw)) return null;
  const nameRaw = readNonEmptyString(raw.name ?? raw.fileName ?? raw.file_name);
  const pathRaw = readNonEmptyString(raw.path ?? raw.fullPath ?? raw.full_path);
  const name = nameRaw ?? (pathRaw ? pathRaw.split(/[\\/]/).filter(Boolean).pop() ?? pathRaw : undefined);
  if (!name) return null;
  const path = pathRaw ?? joinPath(parentPath, name);

  const typeRaw = raw.type ?? raw.kind;
  const isDirectory =
    typeRaw === "directory" ||
    typeRaw === "dir" ||
    typeRaw === "folder" ||
    raw.isDirectory === true ||
    raw.is_directory === true;
  const isSymbolicLink =
    raw.isSymbolicLink === true ||
    raw.is_symbolic_link === true ||
    raw.symlink === true ||
    typeRaw === "symlink";

  const entry: FileEntry = {
    name,
    path,
    type: isDirectory ? "directory" : "file",
  };
  if (isSymbolicLink) {
    entry.isSymbolicLink = true;
  }
  return entry;
}

export function normalizeFileEntries(raw: unknown, parentPath: string): FileEntry[] {
  const list = Array.isArray(raw)
    ? raw
    : isRecord(raw)
      ? Array.isArray(raw.entries)
        ? raw.entries
        : Array.isArray(raw.files)
          ? raw.files
          : Array.isArray(raw.children)
            ? raw.children
            : null
      : null;
  if (!list) {
    throw new Error("WitCode 后端 zcode_fs_readdir 返回了无效的目录列表");
  }
  return list
    .map((item) => normalizeFileEntry(item, parentPath))
    .filter((entry): entry is FileEntry => entry !== null);
}

export function normalizeFileStat(raw: unknown, fallbackPath: string): FileStat | null {
  if (!isRecord(raw)) return null;
  const typeRaw = raw.type ?? raw.kind;
  const isDirectory =
    typeRaw === "directory" ||
    typeRaw === "dir" ||
    typeRaw === "folder" ||
    raw.isDirectory === true ||
    raw.is_directory === true;
  const isSymlink =
    raw.isSymbolicLink === true ||
    raw.is_symbolic_link === true ||
    raw.symlink === true ||
    typeRaw === "symlink";
  let type: "file" | "directory" = isDirectory ? "directory" : "file";
  if (isSymlink) {
    // 符号链接保留其目标类型；无法判断时按文件处理，避免把链接当作目录遍历出错。
    const targetType = raw.targetType ?? raw.target_type ?? raw.resolvedType;
    type = targetType === "directory" ? "directory" : "file";
  }
  const path = readNonEmptyString(raw.path) ?? fallbackPath;
  if (!path) return null;
  const sizeRaw = raw.size ?? raw.bytes;
  const mtimeRaw = raw.mtimeMs ?? raw.mtime_ms ?? raw.modifiedMs ?? raw.modified_ms;
  const stat: FileStat = { path, type };
  if (typeof sizeRaw === "number" && Number.isFinite(sizeRaw) && sizeRaw >= 0) {
    stat.size = Math.trunc(sizeRaw);
  }
  if (typeof mtimeRaw === "number" && Number.isFinite(mtimeRaw) && mtimeRaw >= 0) {
    stat.mtimeMs = Math.trunc(mtimeRaw);
  }
  return stat;
}

export function normalizeTextSlice(
  raw: unknown,
  params: { path: string; offset?: number; length?: number },
): FileTextSlice {
  if (typeof raw === "string") {
    const bytes = new TextEncoder().encode(raw).length;
    const offset = params.offset ?? 0;
    return {
      path: params.path,
      content: raw,
      offset,
      bytesRead: bytes,
      totalBytes: offset + bytes,
      truncated: false,
      isBinary: false,
    };
  }
  if (!isRecord(raw)) {
    throw new Error("WitCode 后端 zcode_fs_read_text 返回了无效的文本切片");
  }
  const content = readString(raw.content);
  if (content === undefined) {
    throw new Error("WitCode 后端 zcode_fs_read_text 响应缺少 content 字段");
  }
  const offsetRaw = raw.offset ?? params.offset;
  const offset =
    typeof offsetRaw === "number" && Number.isFinite(offsetRaw) && offsetRaw >= 0
      ? Math.trunc(offsetRaw)
      : 0;
  const bytesReadRaw = raw.bytesRead ?? raw.bytes_read;
  const bytesRead =
    typeof bytesReadRaw === "number" && Number.isFinite(bytesReadRaw) && bytesReadRaw >= 0
      ? Math.trunc(bytesReadRaw)
      : new TextEncoder().encode(content).length;
  const totalBytesRaw = raw.totalBytes ?? raw.total_bytes;
  const totalBytes =
    typeof totalBytesRaw === "number" && Number.isFinite(totalBytesRaw) && totalBytesRaw >= 0
      ? Math.trunc(totalBytesRaw)
      : offset + bytesRead;
  const truncated = raw.truncated === true || raw.isTruncated === true;
  const isBinary = raw.isBinary === true || raw.binary === true;
  const path = readNonEmptyString(raw.path) ?? params.path;
  return { path, content, offset, bytesRead, totalBytes, truncated, isBinary };
}

export function normalizeSystemInfo(raw: unknown): SystemInfo {
  if (!isRecord(raw)) {
    throw new Error("WitCode 后端 zcode_system_info 返回了无效的系统信息");
  }
  const homedir = readString(raw.homedir ?? raw.homeDir ?? raw.home_dir) ?? "";
  const platform = readString(raw.platform) ?? "";
  if (!homedir && !platform) {
    throw new Error("WitCode 后端 zcode_system_info 响应缺少 homedir/platform");
  }
  return { homedir, platform };
}

export function normalizeProviderTestResult(raw: unknown): ProviderTestResult {
  if (typeof raw === "boolean") {
    return raw ? { ok: true } : { ok: false, error: "供应商连通性测试失败" };
  }
  if (!isRecord(raw)) {
    return { ok: false, error: "WitCode 后端 provider_test 返回了无效结果" };
  }
  const ok = raw.ok === true || raw.success === true;
  const latencyRaw = raw.latency_ms ?? raw.latencyMs;
  const model = readNonEmptyString(raw.model);
  const error = readNonEmptyString(raw.error ?? raw.message) ??
    (ok ? undefined : "供应商连通性测试失败");
  return {
    ok,
    ...(typeof latencyRaw === "number" && Number.isFinite(latencyRaw)
      ? { latencyMs: Math.trunc(latencyRaw) }
      : {}),
    ...(model ? { model } : {}),
    ...(error ? { error } : {}),
  };
}
