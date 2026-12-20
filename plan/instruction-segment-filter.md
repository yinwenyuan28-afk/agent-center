---
status: done
created: "2026-12-18"
updated: "2026-12-20"
---

# AGENTS.md 按 § 段过滤分发 **（7/7 done）**

给母版 `~/.agents/AGENTS.md` 的每个 `§` 段标明可见的 agent，sync 时按目标 agent 过滤后合成，和 skill 的 `agents`/`exclude` 黑白名单同一套思路。

## 背景与问题

- skill 的分发已有黑白名单：`~/.agents/agentcenter.toml` 的 `[[skills.mappings]]` 用 `agents=[...]`（白名单）、`exclude=[...]`（黑名单）、`disabled=true` 控制每个 skill 给谁（`SkillMappingConfig`，三者互斥）。
- 指令文件目前只有「整份」粒度：`doc.rs` 的三层文件是「通用母版 + `AGENTS.d/<agent>.md` 专用片段（整份追加）→ `composed/<agent>.md`」，没有专用片段的 agent 直接硬链接母版全文。母版 14 个 § 段对所有 agent 全量可见，个别 agent 专属的规则只能整段追加或忍受污染其余 agent。
- codex 是现成的例子：`AGENTS.d/codex.md` 的 DeepSeek MCP 段是 codex 专属，现在靠手工维护一份片段文件实现，机制上是「整份片段追加」，不是段级过滤。

## 目标与验收

1. 母版每个 § 段可单独标注 `agents=`（白名单）或 `exclude=`（黑名单），不标注 = 全体可见。
2. `sync` 时按目标 agent 过滤母版生成 `composed/<agent>.md`（标签从产物中剥离，agent 读到的是干净正文），再硬链接到该 agent 的指令文件；不需要过滤的 agent 行为与现在完全一致（直接硬链接母版）。
3. `agents` 与 `exclude` 同时出现、未知 agent 名、未知标签键、id 重复时，整次 sync 中止并报明出错段，不写任何文件（沿用「先算后写」纪律）。
4. 迁移等价：现有 14 段只补 `id=` 不加限制（行为不变）；codex 专属段并入母版并标 `agents=codex` 后，codex 的最终内容与迁移前 `composed/codex.md` 一致（允许段分隔空行差异，逐字比对确认）。
5. CLI 能看到每个 agent 实际包含/排除了哪些段（按 id）。

## 范围

- agentcenter 后端：`src-tauri/src/doc.rs`（解析、过滤、合成判定）、`types.rs`（`AgentDoc` 段计数）、`cli_run.rs`（显示）。
- 前端：`AgentDoc` 类型同步（契约检查脚本覆盖），界面是否展示段计数见任务 T3。
- 数据迁移：`~/.agents/AGENTS.md`（补 id、并入 codex 段）、`~/.agents/AGENTS.d/codex.md`（并入后删除，先备份）。
- 文档：本计划、`agent-config-management-reference.md` 相关节、`agentcenter-config` skill 的「改 AGENTS.md 母版」节。

## 不做的事

- 不管 ZCode 内部的子代理类型（主会话 / Explore / general-purpose）：ZCode 把 `~/.zcode/AGENTS.md` 全文注入子代理，硬链接路线管不到这一层，那层需要子代理定义文件另做，本次排除，只在「风险/待确认」记为后续项。
- 不做 GUI 编辑界面（段标签的增删改直接改母版文本）。
- 不改链接引擎 `link.rs`、`compose_one` 的原地写约束、备份策略。

## 设计原则

- 与 skill 黑白名单同构：`agents`/`exclude` 互斥，无记录 = 通用。`SkillMappingConfig` 已有先例（白名单、黑名单、停用互斥），段标签照此办，不自创第二套语义。
- 标签写在母版 § 行上：母版是唯一数据源，打开文件即知每段给谁；不进 `agentcenter.toml` 另开段落表（段落增删时对表错位）。
- 默认兼容：无标签母版（现有文件）按现状运行，升级工具不改动任何已有映射与链接形态——沿用 2026-11-18 三层文件设计「只有真的需要区别对待才多一层合成」的原则。
- 合成产物必须 `fs::write` 原地写（硬链接同 inode），禁止临时文件 + rename。见 `doc.rs` 模块注释。

## 已确认决策

