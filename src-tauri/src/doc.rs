//! 母版 AGENTS.md 的读取、创建与写入，以及「通用 + 每个 agent 专用」的合成。
//!
//! 单独成一个模块，因为它是整个工具唯一一份"内容本体"：
//! 链接引擎只负责把它映射出去，这里负责它的内容本身。
//!
//! # 三层文件
//!
//! ```text
//! ~/.agents/AGENTS.md              通用片段，所有 agent 都读
//! ~/.agents/AGENTS.d/<agent>.md    某个 agent 的专用片段。存在才算数
//! ~/.agents/composed/<agent>.md    两者合成的产物，派生物
//! ```
//!
//! 有专用片段的 agent，链接指向 `composed/<agent>.md`；没有的，仍直接链接
//! 通用片段 —— 这样升级本工具不会改动任何一个已有映射，编辑通用文档也立刻
//! 对所有 agent 生效。只有真的需要区别对待的 agent 才多一层合成。
//!
//! # § 段标签
//!
//! 母版用 `§` 行分段，分隔行上可以写标签，决定这一段给哪些 agent 看：
//!
//! ```text
//! § id=fs-clean
//! 文件系统保持干净：……
//! § id=deepseek-mcp-codex agents=codex
//! Use DeepSeek MCP instead of the system's subagents……
//! § id=frontend-skills exclude=cursor
//! 做前端时……
//! ```
//!
//! - `id=`：段的名字，报错和 `doc list` 用它指段
//! - `agents=a,b`：白名单，只有名单里的 agent 看得到
//! - `exclude=a,b`：黑名单，名单里的 agent 看不到
//!
//! 都不写就是全体可见；`agents` 和 `exclude` 不能同时写，和 skill 的使用范围
//! 是同一条规则。标签只留在母版里，合成产物上一律剥掉，agent 读到的还是
//! 干净的 `§`；产物开头也不留分隔行，第一段读起来和加标签之前一样。
//!
//! 母版里只要出现过标签，所有 agent 都改读合成产物（哪怕某段对谁都可见，
//! 也得有人把标签剥掉）；一个标签都没有的母版仍按上面「三层文件」的
//! 老规矩走。标签写错时整次 sync 中止、不写任何文件。
//!
//! # 三条安全约定
//!
//! 1. 读取时文件不存在不算错误，返回 exists=false 让界面引导创建
//! 2. `create` 只在文件不存在时写，避免覆盖已有内容
//! 3. `write` 直接覆盖，但调用方（界面）必须先让用户看到原内容
//!
//! # 为什么合成必须原地写
//!
//! [`crate::link::create_link`] 对文件按 symlink → hardlink → copy 降级。
//! Windows 上没开开发者模式时多半落到**硬链接**，此时合成文件与 agent 的
//! 指令文件是同一个 inode。
//!
//! 若合成时用「写临时文件再 rename」这种原子写法，rename 会产生新 inode，
//! 而 agent 那边的硬链接仍指向旧 inode —— 内容改了，agent 永远读到旧的。
//! 所以 [`compose_one`] 必须 `fs::write` 原地截断重写。
//!
//! 代价是崩溃时可能留下半截文件。这个取舍成立：合成文件可以随时重建，
//! 真正的用户内容（片段）走备份保护。

use crate::config::{contract_tilde, Config};
use crate::types::{AgentDoc, DocSegment, RunResult, SegmentEdit};
use serde::Serialize;
use std::path::PathBuf;

/// 母版文件的读取结果。
#[derive(Debug, Clone, Serialize)]
pub struct DocContent {
    /// 文件是否存在
    pub exists: bool,
    /// 文件内容。不存在时为空串
    pub content: String,
}

/// 一次合成动作的结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposeOutcome {
    /// 哪个 agent
    pub agent: String,
    /// 做了什么：`none` / `uptodate` / `created` / `updated` / `removed` / `skipped` / `error`
    pub action: String,
    /// 合成文件路径（`~` 形式）。不需要合成时为空；出错时指向出错的那个文件
    pub path: Option<String>,
    /// 人话说明
    pub message: String,
}

/// 母版文件的实际路径，从配置里取（默认 `~/.agents/AGENTS.md`）。
///
/// 回退路径走 `store::home_dir()`，跟随 `AGENTCENTER_HOME`。
pub fn doc_path() -> std::path::PathBuf {
    Config::load()
        .map(|c| c.source_path())
        .unwrap_or_else(|_| default_doc_path())
}

/// 默认母版路径。配置读不出来时用它。
fn default_doc_path() -> PathBuf {
    crate::providers::store::home_dir()
        .join(".agents")
        .join("AGENTS.md")
}

/// 片段与合成产物所在的根目录：`~/.agents`。
///
/// 不用 `doc_path()` 的父目录 —— 用户可以把通用母版改到别的地方
/// （`[source] instructions`），但片段目录始终跟着 `~/.agents`，
/// 否则改一个配置项就会让所有专用片段"消失"。
fn agents_dir() -> PathBuf {
    crate::providers::store::home_dir().join(".agents")
}

/// 某个 agent 的专用片段路径：`~/.agents/AGENTS.d/<agent>.md`。
pub fn specific_path(agent: &str) -> PathBuf {
    agents_dir()
        .join("AGENTS.d")
        .join(format!("{agent}.md"))
}

/// 某个 agent 的合成产物路径：`~/.agents/composed/<agent>.md`。
pub fn composed_path(agent: &str) -> PathBuf {
    agents_dir().join("composed").join(format!("{agent}.md"))
}

/// 这个 agent 有没有专用片段。
pub fn has_specific(agent: &str) -> bool {
    specific_path(agent).is_file()
}

/// 某个 agent 实际要读的源文件。
///
/// 需要合成（见 [`needs_composed`]）→ 合成产物；否则 → 通用母版。
///
/// 返回路径不代表文件一定存在：合成产物要跑过 [`compose_one`] 才有。
/// 调用方拿到它交给 `link::sync_one`，而 sync 自己会处理"源文件不存在"。
pub fn effective_source(agent: &str) -> PathBuf {
    source_for(&Master::load(), agent)
}

/// [`effective_source`] 的内部实现：母版由调用方读好传进来。
///
/// `resolved_mappings` 要给每个 agent 各算一次源文件，抽出来让它一轮只
/// 读一次母版，不必每个 agent 重新读盘解析。
pub fn source_for(master: &Master, agent: &str) -> PathBuf {
    if needs_composed(master, agent) {
        composed_path(agent)
    } else {
        doc_path()
    }
}

