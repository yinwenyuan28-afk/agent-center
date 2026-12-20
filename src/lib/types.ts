/**
 * 前后端共享的数据契约。
 *
 * 这里的每个类型都对应 Rust 侧 serde 的序列化结构。
 * 改这里的时候必须同步改 `src-tauri/src/types.rs`，否则界面会拿到 undefined。
 */

/** 链接的实际落地方式。auto 只出现在配置里，实际结果一定是后四种之一。 */
export type LinkKind = 'symlink' | 'junction' | 'hardlink' | 'copy';

/** 单条映射的健康状态。 */
export type HealthState = 'ok' | 'drifted' | 'broken' | 'missing';

/**
 * 一个 agent 的指令文档现状：通用片段 + 专用片段 + 合成产物。
 *
 * 有专用片段、或者母版里有它看不到的 § 段的 agent，读的是合成文件；
 * 其余的直接读通用母版。界面用它渲染片段选项卡和「待生成」提示。
 */
export interface AgentDoc {
  /** agent 标识，如 cursor */
  agent: string;
  /** 展示名 */
  label: string;
  /** 通用母版路径 */
  commonPath: string;
  /** 该 agent 的指令文件最终落点，如 ~/.cursor/AGENTS.md */
  target: string;
  /** 专用片段路径，无论存不存在都给出来，方便界面做「新建」 */
  specificPath: string;
  /** 专用片段是否存在。false 表示它只读通用部分（母版原文或按段过滤后的内容） */
  specificExists: boolean;
  /** 合成产物路径。不需要合成时为 null */
  composedPath: string | null;
  /** 合成产物与当前片段内容不一致，需要重建 */
  composedStale: boolean;
  /** 这个 agent 最终会读到的字节数 */
  bytes: number;
  /** 该 agent 的配置目录是否存在。false 表示工具未安装 */
  installed: boolean;
  /** 母版里的 § 段总数。母版不存在或标签写错时为 0 */
  segmentsTotal: number;
  /** 这个 agent 看得到的段数 */
  segmentsIncluded: number;
  /** 这个 agent 看不到的段（写了 id 用 id，没写用起始行号），按文件顺序 */
  segmentsExcluded: string[];
  /** 母版 § 标签写错时的说明，带行号。没错时为 null */
  segmentError: string | null;
}

/**
 * 母版按 § 切开的一段：界面上每段是一个独立方框，可以单独编辑。
 *
 * index 是段在母版里的顺序（从 0 开始），改段时按它指段——没写 id 的段也有编号。
 */
export interface DocSegment {
  /** 段在母版里的顺序，从 0 开始 */
  index: number;
  /** 段 id，没写时为 null */
  id: string | null;
  /** 白名单。null 表示全体可见 */
  agents: string[] | null;
  /** 黑名单。null 表示没写这一项 */
  exclude: string[] | null;
  /** 段正文原文 */
  body: string;
  /** 分隔行在母版里的行号，从 1 开始 */
  line: number;
  /** 这一段前面有没有 § 分隔行。存量母版第一段前面没有 */
  hasSeparator: boolean;
}

/**
 * 改一段或多段的请求：正文和适用范围分开给，没给的保持原样。
 *
 * scopeKind：keep 不动范围（只改正文时用）、all 全体可见、
 * allow 白名单（只给 scopeAgents 里的）、exclude 黑名单（排除名单里的）。
 */
export interface SegmentEdit {
  /** 改第几段，从 0 开始，与 DocSegment.index 对应 */
  index: number;
  /** 新正文，null 表示正文不动 */
  body: string | null;
  /** 范围怎么改：keep / all / allow / exclude */
  scopeKind: string;
  /** allow / exclude 时的 agent 名单 */
  scopeAgents: string[];
}