| 决策 | 来源与确认时间 | 选择 | 理由与后果 | 被否选项 |
|---|---|---|---|---|
| 控制对象层级 | 用户 2026-12-18 回复「同意」（对主代理提议） | 只按工具宿主（zcode/codex/claude/pi/cursor/gemini/opencode/dsh…）过滤；ZCode 子代理类型层本次不做 | 硬链接合成管得到宿主层；子代理层需要另一套机制，混进来会让本次范围失控 | 宿主层 + 子代理层一起做 |
| 标签位置 | 同上 | 写在母版 § 行上，不进 `agentcenter.toml` | 所见即所得，母版自包含；代价是母版文件带受众标注，阅读时多一行信息 | toml 另开段落表按编号对表 |
| 落地方式 | 同上 | 改 agentcenter 程序本身（解析 § 在 sync 时过滤） | 一劳永逸；现有 `compose_all` 已在 GUI/CLI 两条 sync 路径上调用（`commands.rs:50`、`cli_run.rs:162`），接入点现成 | 在 `~/.agents` 仓写合成脚本、sync 前手工跑 |

实施授权：方向已确认；本计划落盘后、动代码与母版数据前还需用户看过计划再确认（按 plan-execute 流程，draft → 用户确认 → approved → executing）。

### agent 实现裁决

| 事项 | 选择与理由 | 依据 |
|---|---|---|
| 语法 | 分隔行格式：`§` 后可跟 `id=<slug>`、`agents=<逗号列表>`、`exclude=<逗号列表>`，键之间空格分隔；`agents` 与 `exclude` 不可同现（与 skill 三者互斥一致）；未知键报错 | `config.rs` `SkillMappingConfig` 注释「显式记录必须且只能指定一种限制」 |
| id | 语法上可选，母版现有的 14 段全部补上（`id=fs-clean`、`id=restate-idea` 等短 slug），供报错定位与 CLI 显示；id 重复报错 | 没有稳定名字时段数报告只能报序号，段落增删后序号漂移 |
| 第一段 | 母版改写后以 `§` 行打头，第一段（标题+文件系统段）用该行标注；解析器同时兼容存量无打头 § 的文件（首段视为无标签） | 现文件是「正文在前、§ 在段间」格式，第一段没有前置分隔行，不改格式就永远标不了第一段 |
| 标题段约定 | 第一段含 `# 全局工作方法` 标题，约定不加 `agents`/`exclude` 限制。代码不强制，文档写明 | 标题段被过滤会让产物没有标题，属明显误操作；做成约定而非代码规则可省一层校验 |
| 产物形态 | 过滤后的段用裸 `§` 行拼接，标签全部剥离；第一段内容原样保留；与 `AGENTS.d` 专用片段的拼接仍走现有 `join_parts` | agent 读到的文件不应带工具内部标注 |
| 需要合成的判定 | agent 满足「有专用片段」或「母版存在对它不可见的段」任一 → `effective_source` 指向 `composed/<agent>.md`；两者都不满足 → 与现在一致（`none`，清掉过期合成产物） | 沿用三层文件「没有区别对待就直接链接母版」的零迁移原则 |
| 校验时机 | 解析+过滤在「先算」阶段完成，任一 agent 算错整次中止、不写盘 | agent-config-management-reference.md「先算后写」纪律 |
| 初始标签范围 | 除并入的 codex 专属段（`agents=codex`）外，其余 14 段本次不加任何限制；之后逐段收紧由用户随时改母版 | 先等价迁移、再收紧，避免迁移和收紧两个变化混在一起无法验证 |

目标语法示例（母版中的样子）：

```
§ id=fs-clean
文件系统保持干净：……
§ id=git-commit
git 提交默认精确范围……
§ id=deepseek-mcp-codex agents=codex
Use DeepSeek MCP instead of the system's subagents……
§ id=frontend-skills exclude=cursor
做前端时按当前页面和任务选择 skill……
```

注意：`§` 行是段的开头（标注跟随其后的段落），与现文件「§ 在两段之间」的写法一致，只是把原来光秃秃的 `§` 换成带可选键的 `§ ...`。

## 方案设计

### 解析（纯函数，可单测）

`doc.rs` 新增段落解析：