/// 这个 agent 需不需要合成产物。
///
/// 两种情况需要：有专用片段；或者母版对它不能原文照用 —— 有段被排除，
/// 或者分隔行上带了要剥掉的标签。都不满足就和加标签之前一样，
/// 直接链接母版，不多一层文件。
///
/// 母版标签写错时按「不需要」算：这时合成那一轮会整次报错中止，
/// 轮不到建链接，这里只要给只读的界面一个不出错的路径。
pub fn needs_composed(master: &Master, agent: &str) -> bool {
    has_specific(agent) || matches!(master.common_for(agent), Common::Filtered(_))
}

/// 读取母版内容。
pub fn read() -> anyhow::Result<DocContent> {
    read_at(&doc_path())
}

/// 读取某个 agent 的专用片段。没有片段时返回 exists=false。
pub fn specific_read(agent: &str) -> anyhow::Result<DocContent> {
    read_at(&specific_path(agent))
}

/// 从指定路径读内容。不存在不算错误。
fn read_at(path: &std::path::Path) -> anyhow::Result<DocContent> {
    if !path.exists() {
        return Ok(DocContent {
            exists: false,
            content: String::new(),
        });
    }
    let content = std::fs::read_to_string(path)?;
    Ok(DocContent {
        exists: true,
        content,
    })
}

/// 覆盖写入母版。父目录不存在时自动创建。
///
/// 写之前先验一遍 § 标签（语法 + agent 名）。写错标签的母版会让整次 sync
/// 中止，那就不如别让它上盘：界面上保存失败时草稿还在输入框里，
/// 改一行再存就行。
pub fn write(content: &str) -> RunResult {
    if let Some(msg) = check_master(content) {
        return RunResult::failure(1, format!("未保存，母版 § 标签有错。{msg}"));
    }
    write_at(&doc_path(), content, "已保存")
}

/// 写入某个 agent 的专用片段。
///
/// 内容 trim 后为空 = 取消这个 agent 的专用内容：删掉片段文件，
/// 并顺手清理它的合成产物，让链接下次 sync 时收回指向通用母版。
pub fn specific_write(agent: &str, content: &str) -> RunResult {
    // 校验 agent 是我们的注册表里认识的那些。认不出来就说明调用方传错了，
    // 写下去只会留下一个永远不会被读到的孤儿文件。
    if crate::agents::find(agent).is_none() {
        return RunResult::failure(1, format!("不认识的 agent：{agent}"));
    }

    let path = specific_path(agent);

    if content.trim().is_empty() {
        if !path.exists() {
            return RunResult::success(format!("{agent} 本来就没有专用片段"));
        }
        // 先备份再删。用户可能只是想临时清空，内容还得能找回来
        let backup_note = backup_before_remove(&path);
        if let Err(e) = std::fs::remove_file(&path) {
            return RunResult::failure(1, format!("删除片段失败：{e}"));
        }
        // 合成产物是派生物，跟着清掉，否则链接会继续指向它
        let composed = composed_path(agent);
        if composed.exists() {
            let _ = std::fs::remove_file(&composed);
        }
        return RunResult::success(format!(
            "已取消 {agent} 的专用片段{backup_note}；下次同步会改回只读通用部分（母版里它看得到的段）"
        ));
    }

    // 覆盖前备份旧版。第一次写入时文件不存在，跳过备份
    let backup_note = if path.exists() {
        backup_before_remove(&path)
    } else {
        String::new()
    };

    match write_at(&path, content, "已保存专用片段") {
        r if r.ok => {
            let mut r = r;
            if !backup_note.is_empty() {
                r.output.push_str(&backup_note);
            }
            r
        }
        r => r,
    }
}

/// 把一个文件复制进 `~/.agents/backup/<时间戳>/`，返回说明文字。
///
/// 复制而不是移动：调用方随后可能还要读它（比如拿它和旧内容比对）。
fn backup_before_remove(path: &std::path::Path) -> String {
    let Ok(bak) = crate::link::backup_file_copy(path) else {
        // 备份失败不该阻止主流程 —— 用户要的是"保存"或"删除"，
        // 备份只是保险。失败时明确说出来，别假装成功了。
        return "（旧版备份失败）".to_string();
    };
    format!("；旧版已备份到 {}", bak.display())
}

/// 往指定路径写内容，父目录自动创建。
fn write_at(path: &std::path::Path, content: &str, verb: &str) -> RunResult {
    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return RunResult::failure(1, format!("创建目录失败：{e}"));
        }
    }
    match std::fs::write(path, content) {
        Ok(()) => RunResult::success(format!(
            "{verb} {}（{} 字节）",
            contract_tilde(path),
            content.len()
        )),
        Err(e) => RunResult::failure(1, format!("写入失败：{e}")),
    }
}

/// 创建母版文件。已存在时拒绝，把判断留给用户而不是直接覆盖。
pub fn create(content: &str) -> RunResult {
    let path = doc_path();
    if path.exists() {
        return RunResult::failure(
            1,
            format!(
                "{} 已存在，未覆盖。要修改请用编辑功能",
                contract_tilde(&path)
            ),
        );
    }
    write(content)
}

// ---- § 段：解析与过滤 ----
//
// 这一段全是纯函数：只看传进来的文本，不读盘、不查配置。
// 真实流程里读盘的入口统一走下面的 [`Master`]。

/// 母版里的一个 § 段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// 段 id（分隔行上的 `id=`）。没写就是 None
    pub id: Option<String>,
    /// 白名单（`agents=`）。None 表示没写这一项
    pub agents: Option<Vec<String>>,
    /// 黑名单（`exclude=`）。None 表示没写这一项
    pub exclude: Option<Vec<String>>,
    /// 分隔行剥掉标签后的样子：`§` 加它原来的换行符。
    /// 文件开头没有分隔行时为空串
    pub separator: String,
    /// 段正文：分隔行之后到下一个分隔行之前的全部行，换行符原样保留
    pub body: String,
    /// 分隔行（首段是它的第一行）在文件里的行号，从 1 开始，报错时指位用
    pub line: usize,
}

impl Segment {
    /// 给人看的段名：写了 `id` 就用 id，没写就用起始行号。
    pub fn display_name(&self) -> String {
        match &self.id {
            Some(id) => format!("id={id}"),
            None => format!("第 {} 行起的段", self.line),
        }
    }

    /// 分隔行上有没有写任何标签。
    fn tagged(&self) -> bool {
        self.id.is_some() || self.agents.is_some() || self.exclude.is_some()
    }
}

/// 这个 agent 能不能看到这一段。
///
/// 规则和 skill 的使用范围一致：写了 `agents` 就只有名单里的看得到，
/// 写了 `exclude` 就名单里的看不到，都没写 = 大家都看得到。
pub fn segment_visible(seg: &Segment, agent: &str) -> bool {
    if let Some(list) = &seg.agents {
        return list.iter().any(|a| a == agent);
    }
    if let Some(list) = &seg.exclude {
        return !list.iter().any(|a| a == agent);
    }
    true
}