/** 一个 agent 的指令文件映射及其当前状态。 */
export interface Mapping {
  /** agent 标识，如 claude / zcode / cursor */
  agent: string;
  /** 展示用名称，如 "Claude Code" */
  label: string;
  /** 母版路径，如 ~/.agents/AGENTS.md */
  source: string;
  /** 目标路径，如 ~/.claude/CLAUDE.md */
  target: string;
  /** 配置里要求的方式 */
  mode: 'auto' | LinkKind;
  /** 实测落地的方式；目标不存在时为空 */
  actual: LinkKind | null;
  /** 健康状态 */
  health: HealthState;
  /** 该 agent 的配置目录是否存在。false 表示工具未安装，同步时会跳过 */
  installed: boolean;
  /** 用户取消了这个映射。为 true 时目标已删掉，同步也不会再建回来 */
  disabled: boolean;
  /** 补充说明，如 "内容与母版不同" / "链接目标不存在" */
  note: string | null;
}

/** 一个已收集的 skill。 */
export interface Skill {
  /** 目录名，也是唯一标识 */
  name: string;
  /** SKILL.md 里 frontmatter 的 description，没写则为空串 */
  description: string;
  /** 标签列表 */
  tags: string[];
  /** 是否由 npx skills 管理（在 .skill-lock.json 里有记录） */
  managed: boolean;
  /** 受管时的来源仓库，如 "MiniMax-AI/skills" */
  source: string | null;
  /** 内容指纹，取前 8 位展示 */
  hash: string;
  /** 目录内文件数 */
  fileCount: number;
  /** 目录字节数 */
  sizeBytes: number;
  /** 白名单、黑名单、停用，三者都为空时通用。 */
  agents: string[];
  exclude: string[];
  disabled: boolean;
  /** 实际原件路径，迁移前显示旧目录。 */
  storePath: string | null;
  /** 按当前范围检查所有链接。 */
  linkState: PrivateLinkState;
}

/** skill 的链接健康状态。 */
export type PrivateLinkState = 'ok' | 'broken' | 'missing';

/** 专用 skill 在某个 agent 目录里的一处链接现场。 */
export interface PrivateLinkView {
  /** agent 标识 */
  agent: string;
  /** agent 展示名 */
  label: string;
  /** 该 agent 的 skills 目录里这个 skill 的位置 */
  path: string;
  /** 这一处的状态 */
  state: PrivateLinkState;
  /** 实际链接方式，不是链接时为空 */
  actual: LinkKind | null;
  /** 补充说明，如 "链接指向外部目录" */
  note: string | null;
}

/** 一条 skill 记录的完整视图。 */
export interface SkillMappingView {
  skill: string;
  agents: string[];
  exclude: string[];
  disabled: boolean;
  /** 本体所在目录 */
  storePath: string;
  /** 本体是否存在 */
  storeExists: boolean;
  /** 各 agent 的链接状态 */
  links: PrivateLinkView[];
  /** 整体状态：全部 ok 才 ok，否则取最差的那个 */
  state: PrivateLinkState;
  /** 配置里要求的链接方式 */
  mode: 'auto' | LinkKind;
}

/** 散落在别的 agent 目录里、尚未收进 ~/.agents 的 skill。 */
export interface OrphanSkill {
  name: string;
  /** 出现在哪个 agent 目录，如 ".cursor/skills" */
  location: string;
  /** 哪个 agent 的目录，如 "cursor"。为 null 时不能标记专用 */
  agent: string | null;
  /** 完整路径 */
  path: string;
  /** 与中心库同名 skill 的比对结果 */
  relation: 'unique' | 'identical' | 'conflict' | 'broken-link';
  /** 散落这一份的 SKILL.md 描述。冲突时用来和中心库那份对照 */
  description: string;
  /** 目录内文件数 */
  fileCount: number;
  /** 目录字节数 */
  sizeBytes: number;
  /** 内容指纹前 8 位 */
  hash: string;
}

/**
 * 用户对一条散落 skill 选定的处置方式。
 *
 * 每个 relation 可用的动作：
 * - unique        → import（移入中心库）/ privatize（标记为当前 agent 专用）
 *                   / delete（删掉）
 * - identical     → dedupe（用中心库那份，按范围同步）/ delete
 * - conflict      → take-orphan（采用散落版）/ take-shared（采用中心库版）/ delete
 * - broken-link   → remove-link
 *
 * privatize 只对 unique 开放：中心库已有同名 skill 时，那份是公共的，
 * 把它标成专用等于拿走别人也在用的东西。
 */