- `struct Segment { id: Option<String>, agents: Option<Vec<String>>, exclude: Option<Vec<String>>, body: String }`
- `parse_segments(content: &str) -> Result<Vec<Segment>, String>`：逐行扫描，行首 trim 后以 `§` 开头的是分隔行，其余归入当前段正文。文件开头无分隔行时，开头的正文成段 0（无标注）。
- 分隔行键解析：空格切分 `key=value`，键只认 `id`/`agents`/`exclude`；`agents`、`exclude` 同现 → Err；id 重复 → Err；值为空 → Err。
- agent 名校验：对 `crate::agents::find()` 校验，认不出来 → Err 并指出段 id（没有 id 时用段内首行摘要）。校验在解析时还是过滤时做，取「解析时统一做」，这样任何入口读母版都能提前发现错写。

### 过滤

- `segment_visible(seg, agent) -> bool`：`agents` 有值 → 列表包含 agent；`exclude` 有值 → 列表不包含；都没有 → true。
- `filter_for_agent(content, agent) -> Result<String, String>`：`parse_segments` 后保留可见段，用裸 `§` 行拼接；段本身一行不改（正文原样，只剥分隔行上的标签键）。

### 合成接入（`doc.rs` 既有路径改造）

- `effective_source(agent)`：从「有专用片段 → composed」扩展为「有专用片段，或母版存在对该 agent 不可见的段 → composed」。判断「存在不可见段」需要读母版解析一次；母版不存在或解析失败时回退现状行为（解析失败的报错留给 compose 阶段整次中止，`effective_source` 只做路径选择不报错）。
- `compose_one(agent, apply)`：
  - 无专用片段且无需要过滤的段 → 现状：清理过期 composed，返回 `none`。
  - 否则：通用部分从「母版全文」换成 `filter_for_agent(母版内容, agent)`，与专用片段仍走 `join_parts`；内容比对幂等（一致跳过、连 mtime 不动）、原地 `fs::write` 不变。
  - 母版不存在但有专用片段 → 现状语义不变（只合成专用片段）。
- `compose_all` 的调用点不变（`commands.rs`、`cli_run.rs` 的 sync 与 doc 命令已在调用），但过滤后「需要合成」的 agent 变多，原先被 `action == "none"` 滤掉的报告行会增加，属预期行为，CLI 显示随之更新（T2）。
- `list_agent_docs()`：`merged` 改用过滤后的内容算 stale 与字节数；`AgentDoc` 增加段计数字段供显示（见下）。

### 类型与显示

- `types.rs` 的 `AgentDoc` 增加 `segments_total: u32`、`segments_included: u32` 两个字段（camelCase 序列化不变），前端 `ipc.ts` 的对应类型同步加字段，通过 `scripts/check-contract.mjs` 校验。
- CLI 的 doc/status 显示：每行 agent 后附「14 段含 13、排除 id=deepseek-mcp-codex」之类汇总；具体排除了哪几段靠 id 列出。

### 数据迁移（代码完成后单独一步）

1. 先备份实况：复制当前 `~/.agents/AGENTS.md`、`~/.agents/composed/codex.md`、`~/.agents/AGENTS.d/codex.md` 到 `~/.agents/backup/<时间戳>/`（走现有备份工具的目录约定）。
2. 改写母版：14 段补 `id=`，文件以 `§ id=fs-clean` 打头；`AGENTS.d/codex.md` 全文作为新段并入末尾，标 `§ id=deepseek-mcp-codex agents=codex`。改写走 `agentcenter doc write`（只改母版这一份）。
3. 删除 `AGENTS.d/codex.md`：走现有 `specific_write` 清空语义（先备份再删片段，并清掉其 composed 产物，避免链接继续指向旧快照）。
4. 跑 `sync`：codex 因段过滤生成新 composed（路径不变，仍是 `composed/codex.md`），其余 agent 内容不变、链接形态不变。
5. 比对：新 `composed/codex.md` 与备份的旧版逐字比对（允许 `join_parts` 的空行差异先核对再放行）；`status` 全部 `ok`；连续跑两次 `sync` 第二次零改动（幂等）。

## 流程

### 主路径

```
改母版（加标签）→ agentcenter sync
  → compose_all：逐 agent 解析母版 § 段、过滤、与专用片段拼接
  → 内容没变则跳过；变了原地写 composed/<agent>.md
  → link sync：composed 硬链接到该 agent 的指令文件
  → agent 下次启动读到过滤后的版本
```

### 意外与边界