/// 分隔行上的三个标签，解析后的样子。没写的键是 None。
struct TagLine {
    id: Option<String>,
    agents: Option<Vec<String>>,
    exclude: Option<Vec<String>>,
}

/// 解析分隔行上 `§` 后面那串标签。
///
/// 长这样：`§ id=fs-clean agents=zcode,pi`。`§` 之后按空白切成若干
/// `key=value`，键只认 `id` / `agents` / `exclude`。
///
/// 只管语法：键名、空值、同一个键写两次、黑白名单同时写。agent 名对不对
/// 要查注册表和用户配置，留给 [`check_agent_names`]。
///
/// 参数 `rest` 是 `§` 之后、换行符之前的文本；`line` 是行号，报错时指位用。
fn parse_tags(rest: &str, line: usize) -> Result<TagLine, String> {
    let mut tags = TagLine {
        id: None,
        agents: None,
        exclude: None,
    };

    for token in rest.split_whitespace() {
        let Some((key, value)) = token.split_once('=') else {
            return Err(format!(
                "第 {line} 行：`{token}` 应写成 key=value（可用键：id / agents / exclude）"
            ));
        };
        let value = value.trim();
        if value.is_empty() {
            return Err(format!("第 {line} 行：`{key}=` 后面是空的"));
        }

        match key {
            "id" => {
                if tags.id.replace(value.to_string()).is_some() {
                    return Err(format!("第 {line} 行：`id` 写了两次"));
                }
            }
            "agents" | "exclude" => {
                // 名单用逗号分开。同一个名字写两遍不算错，留一个就行；
                // 空项（多打了逗号）算错，否则 `a,,b` 会被悄悄当成 `a,b`
                let mut list: Vec<String> = Vec::new();
                for name in value.split(',') {
                    let name = name.trim();
                    if name.is_empty() {
                        return Err(format!(
                            "第 {line} 行：`{key}=` 的名单里有空项，多半是多打了一个逗号"
                        ));
                    }
                    if !list.iter().any(|x| x == name) {
                        list.push(name.to_string());
                    }
                }
                let slot = if key == "agents" {
                    &mut tags.agents
                } else {
                    &mut tags.exclude
                };
                if slot.replace(list).is_some() {
                    return Err(format!("第 {line} 行：`{key}` 写了两次"));
                }
            }
            _ => {
                return Err(format!(
                    "第 {line} 行：不认识的标签键 `{key}`（可用键：id / agents / exclude）"
                ));
            }
        }
    }

    if tags.agents.is_some() && tags.exclude.is_some() {
        return Err(format!(
            "第 {line} 行：`agents` 和 `exclude` 不能同时写，只选一种限制"
        ));
    }

    Ok(tags)
}

/// 把母版内容切成 § 段。只看语法，不查 agent 名。
///
/// 判定规则：一行去掉行首空白后以 `§` 开头，就是分隔行、也是下一段的开头；
/// 其余行都归当前段。文件开头没有分隔行时，开头的内容算第一段（没有标签）——
/// 存量母版就是这种「正文在前、§ 在段间」的写法，得兼容。
///
/// 所以正文里不要让某一行以 `§` 开头，否则会被当成分隔行。
///
/// 参数 `content` 是母版全文。返回按文件顺序排好的段；每个标签错误都带行号。
pub fn parse_segments(content: &str) -> Result<Vec<Segment>, String> {
    // 文件开头的 BOM 不算内容。不剥掉的话「BOM + §」这一行认不出来
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);

    let mut segments: Vec<Segment> = Vec::new();
    // 见过的 id → 它所在的行号，查重复用
    let mut seen_ids: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    for (idx, line) in content.split_inclusive('\n').enumerate() {
        let line_no = idx + 1;
        let (text, eol) = split_line(line);
        let rest = text.trim_start();

        if let Some(tags) = rest.strip_prefix('§') {
            let tags = parse_tags(tags, line_no)?;
            if let Some(id) = &tags.id {
                if let Some(prev) = seen_ids.get(id) {
                    return Err(format!(
                        "第 {line_no} 行：id `{id}` 和第 {prev} 行的段重复了"
                    ));
                }
                seen_ids.insert(id.clone(), line_no);
            }
            segments.push(Segment {
                id: tags.id,
                agents: tags.agents,
                exclude: tags.exclude,
                separator: format!("§{eol}"),
                body: String::new(),
                line: line_no,
            });
        } else {
            // 第一段前面没有分隔行：遇到第一行正文时才建它
            if segments.is_empty() {
                segments.push(Segment {
                    id: None,
                    agents: None,
                    exclude: None,
                    separator: String::new(),
                    body: String::new(),
                    line: line_no,
                });
            }
            segments.last_mut().expect("刚建过第一段").body.push_str(line);
        }
    }

    Ok(segments)
}

/// 把 `split_inclusive('\n')` 切出来的一行拆成「行内容」和「行尾」。
///
/// 行尾只可能是 `\n`、`\r\n` 或者空（文件最后一行没有换行符）。
/// 两者分开给，是为了让过滤后的产物能把行尾原样接回去：
/// 母版是 CRLF 就还是 CRLF，不因为过了我们一遍就被改成 LF。
fn split_line(line: &str) -> (&str, &str) {
    let text = line.trim_end_matches(['\r', '\n']);
    (text, &line[text.len()..])
}

/// 校验标签里的 agent 名是不是我们认识的。
///
/// 参数 `segments` 是切好的段；`known` 是认得的名字。名单由调用方传入，
/// 这样单元测试不用去读真实的配置文件。
fn check_agent_names(segments: &[Segment], known: &[String]) -> Result<(), String> {
    for seg in segments {
        // 黑白名单不能同时写，所以两个里最多有一个有值
        let Some(list) = seg.agents.as_ref().or(seg.exclude.as_ref()) else {
            continue;
        };
        for name in list {
            if !known.iter().any(|k| k == name) {
                return Err(format!(
                    "第 {} 行：不认识的 agent `{name}`（可用：{}）",
                    seg.line,
                    known.join(" / ")
                ));
            }
        }
    }
    Ok(())
}

/// 把某个 agent 看得见的段拼回一份文档。
///
/// 分隔行只留 `§`，标签全部剥掉；正文一个字符都不动。
/// 没有任何标签、所有段都可见时，拼出来的就是原文。
///
/// 产物开头不留分隔行：母版以 `§ id=…` 打头时，那一行前面没有任何内容，
/// 分不了任何东西，留在产物里只会让 agent 读到的文件第一行是个光秃秃的 `§`。
/// 去掉之后，第一段和加标签之前看到的完全一样。
fn render_visible(segments: &[Segment], agent: &str) -> String {
    let mut out = String::new();
    for seg in segments {
        if segment_visible(seg, agent) {
            out.push_str(&seg.separator);
            out.push_str(&seg.body);
        }
    }

    // 只在母版带了标签时才动：没有标签的母版要原样返回，一个字节都不差
    if segments.iter().any(Segment::tagged) {
        let after_lead = out
            .strip_prefix("§\r\n")
            .or_else(|| out.strip_prefix("§\n"));
        if let Some(rest) = after_lead {
            out = rest.to_string();
        }
    }
    out
}