export type OrphanAction =
  | 'import'
  | 'privatize'
  | 'dedupe'
  | 'take-orphan'
  | 'take-shared'
  | 'delete'
  | 'remove-link';

/** 一条处置的执行结果。 */
export interface OrphanActionResult {
  name: string;
  path: string;
  action: OrphanAction;
  ok: boolean;
  /** 人话说明，成功或失败都写在这里 */
  message: string;
}

/** 一次 collect 操作的完整计划，dry-run 时就是这个结构。 */
export interface CollectPlan {
  /** 会移入中心库的 */
  toImport: OrphanSkill[];
  /** 内容相同、可备份去重的 */
  toDedupe: OrphanSkill[];
  /** 内容冲突、需要人工决定的 */
  conflicts: OrphanSkill[];
  /** 坏链接，只报告 */
  broken: OrphanSkill[];
}

/** git 状态快照。 */
export interface GitStatus {
  /** 是否为 git 仓库 */
  isRepo: boolean;
  branch: string;
  /** 当前分支是否配置了上游。false 时 ahead/behind 没有意义 */
  hasUpstream: boolean;
  /** 相对上游领先的提交数 */
  ahead: number;
  /** 落后上游的提交数 */
  behind: number;
  /** 有未提交改动的路径 */
  changed: GitChange[];
  /** 远端地址，没有则为空串 */
  remote: string;
}

export interface GitChange {
  path: string;
  /** M 修改 / A 新增 / D 删除 / ?? 未跟踪 */
  status: string;
}

/** npx skills 的受管 skill 快照。 */
export interface ManagedSkill {
  name: string;
  source: string;
  sourceType: string;
  /** 分支/标签/SHA，没有则为空 */
  ref: string | null;
  /** 内容指纹前 8 位 */
  hashShort: string;
  installedAt: string;
  updatedAt: string;
  /** 是否检测到可用更新；null 表示未检查 */
  hasUpdate: boolean | null;
}

/** 命令执行结果，用于把 CLI 的原始输出透传给界面日志区。 */
export interface RunResult {
  ok: boolean;
  exitCode: number;
  /** 合并后的 stdout + stderr，保留原始顺序不可得时先 stdout 后 stderr */
  output: string;
}

// ---- API key 体检 ----
//
// 注意：这组类型里没有任何密钥字段。密钥原文从不跨进程边界传输。

/** 一条凭证的体检信息。 */
export interface CredentialEntry {
  /** 哪个 agent 在用 */
  agent: string;
  /** 归一化后的服务商标识 */
  provider: string;
  /** api_key 或 oauth */
  kind: string;
  /** 具体落在哪个文件、哪个字段 */
  location: string;
  /** 密钥指纹前 8 位 */
  fingerprint: string;
  /** 密钥字符数 */
  length: number;
  /** 密钥末尾 4 位，帮助人辨认 */
  tail: string;
  /** 同一个指纹还出现在哪些别的 agent 上 */
  sharedWith: string[];
  /** 是否在多个 agent 上重复 */
  duplicated: boolean;
}

/** 读不到明文、需要用户自己登录的 agent。 */
export interface UnsupportedAgent {
  agent: string;
  reason: string;
}

/** 一次完整体检的结果。 */
export interface CredentialOverview {
  /** 按 provider 分组后的全部凭证 */
  providers: CredentialEntry[][];
  /** 读不到明文的 agent */
  unsupported: UnsupportedAgent[];
  /** 凭证总条数 */
  totalEntries: number;
  /** 不同的 key 数量 */
  uniqueKeys: number;
  /** 重复的 key 组数 */
  duplicatedKeys: number;
  /** 配了多把不同 key 的 provider 数量 */
  providersWithMultipleKeys: number;
}

// ---- provider 统一管理 ----

/** 模型价格（每百万 token）。目前只有 Pi 的配置里有。 */
export interface ModelCost {
  input?: number;
  output?: number;
  cacheRead?: number;
  cacheWrite?: number;
}