| 场景 | 系统行为 | 数据/状态处理 | 验证方式 |
|---|---|---|---|
| 标签里写错 agent 名（如 `agents=code`） | 整次 sync 中止、报错指出段 id，不写任何文件 | 磁盘状态不变 | 单元测试 + 手工改错一次实跑确认 |
| `agents` 与 `exclude` 同现、id 重复、未知键 | 同上中止 | 不变 | 单元测试覆盖 |
| 存量母版（无任何标签、无打头 §） | 行为与升级前完全一致（无一 agent 需要合成） | 不变 | 未打标签的测试母版跑 sync 后无 composed 产生 |
| agent 的段被全排除 | 产物只剩标题段；不禁止（第一段约定不加限制） | composed 正常生成 | 单元测试 |
| 专用片段与段过滤同时存在 | 先过滤母版，再 `join_parts` 拼专用片段 | 片段内容不受段标签影响 | 单元测试 |
| `status` 在 sync 前查看 | source 已指向 composed 但文件尚不存在 → 显示待生成/缺失，sync 后恢复 ok | 只读，不写 | 手工核对显示文案不误报为链接损坏 |
| 母版被外部工具改坏（§ 行写成正文里的 §） | § 判定以行首 trim 后 `§` 开头为准；正文行内的 § 不受影响 | — | 单元测试含行内 § 的正文段 |

## 风险/待确认

| 类型 | 事项及影响 | 应对/推荐方案 | 决策或解除条件 |
|---|---|---|---|
| 待确认 | ZCode 子代理类型层（主会话/Explore/general-purpose 看到不同 § 子集）本次不做。若用户本来想要的是这层，方向需要调整 | 本计划按宿主层做；子代理层后续单独评估（可能靠 `.zcode/agents/*.md` 定义文件分发段落副本） | 用户确认本计划时一并确认这条排除 |
| 风险 | sync 时 ZCode 等 agent 正在运行会把内存状态写回磁盘覆盖刚写的配置（agentcenter-config skill 的既有纪律） | 实跑迁移步骤前提醒用户退出相关 agent，或至少接受「下次启动 ZCode 后重跑一次 sync 确认」 | 执行 T5 时确认 |
| 风险 | 母版是 `~/.agents` git 仓文件，改写后未提交会随其他提交混走 | T5 后按主题单独提交母版与片段删除（`agentcenter git commit --paths ...`） | 结项时检查 |
| 风险 | `effective_source` 改判定后，未先 compose 直接看 `status` 可能把新 composed 误报为缺失/损坏 | T2 同步检查 status 文案与健康判定对「应存在但未生成」的处理 | T4 验证覆盖 |

## 前置任务与外部依赖

| 前置项 | 影响任务 | 完成条件/证据 | 当前状态 | 责任人/恢复条件 |
|---|---|---|---|---|
| Rust 工具链可用 | T4 | `cargo check` 能跑 | 已满足（2026-11-09 已装 stable-msvc，release exe 今日构建过） | — |
| 实跑 sync 前退出运行中的 agent | T5 | 用户确认已退出或接受重跑 | 执行时 ZCode（本会话）与 Codex 在运行；两者指令已在启动时读入，同步后逐字核对无误，按实测结果放行 | 用户 |

## 任务分解