/// 给一段母版文本和一个 agent 名，返回它该读的内容。纯函数，不读盘。
///
/// 只做语法检查、不查 agent 名，给单元测试和一次性核对用；
/// 真实流程走 [`Master::common_for`]。
///
/// 参数 `content` 是母版全文，`agent` 是 agent 标识。
/// 标签语法有错时返回带行号的说明。
pub fn filter_for_agent(content: &str, agent: &str) -> Result<String, String> {
    let segments = parse_segments(content)?;
    Ok(render_visible(&segments, agent))
}

/// 母版对一个 agent 来说的「通用部分」该怎么来。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Common {
    /// 直接用母版原文：母版里一个标签都没有
    Raw,
    /// 用这份过滤后的内容（段已按 agent 筛过，标签已剥掉）
    Filtered(String),
    /// 母版标签写错了。带着说明，这种情况下不得写任何文件
    Broken(String),
}

/// 一次读盘 + 解析后的母版。
///
/// 同一轮操作里要给每个 agent 各算一次「它读到什么」，母版只该读一次、
/// 解析一次，所以把结果装在这个结构里传下去。
#[derive(Debug, Clone)]
pub struct Master {
    /// 母版原文。文件不存在时是空串
    raw: String,
    /// 切好的段。解析失败时为空
    segments: Vec<Segment>,
    /// 解析或校验失败的说明，带行号。没错时为 None
    error: Option<String>,
}

impl Master {
    /// 读母版并解析。
    ///
    /// 读不出来、标签写错都不返回 Err，记在 [`Master::error`] 里 ——
    /// 调用方有只读的（界面显示现状），有要写盘的（合成），让它们各自决定怎么报。
    pub fn load() -> Master {
        let raw = match std::fs::read_to_string(doc_path()) {
            Ok(s) => s,
            // 母版还没建：不算错，专用片段可以单独合成
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                return Master {
                    raw: String::new(),
                    segments: Vec::new(),
                    error: Some(format!("读母版失败：{e}")),
                };
            }
        };
        Master::from_content(raw, &known_agents())
    }

    /// 从一段文本构造，不读盘。`known` 是认得的 agent 名单。
    fn from_content(raw: String, known: &[String]) -> Master {
        match parse_and_validate(&raw, known) {
            Ok(segments) => Master {
                raw,
                segments,
                error: None,
            },
            Err(e) => Master {
                raw,
                segments: Vec::new(),
                error: Some(e),
            },
        }
    }

    /// 母版原文。文件不存在时是空串。
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// 标签错误的说明。没错时为 None。
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// 切好的段。解析失败时为空。
    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// 母版里有没有任何一段带了标签。
    fn tagged(&self) -> bool {
        self.segments.iter().any(Segment::tagged)
    }

    /// 这个 agent 读到的「通用部分」该怎么来。
    pub fn common_for(&self, agent: &str) -> Common {
        if let Some(e) = &self.error {
            return Common::Broken(e.clone());
        }
        // 一个标签都没有：原文照用，和加这个功能之前完全一样。
        // 只要有标签，哪怕这段对谁都可见，也得走合成把标签剥掉
        if !self.tagged() {
            return Common::Raw;
        }
        Common::Filtered(render_visible(&self.segments, agent))
    }

    /// 这个 agent 看不到的段名（见 [`Segment::display_name`]），按文件顺序。
    pub fn excluded_for(&self, agent: &str) -> Vec<String> {
        self.segments
            .iter()
            .filter(|s| !segment_visible(s, agent))
            .map(Segment::display_name)
            .collect()
    }

    /// 这个 agent 看得到的段数。解析失败时为 0。
    pub fn included_count(&self, agent: &str) -> usize {
        self.segments
            .iter()
            .filter(|s| segment_visible(s, agent))
            .count()
    }
}

/// 标签里允许出现的 agent 名：注册表里的，加上用户在 `[[mappings]]` 里自己接的。
///
/// `resolved_mappings` 支持用户在配置里写注册表之外的 agent，标签里自然也
/// 该能写它们，否则同一个名字在配置里合法、在母版里报错，没法解释。
fn known_agents() -> Vec<String> {
    let mut known: Vec<String> = crate::agents::ids().into_iter().map(str::to_owned).collect();
    if let Ok(cfg) = Config::load() {
        for m in &cfg.mappings {
            if !known.contains(&m.agent) {
                known.push(m.agent.clone());
            }
        }
    }
    known
}

/// 解析并校验一段母版文本：先查标签语法，再查 agent 名。
///
/// 参数 `content` 是母版全文，`known` 是认得的 agent 名单。
/// 返回切好的段；任何一处不对都返回带行号的说明。
fn parse_and_validate(content: &str, known: &[String]) -> Result<Vec<Segment>, String> {
    parse_segments(content).and_then(|segs| check_agent_names(&segs, known).map(|_| segs))
}

/// 写母版之前过一遍标签：语法 + agent 名。有问题返回说明，没问题返回 None。
fn check_master(content: &str) -> Option<String> {
    parse_and_validate(content, &known_agents()).err()
}

// ---- 界面逐段编辑：列段与改段 ----

/// 列出母版的全部 § 段，供界面逐段展示。
///
/// 母版标签写错时返回带行号的说明（Err）—— 这时段切不出来，界面只能
/// 显示错误、引导用整份编辑修正。母版还没建时返回空列表。
pub fn list_segments() -> Result<Vec<DocSegment>, String> {
    let master = Master::load();
    if let Some(e) = master.error() {
        return Err(e.to_string());
    }
    Ok(master
        .segments()
        .iter()
        .enumerate()
        .map(|(i, s)| DocSegment {
            index: i as u32,
            id: s.id.clone(),
            agents: s.agents.clone(),
            exclude: s.exclude.clone(),
            body: s.body.clone(),
            line: s.line as u32,
            has_separator: !s.separator.is_empty(),
        })
        .collect())
}