/**
 * 一个模型的能力描述。
 *
 * 除 id 外全部可选。留空表示「不指定，沿用 agent 配置里的现有值或内置默认」。
 * 这样只写了 id 的存量母版升级后行为不变。
 */
export interface ModelSpec {
  id: string;
  /** 展示名。留空时用 id */
  name?: string;
  /** 上下文窗口 */
  contextWindow?: number;
  /** 单次最大输出 token */
  maxOutputTokens?: number;
  /** 能接受的输入类型：text / image / video / pdf */
  inputModalities: string[];
  /** 能产出的输出类型 */
  outputModalities: string[];
  /** 是否支持推理 */
  reasoning?: boolean;
  /** 可选推理档位：low / medium / high / max … */
  reasoningEfforts: string[];
  /** 默认推理档位 */
  defaultEffort?: string;
  /** 是否支持函数调用 */
  toolCall?: boolean;
  cost?: ModelCost;
}

/**
 * Claude Code 档位 → 本 provider 模型 id。
 *
 * 对应 settings.json 里的 ANTHROPIC_DEFAULT_{OPUS,SONNET,HAIKU}_MODEL
 * 与 ANTHROPIC_MODEL。字段名与母版一致：default 不是 defaultModel。
 */
export interface ClaudeModelMap {
  opus?: string;
  sonnet?: string;
  haiku?: string;
  /** 对应 ANTHROPIC_MODEL */
  default?: string;
}

/** 母版里的一条 provider。不含密钥原文，只有长度和末尾。 */
export interface ProviderView {
  id: string;
  name: string;
  baseUrl: string;
  /** 默认协议标识：anthropic / openai-chat / openai-responses / google-generative-ai */
  kind: string;
  /** 协议展示名，如 "OpenAI Responses" */
  kindLabel: string;
  /**
   * 按 agent 覆盖的协议。key 是 agent id，value 是协议标识。
   *
   * 协议不是 provider 的属性而是 provider × agent 的：同一个端点
   * 在 ZCode 里可能是 anthropic、在 Pi 里是 openai-responses。
   * 这里只列和默认值不同的那些。
   */
  agentKinds: Record<string, string>;
  /** 模型列表，带能力元数据 */
  models: ModelSpec[];
  agents: string[];
  /** Claude Code 档位映射；未配置时为空对象 */
  claudeModelMap: ClaudeModelMap;
  /**
   * Codex 是否绕过 ChatGPT 后端（写 `requires_openai_auth`）。
   *
   * null 表示交给注入器按盘上登录态自动判断；true / false 是用户强制指定。
   */
  codexRequiresOpenaiAuth: boolean | null;
  /**
   * 分配给 Codex 时写进 `config.toml` 顶层 `model` 的模型 id。
   *
   * Codex 的模型选择器只列它自己的官方目录，自定义 provider 的模型进不去，
   * 所以只能靠这个字段决定用哪个。null 表示回退到 `models` 的第一个。
   */
  codexModel: string | null;
  /**
   * Codex 是否启用 WebSocket（`supports_websockets`）。
   *
   * null 表示不写这个键；false 关闭 WebSocket，避免端点不支持时反复无效重连。
   */
  codexSupportsWebsockets: boolean | null;
  /**
   * Codex 拉模型目录的地址（`model_catalog_url`），一般是 `<baseUrl>/models`。
   *
   * null 表示不写这个键。
   */
  codexModelCatalogUrl: string | null;
  note: string;
  /**
   * key 明文原文。
   *
   * 母版文件本身就是明文，界面又是本机 WebView，所以直接给原文 ——
   * 编辑框能显示当前 key，不用凭末尾 4 位猜。
   */
  apiKey: string;
  /** key 长度，0 表示没配 */
  keyLen: number;
  /** key 末尾 4 位 */
  keyTail: string;
}

/**
 * Codex 连接参数的实际状态，读自 `~/.codex/config.toml`。
 *
 * 界面用它预填「连接设置」：显示值以盘上为准，母版只作为写入记录。
 */