| 编号 | 任务与验收 | 涉及文件 | 状态 | 依赖/备注 |
|---|---|---|---|---|
| T1 | 段落解析与过滤纯函数 + 单元测试：覆盖无标签兼容、agents/exclude 互斥、未知 agent/键报错、id 重复、行内 § 不误判、首段无打头 § | `src-tauri/src/doc.rs` | done | 验收：`cargo test` 新测试全过（17 个，后增至含 CRLF 与开头分隔行两条） |
| T2 | 接入合成链路：`effective_source`/`compose_one`/`list_agent_docs` 按过滤后内容工作；`AgentDoc` 加段计数；CLI 显示每 agent 含/排段 id | `doc.rs`、`types.rs`、`cli_run.rs` | done | 依赖 T1；验收：未打标签母版行为与现版一致（无新 composed），演练中已确认 |
| T3 | 前端类型同步 + 契约检查通过；界面展示段计数（可选，有余力再做页面改动） | 前端 `ipc.ts` 及对应页面 | done | 依赖 T2；验收：`scripts/check-contract.mjs` 过；另做了界面两点调整（见实施记录） |
| T4 | 编译与回归：`cargo check` 无警告、`cargo test` 全过、`npm run verify`（含 contract）过 | 全仓 | done | 依赖 T1–T3；`cargo test` 112 全过、`verify` 全过 |
| T5 | 数据迁移与实跑：备份 → 改写母版（14 段补 id + codex 段并入标 `agents=codex`）→ 删 `AGENTS.d/codex.md` → `sync` → codex 产物与旧版逐字比对、其余 agent 内容与链接形态不变、二次 sync 幂等 | `~/.agents/AGENTS.md`、`~/.agents/AGENTS.d/`、`~/.agents/composed/`（数据）；`doc write`/`sync` 命令 | done | 依赖 T4；代码片段实为两条（pwsh 与 DeepSeek MCP），拆成 `codex-pwsh` / `codex-deepseek-mcp` 两段并入 |
| T6 | 文档收尾：本计划状态更新、`agent-config-management-reference.md` 指令文件节补段过滤、`agentcenter-config` skill「改 AGENTS.md 母版」节补用法、母版仓按主题提交 | `plan/agent-config-management-reference.md`、skills-library 的 `agentcenter-config/SKILL.md`、`~/.agents` 仓 | done | 依赖 T5；另补了仓库 README 的「通用文档」一节 |
| T7 | 验收汇总：`agentcenter --json status` 全 ok、CLI/doc 显示与预期一致、记录证据到本计划结项 | — | done | 依赖 T5、T6；证据见下「验证计划与结果」 |

### 文件改动清单

| 文件 | 操作 | 职责与改动意图 |
|---|---|---|
| `src-tauri/src/doc.rs` | 修改 | 新增段落解析/过滤纯函数；`effective_source`、`compose_one`、`list_agent_docs` 接入过滤 |
| `src-tauri/src/types.rs` | 修改 | `AgentDoc` 增加 `segments_total`、`segments_included` |
| `src-tauri/src/cli_run.rs` | 修改 | doc/status 显示段计数与被排除段 id |
| 前端 `ipc.ts` 类型及页面（T3 确认后列明） | 修改 | 类型同步过契约检查；展示段计数 |
| `~/.agents/AGENTS.md` | 改写（数据） | 14 段补 `id=`、以 `§` 打头；codex 专属段并入标 `agents=codex`，其余段不加限制 |
| `~/.agents/AGENTS.d/codex.md` | 删除（先备份） | 内容已并入母版，专用片段使命结束 |
| `plan/agent-config-management-reference.md` | 修改 | 指令文件一节补段过滤说明 |
| skills-library `agentcenter-config/SKILL.md` | 修改 | 「改 AGENTS.md 母版」节补段标签用法 |
| `plan/instruction-segment-filter.md`（本计划） | 新增 | 记录方案、执行与验证证据 |

## 实现步骤

1. T1：`doc.rs` 里先写解析/过滤纯函数与单测，测试全过才进入下一步（纯函数不碰磁盘，风险最低）。
2. T2+T3：把纯函数接入合成链路与类型/CLI 显示，契约检查过关。
3. T4：全量编译与回归测试。
4. T5：先备份实况数据，再改写母版并删 codex 片段，实跑 sync 并逐项比对；比对不过就用备份回退母版与片段、删新 composed 重跑 sync 恢复原状。
5. T6+T7：更新文档、提交母版仓改动、汇总验收证据并结项。

## 验证计划与结果