/// 把各段拼回母版原文（与 [`render_visible`] 的区别：段不按 agent 过滤，
/// 分隔行按每段当前的标签重新写出来，换行符沿用原来那一行的）。
fn render_master(segments: &[Segment]) -> String {
    let mut out = String::new();
    for seg in segments {
        // 开头没有分隔行、又没有任何标签的段（存量母版第一段）：原样输出正文，
        // 不凭空多一行 §；一旦它带上标签，就得有分隔行可挂
        if seg.separator.is_empty() && !seg.tagged() {
            out.push_str(&seg.body);
            continue;
        }
        let eol = if seg.separator.is_empty() {
            "\n"
        } else {
            let e = &seg.separator['§'.len_utf8()..];
            if e.is_empty() {
                "\n"
            } else {
                e
            }
        };
        out.push('§');
        if let Some(id) = &seg.id {
            out.push_str(&format!(" id={id}"));
        }
        if let Some(list) = &seg.agents {
            out.push_str(&format!(" agents={}", list.join(",")));
        }
        if let Some(list) = &seg.exclude {
            out.push_str(&format!(" exclude={}", list.join(",")));
        }
        out.push_str(eol);
        out.push_str(&seg.body);
    }
    out
}

/// 清理一份 agent 名单：去掉首尾空白和空项、去掉重复，保持原有顺序。
fn clean_name_list(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let name = name.trim();
        if !name.is_empty() && !out.iter().any(|x| x == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// 把编辑框里的正文规范成段正文的样子：末尾只留一个换行符
/// （正文中间的空行原样保留）。全空则为一段空正文。
fn normalize_segment_body(body: &str) -> String {
    let trimmed = body.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}\n")
    }
}

/// 把一组段修改应用到母版文本上，返回改好的母版全文。纯函数，不读盘。
///
/// 参数 `content` 是母版全文，`edits` 是逐段修改（可多条），`known` 是
/// 认得的 agent 名单。每条修改可只改正文（`scope_kind = "keep"`）、
/// 只改范围（`body = None`）、或两者都改。改完先在内存里重新解析一遍，
/// 标签有问题（多半是名单里混了不认识的 agent 名）返回带行号的说明，
/// 调用方据此不写盘。
pub fn apply_segment_edits(
    content: &str,
    edits: &[SegmentEdit],
    known: &[String],
) -> Result<String, String> {
    if edits.is_empty() {
        return Err("没有要改的段".to_string());
    }
    let mut segments = parse_and_validate(content, known)?;
    let total = segments.len();

    for edit in edits {
        let idx = edit.index as usize;
        let Some(seg) = segments.get_mut(idx) else {
            return Err(format!("第 {} 段不存在（母版只有 {total} 段）", idx + 1));
        };

        match edit.scope_kind.as_str() {
            "keep" => {}
            "all" => {
                seg.agents = None;
                seg.exclude = None;
            }
            "allow" | "exclude" => {
                let list = clean_name_list(&edit.scope_agents);
                if list.is_empty() {
                    // 空名单没有意义：白名单为空谁都看不到、黑名单为空等于全体可见，
                    // 两种都是手滑，不如直接说清
                    let which = if edit.scope_kind == "allow" {
                        "白名单"
                    } else {
                        "黑名单"
                    };
                    return Err(format!(
                        "第 {} 段：{which}名为空，要么勾几个 agent，要么改成全体可见",
                        idx + 1
                    ));
                }
                if edit.scope_kind == "allow" {
                    seg.agents = Some(list);
                    seg.exclude = None;
                } else {
                    seg.exclude = Some(list);
                    seg.agents = None;
                }
            }
            other => {
                return Err(format!(
                    "未知的范围类型 `{other}`（可用：all / allow / exclude / keep）"
                ));
            }
        }

        if let Some(body) = &edit.body {
            seg.body = normalize_segment_body(body);
        }
    }

    let rendered = render_master(&segments);
    // 写盘前再 parse 一遍：新拼出的分隔行语法、名单里的 agent 名
    // 都在这里验，验不过就由调用方整次中止
    parse_and_validate(&rendered, known)?;
    Ok(rendered)
}

/// 按界面给的修改更新母版（逐段编辑正文/范围、或多选批量改范围）。
///
/// 先在内存里算出新母版并验一遍标签，验过才走 [`write`] 写盘；
/// 任何一步出错都不写文件，错误说明带行号。
pub fn update_segments(edits: &[SegmentEdit]) -> RunResult {
    let master = Master::load();
    if let Some(e) = master.error() {
        return RunResult::failure(1, format!("未保存，母版 § 标签有错。{e}"));
    }
    let rendered = match apply_segment_edits(master.raw(), edits, &known_agents()) {
        Ok(r) => r,
        Err(e) => return RunResult::failure(1, format!("未保存。{e}")),
    };
    let r = write(&rendered);
    if r.ok {
        RunResult::success(format!("已更新 {} 段设置。{}", edits.len(), r.output))
    } else {
        r
    }
}

/// 从一轮合成结果里挑出错误说明，重复的只留一条。
///
/// 母版标签写错时每个 agent 都会报同一句，逐条打印只是刷屏。
pub fn error_messages(outcomes: &[ComposeOutcome]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for o in outcomes {
        if o.action == "error" && !out.contains(&o.message) {
            out.push(o.message.clone());
        }
    }
    out
}

/// 把「通用 + 专用」拼成一份完整文档。
///
/// 拼接规则简单到没什么可调的：通用在前，空行分隔，专用在后。
/// 不做标题包装 —— 用户写片段时自己控制标题层级，工具加标题反而
/// 会和片段里的标题打架。
fn join_parts(common: &str, specific: &str) -> String {
    let common = common.trim_end();
    let specific = specific.trim_start();
    if common.is_empty() {
        return format!("{specific}\n");
    }
    if specific.is_empty() {
        return format!("{common}\n");
    }
    format!("{common}\n\n{specific}\n")
}

/// 生成（或刷新）某个 agent 的合成文件。
///
/// `apply = false` 时只判断需不需要动手，不写盘。
///
/// 幂等靠内容比对实现：拼出来的内容和磁盘上的一模一样就跳过，
/// 连 mtime 都不动。这样 `sync` 连跑两次第二次是真正的零改动。
pub fn compose_one(agent: &str, apply: bool) -> ComposeOutcome {
    compose_with(agent, apply, &Master::load())
}