export interface CodexConnectionStatus {
  /** 配置文件是否存在 */
  available: boolean;
  /** 实际读写的文件路径 */
  path: string;
  /** 当前生效的 provider 表名；null 表示表不存在，控件应禁用 */
  providerId: string | null;
  /** 表里的 base_url，用来猜模型目录地址 */
  baseUrl: string | null;
  /** 当前 supports_websockets；null 表示文件里没写这个键 */
  supportsWebsockets: boolean | null;
  /** 当前 model_catalog_url；null 表示文件里没写这个键 */
  modelCatalogUrl: string | null;
  /** 当前 requires_openai_auth；null 表示没写（Codex 自动判断） */
  requiresOpenaiAuth: boolean | null;
}

/**
 * Claude Code 首次启动引导（onboarding）开关的状态。
 *
 * 对应 `~/.claude.json` 根上的 `hasCompletedOnboarding`。这个标记和
 * provider 无关，是「这台机器上的 Claude Code 是否已完成引导」。
 */
export interface ClaudeOnboardingStatus {
  /** 实际读写的文件路径 */
  path: string;
  /** Claude Code 装没装 */
  available: boolean;
  /** 当前是否已跳过引导 */
  skipped: boolean;
}

/** 一条差异。 */
export interface ProviderDiffLine {
  agent: string;
  path: string;
  action: 'add' | 'update' | 'remove' | 'unchanged' | 'conflict';
  target: string;
  detail: string;
}

/** provider 差异报告。 */
export interface ProviderDiffReport {
  lines: ProviderDiffLine[];
  conflicts: string[];
  agentCount: number;
  changedFiles: number;
}

/** provider 同步结果。 */
export interface ProviderSyncReport {
  ok: boolean;
  written: string[];
  skipped: string[];
  backups: string[];
  log: string[];
}

/** provider 分配矩阵：provider 池 × agent，和 MCP 那份同形。 */
export interface ProviderMatrix {
  columns: AgentColumn[];
  providers: ProviderView[];
  /** 池子是空的 */
  empty: boolean;
}

// ---- Cursor 的自带密钥（BYOK） ----
//
// Cursor 的配置在 SQLite 库 `state.vscdb` 里，不在任何文本文件，也不参与
// `providers sync`。所以单独一组类型和命令。同样不含密钥原文。

/** Cursor 当前的 BYOK 配置。 */
export interface CursorByokState {
  /** Cursor 库文件存在 */
  installed: boolean;
  /** `Use OpenAI API Key` 开关。false 时自定义模型一定用不了 */
  useOpenaiKey: boolean;
  /** 当前接口地址；null 表示没覆盖，走 OpenAI 官方 */
  baseUrl: string | null;
  /** 库里存着的密钥长度。0 表示没存过 */
  keyLen: number;
  /** 密钥末尾 4 位 */
  keyTail: string;
  /** 已添加的自定义模型名 */
  userAddedModels: string[];
  /** 库文件路径 */
  dbPath: string;
  /** Cursor 进程是否在运行。运行中不允许写入 */
  running: boolean;
}

/** 要让某个 provider 在 Cursor 里生效，还差哪些改动。 */
export interface CursorByokPlan {
  /** 要开关总开关时给出目标值 */
  setUseOpenaiKey: boolean | null;
  /** 要改接口地址时给出目标值 */
  setBaseUrl: string | null;
  /** 要不要写密钥 */
  writeKey: boolean;
  /** 要加进模型选择器的名字 */
  addModels: string[];
  /** 要从模型选择器里删掉的名字 */
  removeModels: string[];
  /** 面向人的说明，一行一条 */
  summary: string[];
  /** 什么都不用做 */
  noop: boolean;
}

/** 首选 Agent 标识及可选来源的标识、显示名。 */
export interface ProviderImportSettings {
  preferredAgent: string;
  agents: [string, string][];
}

/** 本轮扫描预览，只有确认时才提交版本和选项编号。 */
export interface ProviderImportPreview {
  revision: string;
  preferredLabel: string;
  groups: ProviderImportGroup[];
  skipped: string[];
}