| 验收项 | 方法/命令 | 通过标准 | 实际结果与证据 | 未执行原因/剩余事项 |
|---|---|---|---|---|
| 解析/过滤语义 | `cargo test`（doc.rs 新增单测） | 互斥、未知 agent/键、id 重复均报错且整次不写盘；无标签母版过滤结果 = 原文 | 通过：`doc::tests` 17 个全过；隔离演练脚本 34 项全过（写错标签、不写盘、加 `exclude=zcode` 等场景） | — |
| 未打标签兼容 | 用临时母版（无标签）跑 compose/list | 无 agent 生成 composed，链接仍指母版 | 通过：演练中未打标签母版同步零改动；拿掉全部标签后 11 个合成文件被清理、链接回到母版硬链接 | — |
| 编译与全仓回归 | `cargo check`、`cargo test`、`npm run verify` | 无错误无警告、契约一致 | 通过：`cargo test` 112 全过、`npm run verify` 全过（日志在 `C:\temp\agentcenter-20261220-segment-filter\`） | — |
| 迁移等价 | T5 后比对新旧 `composed/codex.md`；其余 agent 指令文件内容哈希不变 | codex 内容一致（空行差异先说明再放行）；其余零变化 | 通过（真实环境）：6 个 agent 与迁移前逐字相同（仅末尾多一个换行符）；codex 只少了两条规则前的一个空行；均为合成文件硬链接 | — |
| 幂等 | 连续两次 `sync` | 第二次 composed 与链接零改动 | 通过：第二次全部「已是最新，跳过」 | — |
| 状态健康 | `agentcenter --json status` | 全 agent `ok`（disabled 除外） | 通过：`status` 输出 0 项需要处理，退出码 0 | — |

## 观察项（按需）

无长期观察项。后续逐段收紧标签属日常改母版行为，不另立观察。

## 实施记录

- 2026-12-18：主代理勘察 agentcenter 现状后起草本计划（draft）。勘察依据：`doc.rs` 三层文件与合成逻辑、`config.rs` `SkillMappingConfig` 的 agents/exclude 互斥先例、`composed/codex.md` 与母版的实际内容、`agentcenter --json status/mappings` 实况输出。
- 2026-12-18：用户确认方向后按推荐方案（宿主层过滤、标签写母版 § 行、改 agentcenter 程序）起草本计划，登记看板，待用户看过计划再确认实施。
- 2026-12-20：用户下达「实现此份计划」并追加两点界面调整（侧边栏可收起、指令文档编辑区字号加大字重加粗）。主代理复核源码后修正计划的一处判定：迁移后 codex 能看到全部段又无专用片段，按原判定会被链接到带标签的母版原文，改为「过滤后内容与母版不同（含要剥的标签）就需要合成」；同时把「合成出错整次中止」落实到 `compose_all` 两步走与 GUI/CLI 两条 sync 路径。
- 2026-12-20：实现完成（T1–T4）：`doc.rs` 新增 `Master`/`Segment`/解析/过滤与 17 个单测；`types.rs` 的 `AgentDoc` 加 `segments_total`/`segments_included`/`segments_excluded`/`segment_error`；`cli.rs`/`cli_run.rs` 显示段计数与被排除段名、标签错误整次中止；`commands.rs` 同步中止与单独修复/恢复补合成；`config.rs` 的 `resolved_mappings` 复用同一次解析；`link.rs` 的 `inspect` 把「合成文件未生成」报为待同步；`prompt_usage.rs` 按各 agent 实际读到的内容估占用。前端 `types.ts`/`mock.ts` 同步字段，`Mappings.svelte` 显示段信息与标签错误、保存被拒时留在编辑态。
- 2026-12-20：两点界面调整一并实现并实测：侧边栏收起为 52px 图标栏（状态存 localStorage，收起时点条目先展开）；指令文档查看/编辑区 12px 常规改为 14px 半粗、高度 320→360。顺带修了同页一个旧毛病：编辑通用母版时「有未保存改动」恒显示（草稿误与专用片段空内容比对）。
- 2026-12-20：隔离演练（`AGENTCENTER_HOME` 指向临时家目录）34 项检查全过：未打标签零改动、标签写错拒绝保存/整次中止不写盘、加 `exclude=zcode` 只影响 zcode、拿掉标签恢复原形态。演练中发现迁移的两个细节并已处理：codex 片段含 pwsh 与 DeepSeek MCP 两条，按 `§` 拆成两段并入；产物开头不留光秃秃的 `§`（第一段保持原样）。
- 2026-12-20：真实迁移（T5）：备份真实母版/片段/旧合成到 `~/.agents/backup/pre-migration/`（哈希核对一致），`doc write` 新母版（16 段）、`doc specific codex --clear`、`sync`。逐字核对通过：其余 6 个 agent 内容仅末尾多一个换行符，codex 仅少一个空行；二次 `sync` 幂等，`status` 0 项需要处理。文档同步更新 README、`agent-config-management-reference.md` 与 `agentcenter-config` skill。

## 完成结论（收尾填写）

已完成。母版 16 段（14 段只补 `id`、codex 两段标 `agents=codex`），其余 agent 读到的内容与迁移前等价，二次同步零改动。后续逐段收紧标签直接改母版 § 行再 `sync` 即可；ZCode 子代理类型层仍是范围外事项，需要时另立计划。