/// [`compose_one`] 的内部实现：母版由调用方读好传进来，
/// 这样 [`compose_all`] 一轮只读一次盘。
fn compose_with(agent: &str, apply: bool, master: &Master) -> ComposeOutcome {
    let specific = specific_path(agent);
    let composed = composed_path(agent);

    let fail = |path: &std::path::Path, msg: String| ComposeOutcome {
        agent: agent.to_string(),
        action: "error".to_string(),
        path: Some(contract_tilde(path)),
        message: msg,
    };

    // 通用部分：母版原文，或者按 § 段过滤、剥掉标签后的内容
    let kind = master.common_for(agent);
    let common = match &kind {
        Common::Raw => master.raw().to_string(),
        Common::Filtered(text) => text.clone(),
        Common::Broken(msg) => {
            return fail(
                &doc_path(),
                format!("母版 § 标签有错，整次合成中止、未写任何文件。{msg}"),
            );
        }
    };
    let specific_exists = specific.exists();

    if !specific_exists && matches!(kind, Common::Raw) {
        // 不需要合成：不该有合成产物。留着的旧产物要清掉，
        // 否则链接会继续指向一份不再更新的快照。
        if composed.exists() {
            if apply {
                if let Err(e) = std::fs::remove_file(&composed) {
                    return fail(&composed, format!("清理旧合成文件失败：{e}"));
                }
                return ComposeOutcome {
                    agent: agent.to_string(),
                    action: "removed".to_string(),
                    path: Some(contract_tilde(&composed)),
                    message: "已不需要合成文件，一并清理".to_string(),
                };
            }
            return ComposeOutcome {
                agent: agent.to_string(),
                action: "skipped".to_string(),
                path: Some(contract_tilde(&composed)),
                message: "已不需要合成文件，待清理".to_string(),
            };
        }
        return ComposeOutcome {
            agent: agent.to_string(),
            action: "none".to_string(),
            path: None,
            message: "不需要合成，直接使用通用母版".to_string(),
        };
    }

    let specific_text = if specific_exists {
        match std::fs::read_to_string(&specific) {
            Ok(s) => s,
            Err(e) => return fail(&specific, format!("读专用片段失败：{e}")),
        }
    } else {
        String::new()
    };

    let merged = join_parts(&common, &specific_text);

    // 内容一致就跳过。用读文件比对而不是记哈希：合成文件通常只有几十 KB，
    // 读一遍比维护一份额外的指纹记录更不容易出错。
    // 单独用一个动作名（而不是并入 skipped）：skipped 在预览里表示「待重建」，
    // 母版带标签后几乎每个 agent 都要合成，两者混在一起预览会被「已是最新」刷屏
    if composed.exists() {
        if let Ok(existing) = std::fs::read_to_string(&composed) {
            if existing == merged {
                return ComposeOutcome {
                    agent: agent.to_string(),
                    action: "uptodate".to_string(),
                    path: Some(contract_tilde(&composed)),
                    message: "已是最新".to_string(),
                };
            }
        }
    }

    if !apply {
        return ComposeOutcome {
            agent: agent.to_string(),
            action: "skipped".to_string(),
            path: Some(contract_tilde(&composed)),
            message: if composed.exists() {
                "内容有变化，待重建".to_string()
            } else {
                "合成文件不存在，待创建".to_string()
            },
        };
    }

    // 关键：原地写，不能用临时文件 + rename。原因见模块注释
    let existed = composed.exists();
    let result = write_at(&composed, &merged, if existed { "已更新" } else { "已生成" });

    let note = if common.is_empty() {
        "（通用母版不存在，只合成了专用片段）"
    } else {
        ""
    };

    if result.ok {
        ComposeOutcome {
            agent: agent.to_string(),
            action: if existed { "updated" } else { "created" }.to_string(),
            path: Some(contract_tilde(&composed)),
            message: format!("{}{note}", result.output),
        }
    } else {
        fail(&composed, result.output)
    }
}

/// 给所有有指令文件的 agent 生成合成文件。
///
/// 只有注册表里声明了 `instruction_file()` 的 agent 才参与 —— 和
/// `resolved_mappings()` 的过滤条件一致，避免为不参与映射的 agent
/// 白造一堆没人读的文件。
///
/// 分两步走：先给每个 agent 算一遍但不写，全都算得出来才真写。
/// 任何一个算错（多半是母版标签写错）就整次不写 —— 写了一半的合成产物
/// 会让一部分 agent 读到新内容、另一部分还读旧的。
///
/// 返回里不含「不需要合成」和「已是最新」的 agent：留下的每一行都是有事可做的，
/// 或者是这次做了什么的。否则 11 行里 10 行是「没什么可做」。
pub fn compose_all(apply: bool) -> Vec<ComposeOutcome> {
    let master = Master::load();
    let ids: Vec<&str> = crate::agents::all()
        .iter()
        .filter(|a| a.instruction_file().is_some())
        .map(|a| a.id())
        .collect();
    let has_work = |list: Vec<ComposeOutcome>| {
        list.into_iter()
            .filter(|o| !matches!(o.action.as_str(), "none" | "uptodate"))
            .collect()
    };

    let planned: Vec<ComposeOutcome> =
        ids.iter().map(|id| compose_with(id, false, &master)).collect();
    if planned.iter().any(|o| o.action == "error") || !apply {
        return has_work(planned);
    }
    has_work(
        ids.iter()
            .map(|id| compose_with(id, true, &master))
            .collect(),
    )
}

/// 列出所有可接管 agent 的片段与合成状态。纯只读，界面和 CLI 共用。
pub fn list_agent_docs() -> Vec<AgentDoc> {
    let common = doc_path();
    let master = Master::load();

    // 用户在 agentcenter.toml 里可以把某个 agent 的落点改到别处。
    // 文档页显示的必须是**实际落点**，不能是 agent 内置的默认路径 ——
    // 否则同一页的「映射」表格和「指令文档」标签会对同一个 agent 显示两个目标。
    let cfg = crate::config::Config::load().ok();

    let mut out = Vec::new();
    for agent in crate::agents::all() {
        let Some(default_target) = agent.instruction_file() else {
            continue;
        };
        let id = agent.id();
        let target = cfg
            .as_ref()
            .and_then(|c| c.mappings.iter().find(|m| m.agent == id))
            .map(|m| crate::config::expand_tilde(&m.to))
            .unwrap_or(default_target);
        let specific = specific_path(id);
        let specific_exists = specific.is_file();

        let kind = master.common_for(id);
        // 这个 agent 读到的通用部分。标签写错时先按原文估，
        // 错误本身另行通过 segment_error 报出
        let common_text = match &kind {
            Common::Filtered(text) => text.clone(),
            _ => master.raw().to_string(),
        };
        let need_compose = specific_exists || matches!(kind, Common::Filtered(_));
        let specific_text = if specific_exists {
            std::fs::read_to_string(&specific).unwrap_or_default()
        } else {
            String::new()
        };
        // 它最终读到的内容：要合成就是「通用 + 专用」拼好的那一份
        let merged = if need_compose {
            Some(join_parts(&common_text, &specific_text))
        } else {
            None
        };

        // 待更新 = 要合成，但合成文件不存在，或者内容和现在拼出来的不一致
        let (composed_path_view, composed_stale, bytes) = match &merged {
            Some(merged) => {
                let composed = composed_path(id);
                let stale = match std::fs::read_to_string(&composed) {
                    Ok(existing) => existing != *merged,
                    Err(_) => true,
                };
                (
                    Some(contract_tilde(&composed)),
                    stale,
                    merged.len() as u64,
                )
            }
            None => (None, false, common_text.len() as u64),
        };

        out.push(AgentDoc {
            agent: id.to_string(),
            label: agent.label().to_string(),
            common_path: contract_tilde(&common),
            target: contract_tilde(&target),
            specific_path: contract_tilde(&specific),
            specific_exists,
            composed_path: composed_path_view,
            composed_stale,
            bytes,
            // 通用母版都没有、也没有专用片段时，这个 agent 什么都读不到
            installed: agent.config_dir().exists(),
            segments_total: master.segments().len() as u32,
            segments_included: master.included_count(id) as u32,
            segments_excluded: master.excluded_for(id),
            segment_error: master.error().map(str::to_owned),
        });
    }
    out
}