/** 同一端点的变更及目标主库记录。 */
export interface ProviderImportGroup {
  id: string;
  name: string;
  baseUrl: string;
  kind: string;
  isNew: boolean;
  rows: ProviderImportRow[];
}

/** 每行最多采用一个来源，current 为空时可安全补充。 */
export interface ProviderImportRow {
  action: 'key' | 'protocol' | 'model' | 'field';
  model: string;
  label: string;
  current: string;
  preferredId: number | null;
  options: ProviderImportOption[];
}

/** 密钥只展示指纹。 */
export interface ProviderImportOption {
  id: number;
  source: string;
  value: string;
}

/** 一条模型回填记录。 */
export interface BackfillLine {
  provider: string;
  model: string;
  /** 从哪个 agent 读到的 */
  source: string;
  /** 填了哪些字段，如 "context_window=1000000" */
  filled: string[];
}

/** 协议不一致：母版里的协议和某个 agent 配置里实际写的不一样。 */
export interface KindMismatch {
  provider: string;
  agent: string;
  /** 母版要求的协议 */
  master: string;
  /** agent 配置里实际的协议 */
  actual: string;
}

/** 模型元数据回填报告。 */
export interface BackfillReport {
  /** 一共补了多少个字段 */
  filledFields: number;
  lines: BackfillLine[];
  /** 母版里没有对应端点的 provider（不导入，只报告） */
  skippedProviders: string[];
  /** 协议不一致的条目。只报告，不自动改 */
  kindMismatches: KindMismatch[];
  /** 是否真的写了母版 */
  wrote: boolean;
}

// ---- MCP 统一管理 ----

/** 母版里的一条 MCP server。env/headers 只返回值名，不返回值。 */
export interface McpServerView {
  id: string;
  name: string;
  /** stdio / sse / http */
  transport: string;
  command: string;
  args: string[];
  cwd: string;
  url: string;
  /** 环境变量名列表 */
  envKeys: string[];
  /** 请求头名列表 */
  headerKeys: string[];
  enabled: boolean;
  agents: string[];
  note: string;
}

/** MCP 差异行。 */
export interface McpDiffLineView {
  agent: string;
  path: string;
  /** add / update / unchanged */
  action: string;
  target: string;
  detail: string;
}

/** MCP 差异报告。 */
export interface McpDiffReportView {
  lines: McpDiffLineView[];
  agentCount: number;
  changedFiles: number;
}

/** MCP 同步结果。 */
export interface McpSyncReportView {
  ok: boolean;
  written: string[];
  skipped: string[];
  backups: string[];
  log: string[];
}

/** MCP 导入预览。确认前只读扫描，列出将要写入母版的变更。 */
export interface McpImportPreview {
  /** 预览版本。确认时原样回传；母版或扫描结果变化会被后端拒绝 */
  revision: string;
  /** 新增 server 的摘要行 */
  added: string[];
  /** 连接配置更新摘要行 */
  updated: string[];
  /** 分配合并摘要行 */
  assigned: string[];
  /** 当前配置里已不存在、需要从母版移除的分配说明 */
  removed: string[];
  /** 多来源配置不一致、不会自动覆盖的提示 */
  conflicts: string[];
}

/** 矩阵的列：一个 agent。 */
export interface AgentColumn {
  agent: string;
  label: string;
  /** 配置文件是否存在 */
  available: boolean;
  /** 读不到的原因 */
  note: string;
  /** 单槽位：同一时刻只能有一个条目在它上面生效。界面点选时要自动摘掉其他的 */
  singleSlot: boolean;
  /**
   * 这个 agent 支持哪些协议。空数组 = 全部四种。
   *
   * 界面给某个 agent 选协议时只列这些 —— Codex 只有 responses、
   * Claude 只有 anthropic，列别的等于骗人。
   */
  supportedKinds: string[];
}