/// 有没有任何 agent 的合成产物落后于片段内容。界面用它决定要不要提示。
pub fn has_stale(docs: &[AgentDoc]) -> bool {
    docs.iter().any(|d| d.composed_stale)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 单元测试用的假 agent 名单。不读真实配置，测试在哪台机器上跑都一样。
    fn known() -> Vec<String> {
        ["codex", "cursor", "zcode"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    /// 存量母版的写法：正文在前，§ 夹在段之间，没有任何标签。
    const LEGACY: &str = "# 全局工作方法\n\n第一段\n§\n第二段\n§\n第三段\n";

    #[test]
    fn legacy_master_round_trips_byte_for_byte() {
        // 没有标签的母版：给谁过滤都该得到原文，一个字节都不差。
        // 这是「升级工具不改动任何已有映射」的根据
        for agent in ["codex", "cursor", "zcode", "whoever"] {
            assert_eq!(filter_for_agent(LEGACY, agent).unwrap(), LEGACY);
        }
        let master = Master::from_content(LEGACY.to_string(), &known());
        assert_eq!(master.error(), None);
        assert_eq!(master.segments().len(), 3);
        assert_eq!(master.common_for("codex"), Common::Raw);
    }

    #[test]
    fn legacy_master_keeps_crlf_and_missing_final_newline() {
        // 行尾原样保留：CRLF 不被改成 LF，末尾没有换行符也不给补上
        let crlf = "标题\r\n正文\r\n§\r\n第二段";
        assert_eq!(filter_for_agent(crlf, "codex").unwrap(), crlf);
    }

    #[test]
    fn tagged_master_parses_ids_and_lists() {
        let text = "§ id=title\n标题\n§ id=only-codex agents=codex\n给 codex\n\
                    § id=no-cursor exclude=cursor,zcode\n不给 cursor\n";
        let segs = parse_segments(text).unwrap();
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0].id.as_deref(), Some("title"));
        assert_eq!(segs[1].agents, Some(vec!["codex".to_string()]));
        assert_eq!(segs[2].exclude, Some(vec!["cursor".into(), "zcode".into()]));
        assert_eq!(segs[1].body, "给 codex\n");
        // 分隔行剥掉标签后只剩 § 和它原来的换行符
        assert_eq!(segs[1].separator, "§\n");
        // 行号从 1 开始数：第 3 行、第 5 行
        assert_eq!((segs[1].line, segs[2].line), (3, 5));
    }

    #[test]
    fn visibility_follows_whitelist_or_blacklist() {
        let seg = Segment {
            id: None,
            agents: Some(vec!["codex".into()]),
            exclude: None,
            separator: "§\n".into(),
            body: String::new(),
            line: 1,
        };
        assert!(segment_visible(&seg, "codex"));
        assert!(!segment_visible(&seg, "cursor"));

        let seg = Segment {
            agents: None,
            exclude: Some(vec!["cursor".into()]),
            ..seg
        };
        assert!(segment_visible(&seg, "codex"));
        assert!(!segment_visible(&seg, "cursor"));
    }

    #[test]
    fn filter_strips_tags_and_drops_hidden_segments() {
        let text = "§ id=a\n大家可见\n§ id=b agents=codex\n只有 codex\n§ id=c exclude=cursor\ncursor 不见\n";
        // codex 三段都看得到，分隔行上的标签被剥掉，开头不留光秃秃的 §
        assert_eq!(
            filter_for_agent(text, "codex").unwrap(),
            "大家可见\n§\n只有 codex\n§\ncursor 不见\n"
        );
        // cursor 两段都看不到（b 是白名单、c 排除了它），只剩 a
        assert_eq!(filter_for_agent(text, "cursor").unwrap(), "大家可见\n");
        // zcode 看得到 a 和 c，b 不行；被排除的段前后直接接上，不留空行
        assert_eq!(
            filter_for_agent(text, "zcode").unwrap(),
            "大家可见\n§\ncursor 不见\n"
        );
    }

    #[test]
    fn hidden_first_segment_leaves_no_leading_separator() {
        // 第一段对这个 agent 不可见：产物从下一段的正文开始，开头同样不留 §
        let text = "§ id=a agents=codex\n一\n§ id=b\n二\n";
        assert_eq!(filter_for_agent(text, "cursor").unwrap(), "二\n");
        assert_eq!(filter_for_agent(text, "codex").unwrap(), "一\n§\n二\n");
    }

    #[test]
    fn all_visible_tagged_master_still_counts_as_filtered() {
        // 只有 id 标签、对谁都可见：内容等于去掉标签的母版，
        // 但仍然算「过滤后」，因为得有人把标签剥掉
        let master = Master::from_content("§ id=a\n正文\n".to_string(), &known());
        assert_eq!(master.common_for("cursor"), Common::Filtered("正文\n".to_string()));
        assert_eq!(master.included_count("cursor"), 1);
        assert!(master.excluded_for("cursor").is_empty());
    }

    #[test]
    fn crlf_master_keeps_its_line_endings_when_filtered() {
        let text = "§ id=a\r\n一\r\n§ id=b agents=codex\r\n二\r\n";
        assert_eq!(filter_for_agent(text, "cursor").unwrap(), "一\r\n");
        // 段与段之间的分隔行也跟着用 CRLF
        assert_eq!(filter_for_agent(text, "codex").unwrap(), "一\r\n§\r\n二\r\n");
    }

    #[test]
    fn mixed_format_first_segment_has_no_separator() {
        // 存量母版只给后面的段加了标签：第一段前面还是没有分隔行
        let text = "标题\n§ id=b agents=cursor\n只给 cursor\n";
        let segs = parse_segments(text).unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].separator, "");
        assert_eq!(segs[0].body, "标题\n");
        assert_eq!(filter_for_agent(text, "codex").unwrap(), "标题\n");
        assert_eq!(
            filter_for_agent(text, "cursor").unwrap(),
            "标题\n§\n只给 cursor\n"
        );
    }

    #[test]
    fn section_sign_inside_a_line_is_not_a_separator() {
        let text = "正文里也有 § 符号\n§ id=second\n第二段\n";
        let segs = parse_segments(text).unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].body, "正文里也有 § 符号\n");
    }

    #[test]
    fn indented_separator_is_recognized() {
        // 行首空白不算内容：缩进过的 § 行一样是分隔行
        let segs = parse_segments("标题\n  § id=b\n第二段\n").unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[1].id.as_deref(), Some("b"));
    }

    /// 解析一段母版，返回它的错误说明；没报错就判测试失败。
    fn err_of(text: &str) -> String {
        match Master::from_content(text.to_string(), &known()).common_for("codex") {
            Common::Broken(msg) => msg,
            other => panic!("应当报错，却得到了 {other:?}"),
        }
    }

    #[test]
    fn tag_errors_carry_line_numbers() {
        // 黑白名单同时写
        assert!(err_of("§ id=a agents=codex exclude=cursor\n正文\n").contains("不能同时写"));

        // 不认识的键：报里要带行号和键名
        let msg = err_of("标题\n§ id=a agent=codex\n正文\n");
        assert!(
            msg.contains("第 2 行") && msg.contains("不认识的标签键 `agent`"),
            "{msg}"
        );

        // 没有等号
        assert!(err_of("标题\n§ agents\n正文\n").contains("第 2 行"));
        // 空值
        assert!(err_of("§ id=\n正文\n").contains("第 1 行"));
        // 名单里有空项
        assert!(err_of("§ id=a agents=codex,,cursor\n正文\n").contains("空项"));
        // 同一个键写两次
        assert!(err_of("§ id=a id=b\n正文\n").contains("写了两次"));
    }

    #[test]
    fn duplicate_id_is_an_error() {
        let msg = err_of("§ id=a\n一\n§ id=a\n二\n");
        assert!(msg.contains("第 3 行") && msg.contains("第 1 行"), "{msg}");
    }

    #[test]
    fn unknown_agent_name_is_an_error_with_suggestions() {
        let msg = err_of("§ id=a agents=code\n正文\n");
        assert!(msg.contains("不认识的 agent `code`"), "{msg}");
        // 把可用的名字列出来，省得再去查文档
        assert!(msg.contains("codex / cursor / zcode"), "{msg}");

        // 配置里自己接的 agent 也算认识
        let mut more = known();
        more.push("mytool".to_string());
        let master = Master::from_content("§ id=a exclude=mytool\n正文\n".to_string(), &more);
        assert_eq!(master.error(), None);
        assert_eq!(master.excluded_for("mytool"), vec!["id=a".to_string()]);
    }

    #[test]
    fn excluded_names_fall_back_to_line_number() {
        let master = Master::from_content("一\n§ agents=codex\n二\n".to_string(), &known());
        assert_eq!(master.segments().len(), 2);
        assert_eq!(
            master.excluded_for("cursor"),
            vec!["第 2 行起的段".to_string()]
        );
        assert_eq!(master.included_count("cursor"), 1);
    }

    #[test]
    fn empty_master_has_no_segments() {
        let master = Master::from_content(String::new(), &known());
        assert_eq!(master.error(), None);
        assert_eq!(master.segments().len(), 0);
        assert_eq!(master.common_for("codex"), Common::Raw);
    }

    #[test]
    fn full_validation_accepts_legacy_and_rejects_bad_tags() {
        assert_eq!(parse_and_validate(LEGACY, &known()).unwrap().len(), 3);
        assert!(parse_and_validate("§ id=a agents=nobody\n正文\n", &known()).is_err());
    }

    /// 造一条段修改：正文 None = 不改正文，scope_kind 见 [`SegmentEdit`]。
    fn edit(index: u32, body: Option<&str>, kind: &str, agents: &[&str]) -> SegmentEdit {
        SegmentEdit {
            index,
            body: body.map(str::to_string),
            scope_kind: kind.to_string(),
            scope_agents: agents.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn edit_body_only_keeps_scope() {
        let text = "§ id=a agents=codex\n旧正文\n§ id=b\n二段\n";
        let out =
            apply_segment_edits(text, &[edit(0, Some("新正文"), "keep", &[])], &known()).unwrap();
        assert_eq!(out, "§ id=a agents=codex\n新正文\n§ id=b\n二段\n");
    }

    #[test]
    fn edit_scopes_in_one_batch() {
        // 一次多条：第一段改黑名单、第二段改白名单、第三段改全体可见
        let text = "§ id=a\n一\n§ id=b exclude=cursor\n二\n§ id=c agents=codex\n三\n";
        let out = apply_segment_edits(
            text,
            &[
                edit(0, None, "exclude", &["cursor"]),
                edit(1, None, "allow", &["codex", "zcode"]),
                edit(2, None, "all", &[]),
            ],
            &known(),
        )
        .unwrap();
        assert_eq!(
            out,
            "§ id=a exclude=cursor\n一\n§ id=b agents=codex,zcode\n二\n§ id=c\n三\n"
        );
    }

    #[test]
    fn edit_rejects_unknown_agent_and_empty_list() {
        let text = "§ id=a\n一\n";
        let err = apply_segment_edits(text, &[edit(0, None, "allow", &["nobody"])], &known())
            .unwrap_err();
        assert!(err.contains("不认识的 agent `nobody`"), "{err}");

        let err = apply_segment_edits(text, &[edit(0, None, "allow", &[])], &known()).unwrap_err();
        assert!(err.contains("名为空"), "{err}");

        let err = apply_segment_edits(text, &[edit(5, None, "all", &[])], &known()).unwrap_err();
        assert!(err.contains("只有 1 段"), "{err}");
    }

    #[test]
    fn legacy_first_segment_gains_separator_when_tagged() {
        // 存量母版第一段前面没有 § 行；给它加范围时要补出一行 § 来挂标签
        let text = "标题\n§ id=b\n二段\n";
        let out = apply_segment_edits(text, &[edit(0, None, "exclude", &["cursor"])], &known())
            .unwrap();
        assert_eq!(out, "§ exclude=cursor\n标题\n§ id=b\n二段\n");

        // 不加标签时原样回去：开头仍然没有 § 行
        let out = apply_segment_edits(text, &[edit(1, Some("改过的二段"), "keep", &[])], &known())
            .unwrap();
        assert_eq!(out, "标题\n§ id=b\n改过的二段\n");
    }

    #[test]
    fn noop_edit_round_trips_and_body_is_normalized() {
        let text = "§ id=a\n一\n§ id=b agents=codex\n二\n";
        let out = apply_segment_edits(text, &[edit(1, None, "keep", &[])], &known()).unwrap();
        assert_eq!(out, text);

        // 编辑框交回来的正文末尾可能多带几个换行，规范成一个
        let out = apply_segment_edits(
            text,
            &[edit(0, Some("一\n\n\n"), "keep", &[])],
            &known(),
        )
        .unwrap();
        assert_eq!(out, text);
    }
}