/** 矩阵的一格：某个 server 在某个 agent 上的实际状态。 */
export interface McpCellState {
  agent: string;
  /** synced / pending_add / pending_update / extra / disabled */
  state: string;
  /** 给人看的说明，例如具体哪些字段不同 */
  detail: string;
}

/** 矩阵的行：一个 MCP server。 */
export interface MatrixRow {
  id: string;
  name: string;
  transport: string;
  /** 命令或 URL */
  target: string;
  enabled: boolean;
  /** 已分配给哪些 agent */
  assigned: string[];
  /** 每个 agent 格子的实际状态；未分配且配置里也没有的格子不列出 */
  states: McpCellState[];
  note: string;
}

/** 完整的分配矩阵。 */
export interface McpMatrix {
  columns: AgentColumn[];
  rows: MatrixRow[];
  /** 池子是空的 */
  empty: boolean;
}

// ---- token 用量统计 ----

/**
 * 一条按 天 × agent × 模型 聚合的用量。
 *
 * `input` 是归一后的输入量，**含缓存命中**。四个 agent 的原始口径不一致
 * （pi 与 claude 的 input 不含缓存，zcode 与 codex 的含），
 * 后端已经统一折算，界面直接相加不会算错。
 */
export interface UsageRow {
  /** 本地日期，形如 2026-11-12 */
  date: string;
  agent: string;
  model: string;
  /** 输入 token，含缓存命中 */
  input: number;
  output: number;
  /** 模型调用次数，不含失败和空回包 */
  calls: number;
}

/** 一个 agent 的统计状态。 */
export interface UsageAgentStatus {
  agent: string;
  label: string;
  /** 有没有实现用量采集。false 时开关不可点 */
  supported: boolean;
  /** 用户是否勾选了纳入统计 */
  enabled: boolean;
  /** 数据源在不在 */
  available: boolean;
  /** 数据源位置 */
  source: string;
  /** 口径说明或已知限制 */
  note: string;
  /** 本次读到的记录条数 */
  records: number;
  /** 读取失败原因。空串表示正常 */
  error: string;
}

/** 用量统计结果。 */
export interface UsageReport {
  /** 统计窗口天数，0 = 不限 */
  days: number;
  agents: UsageAgentStatus[];
  /** 按天聚合的明细，日期倒序 */
  rows: UsageRow[];
  /** 折线图与饼图的数据 */
  charts: UsageCharts;
}

/** 折线图的一个点：某天某模型的总量。 */
export interface TrendPoint {
  /** 本地日期 2026-11-12 */
  date: string;
  model: string;
  /** 输入 + 输出 */
  tokens: number;
}

/** 饼图的一块。 */
export interface ModelShare {
  model: string;
  /** 输入 + 输出 */
  tokens: number;
  /** 占总量的百分比，0~100 */
  percent: number;
  calls: number;
}

/** 图表数据。 */
export interface UsageCharts {
  /** 折线图每条线的名称，按总量降序 */
  models: string[];
  trend: TrendPoint[];
  /** 饼图数据，按总量降序 */
  shares: ModelShare[];
  /** 折线图横轴日期，升序 */
  dates: string[];
}

// ---- 系统提示词占用分析 ----

/** 一个 MCP 工具的定义占用估算（探测成功时才有）。 */
export interface PromptMcpTool {
  /** 工具名 */
  name: string;
  /** name + description 的估算 token 数 */
  descriptionTokens: number;
  /** 参数 schema 的估算 token 数 */
  schemaTokens: number;
  /** 本工具合计 */
  totalTokens: number;
}

/**
 * 一个 agent 启用的一条 MCP server 及其占用。
 *
 * 默认 probeStatus 为 `none`：只算了本地配置文字的估算值，不含工具定义。
 * 点「探测」后变 `ok` / `failed` / `unsupported`。
 */
export interface PromptMcpUsage {
  /** server 标识 */
  id: string;
  /** 展示名 */
  name: string;
  /** 传输协议：stdio / sse / http */
  transport: string;
  /** 在该 agent 里是否启用。停用的仍列出来，合计不算 */
  enabled: boolean;
  /** 在哪读到的（母版或配置文件名） */
  location: string;
  /** 本地配置文字的估算 token 数（不含工具定义） */
  configTokens: number;
  /** 探测状态：none / ok / failed / unsupported */
  probeStatus: string;
  /** 探测来源：fresh（刚探）/ cache（缓存命中）/ 空串（未探） */
  probeSource: string;
  /** 探测完成时间（ISO 8601 UTC）。未探时为空串 */
  probedAt: string;
  /** 探测失败原因。成功或未探测时为空串 */
  probeError: string;
  /** 工具定义合计的估算 token 数。未探测时为 0 */
  probedTokens: number;
  /** 探测到的工具数。未探测时为 0 */
  toolCount: number;
  /** 每个工具的占用明细。未探测或失败时为空 */
  tools: PromptMcpTool[];
}

/**
 * 一个 agent 实际启用的一条 skill 及两部分占用。
 *
 * 列表只显示常驻部分（name + description），全文在展开时单独看，
 * 不计入合计 —— 全文是任务触发时才读进来。
 */
export interface PromptSkillUsage {
  /** skill 目录名 */
  name: string;
  /** frontmatter 里的 description */
  description: string;
  /** description 为空时为 true */
  missingDescription: boolean;
  /** 常驻估算：name + description */
  constantTokens: number;
  /** SKILL.md 全文估算，不计入合计 */
  fullTokens: number;
  /** SKILL.md 全文字节数 */
  bytes: number;
  /** SKILL.md 实际路径（~ 形式） */
  path: string;
}

/** 一个 agent 的系统提示词占用：指令文档 + 常驻 skill + MCP 配置。 */
export interface PromptAgentUsage {
  /** agent 标识 */
  agent: string;
  /** 展示名 */
  label: string;
  /** 配置根目录是否存在。false 表示未安装，数字仍按母版/共享盘算 */
  installed: boolean;
  /** 指令文档（通用 + 专用合成后）的估算 token 数 */
  docTokens: number;
  /** 指令文档字节数 */
  docBytes: number;
  /** 指令文档实际落点路径（~ 形式） */
  docPath: string;
  /** 是否有专用片段 */
  hasSpecific: boolean;
  /** 通用母版部分的估算 token 数 */
  commonTokens: number;
  /** 专用片段部分的估算 token 数。没有专用片段时为 0 */
  specificTokens: number;
  /** 实际启用的 skill 列表 */
  skills: PromptSkillUsage[];
  /** 实际启用的 MCP server 列表（含停用的，停用不计入合计） */
  mcp: PromptMcpUsage[];
  /** 合计常量 = docTokens + skillsConstantTokens + mcpConfigTokens */
  totalConstantTokens: number;
  /** 其中的 skill 常驻合计 */
  skillsConstantTokens: number;
  /** 其中的 MCP 配置合计（只算启用的） */
  mcpConfigTokens: number;
  /** 是否有任意一条 MCP 探测成功 */
  hasProbedMcp: boolean;
  /** 口径说明，如未安装、共享目录等 */
  note: string;
}

/** 系统提示词占用总报告。 */
export interface PromptUsageReport {
  /** 每个 agent 的占用，顺序同注册表 */
  agents: PromptAgentUsage[];
  /** 通用母版本身的估算 token 数 */
  commonTokens: number;
  /** 通用母版本身的字节数 */
  commonBytes: number;
  /** 估算公式的人话说明，显示在页首 */
  method: string;
}

/** 一次 MCP 单条探测的结果。 */
export interface PromptMcpProbe {
  /** server 标识 */
  id: string;
  /** ok / failed / unsupported */
  status: string;
  /** 探测来源：fresh（刚探）/ cache（缓存命中）/ 空串（失败或不支持） */
  source: string;
  /** 探测完成时间（ISO 8601 UTC）。失败或不支持时为空串 */
  probedAt: string;
  /** 失败原因。成功时为空串 */
  error: string;
  /** 工具数 */
  toolCount: number;
  /** 工具定义合计的估算 token 数 */
  probedTokens: number;
  /** 每个工具的明细 */
  tools: PromptMcpTool[];
}
