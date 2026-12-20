//! 系统提示词占用分析：每个 agent 启动时注入的文本各占多少 token。
//!
//! ## 口径（页面上明示，避免误读）
//!
//! - **指令文档**：该 agent 最终读到的文件（通用 + 专用合成后）的全文估算。
//!   来源是 `doc::list_agent_docs()` 的 `bytes` 同口径内容，
//!   这里改读字节换算成估算 token，并拆出通用/专用两部分。
//! - **Skill**：列表里每一行只算「常驻」部分 —— name + description。
//!   各 agent 冷启动时通常只把这部分放进系统提示词，SKILL.md 全文
//!   是任务触发时才读进来，所以全文 token 单独列、不计入合计。
//!   实际启用清单以磁盘为准（该 agent 的 skills 目录里真实存在的一级子目录），
//!   共享目录型（读 `~/.agents/skills` 的）按规则判断后展开到具体 skill；
//!   未安装的 agent 按使用范围规则估算，代表装上后的占用。
//! - **MCP**：本地配置文件里那条 server 的配置文字估算（command/args/url/env 名等）。
//!   **不含工具定义** —— 工具定义只有启动 server 后调 `tools/list` 才知道，
//!   本地文件里没有。需要真实数字时点单条「探测」：stdio 型启动本地进程，
//!   远程 http 型走 Streamable HTTP，发 initialize + tools/list，读回每个工具的
//!   name/description/参数 schema 再估算。旧式 sse 需要长连接事件流，暂不支持。
//!
//! ## 探测结果缓存（`~/.agents/prompt-probe-cache.json`）
//!
//! 探测要启动进程或请求远程端点（最慢 60 秒），成功结果按 server 的配置指纹落盘：
//! 指纹 = command + args + env + cwd + url 的哈希。再次打开页面时指纹
//! 对得上的直接回填「已探测 + 探测日期」，不必再启动；配置改过、
//! 指纹对不上就回退成未探测，等用户重点探测。探测失败不写缓存——
//! 瞬时失败（比如 server 正在下依赖）不该把下次的回填机会堵死。
//! 缓存只存数字和工具明细，不存 env 值，文件本身可无副作用删除。
//!
//! ## token 估算公式
//!
//! 本地没有各家模型的真 tokenizer，只能估算。规则：
//! ASCII 字符每 4 个算 1 token（累加除法），非 ASCII 字符（汉字等各 1 字节
//! 占 3 字节、但通常就是 1 token）每个按 1 token。
//! 中文为主的文本若按字节/4 会系统性低估，所以按字符分开算。
//! 误差 ±10~20%，够用来横向对比谁胖、谁在吃额度，不够拿来对账。

use crate::config::expand_tilde;
use crate::mcp::model::Transport;
use crate::mcp::scan::McpAgentScan;
use crate::types::{
    PromptAgentUsage, PromptMcpProbe, PromptMcpTool, PromptMcpUsage, PromptSkillUsage,
    PromptUsageReport,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// 估算公式的人话说明，给界面页首显示（保持和代码一致，改公式时两处一起改）。
pub const METHOD_TEXT: &str = "估算公式：ASCII 字符每 4 个约 1 token，非 ASCII 字符（如汉字）每个约 1 token。本地算不出各家模型的真分词，误差约 ±10–20%，只用来横向对比谁胖。";

/// 单次 MCP 工具探测的等待上限（秒），stdio 冷启动和远程响应都适用。
const PROBE_TIMEOUT_SECS: u64 = 60;

/// 估算一段文本的 token 数。
///
/// 参数：`text` 任意文本。
/// 返回：估算 token 数。
/// 设计意图：中英文混排时分别累加 —— ASCII 按 4:1、非 ASCII 按字符数。
/// 空串返回 0。
pub fn estimate_tokens(text: &str) -> u64 {
    let mut ascii: u64 = 0;
    let mut non_ascii: u64 = 0;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    ascii / 4 + non_ascii
}

/// 估算字节切片的 token 数。
///
/// 参数：`bytes` 文件原始字节。
/// 返回：估算 token 数。和 `estimate_tokens` 同公式，只是输入是字节：
/// 先按 UTF-8 无损转码（非法序列变替换字符，每字按非 ASCII 计），
/// 再逐字符累加。
fn estimate_bytes(bytes: &[u8]) -> u64 {
    estimate_tokens(&String::from_utf8_lossy(bytes))
}

/// 把 skill 的 frontmatter description 读出来（复用 skills 的实现口径）。
///
/// 参数：`skill_md` 即 `<skill>/SKILL.md` 路径。
/// 返回：description 文本，读不到时空串。
/// 设计意图：与 `skills::read_description` 同口径，但那个函数未公开，
/// 这里自己读一遍 frontmatter，避免为了一个只读字段去改 skills 模块签名。
fn read_skill_description(skill_md: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(skill_md) else {
        return String::new();
    };
    // Windows 编辑器可能写入 UTF-8 BOM，去掉后第一行的 `---` 才能识别
    let text = text.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = text.lines().collect();
    let mut start = None;
    let mut end = None;
    let mut seen = 0;
    for (i, line) in lines.iter().enumerate() {
        if line.trim() == "---" {
            seen += 1;
            if seen == 1 {
                start = Some(i + 1);
            } else {
                end = Some(i);
                break;
            }
        }
    }
    let (Some(s), Some(e)) = (start, end) else {
        return String::new();
    };
    let fm = &lines[s..e];
    let Some(idx) = fm
        .iter()
        .position(|l| l.trim_start().starts_with("description:"))
    else {
        return String::new();
    };
    let head = fm[idx]
        .trim_start()
        .trim_start_matches("description:")
        .trim();
    let is_block = matches!(head, ">" | ">-" | "|" | "|-" | ">+" | "|+");
    if !is_block {
        return head.trim_matches('"').trim_matches('\'').to_string();
    }
    let desc_indent = fm[idx].len() - fm[idx].trim_start().len();
    let mut collected: Vec<String> = Vec::new();
    for line in &fm[idx + 1..] {
        let indent = line.len() - line.trim_start().len();
        let blank = line.trim().is_empty();
        if blank {
            collected.push(String::new());
            continue;
        }
        if indent <= desc_indent {
            break;
        }
        collected.push(line.trim().to_string());
    }
    let folded = head.starts_with('>');
    let mut out = String::new();
    let mut pending_blank = false;
    for line in collected {
        if line.is_empty() {
            pending_blank = true;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if pending_blank || !folded { "\n" } else { " " });
        }
        out.push_str(&line);
        pending_blank = false;
    }
    out.trim().to_string()
}

/// 读一遍 SKILL.md，算全文 token 并返回（路径, 字节数, 是否存在）。
///
/// 参数：`dir` skill 目录。
/// 返回：(全文估算 token, 字节数)。
/// 读不到文件时返回 (0, 0)。
fn skill_full_tokens(dir: &Path) -> (u64, u64) {
    let md = dir.join("SKILL.md");
    let Ok(bytes) = std::fs::read(&md) else {
        return (0, 0);
    };
    let len = bytes.len() as u64;
    (estimate_bytes(&bytes), len)
}

/// 按使用范围规则判断某个 agent 是否启用该 skill。
///
/// 参数：`rule` 合并后的范围规则；`agent_id` agent 标识。
/// 返回：是否允许挂载给该 agent。规则互斥：停用、白名单、黑名单、通用；
/// 与 skill_library 的 Rule::allows 同一口径，这里不依赖私有实现。
fn rule_allows(rule: &crate::config::SkillMappingConfig, agent_id: &str) -> bool {
    !rule.disabled
        && (rule.agents.is_empty() || rule.agents.iter().any(|a| a == agent_id))
        && !rule.exclude.iter().any(|a| a == agent_id)
}

/// 共享目录型 agent（原生读 `~/.agents/skills`）对某个 skill 的启用判断。
///
/// 参数：`cfg` 已加载配置；`name` skill 名；`agent_id` agent 标识。
/// 返回：是否启用。配置里没有记录视为通用启用。
fn shared_allows(cfg: &crate::config::Config, name: &str, agent_id: &str) -> bool {
    match cfg.skills.mapping_for(name) {
        Some(rule) => rule_allows(rule, agent_id),
        None => true,
    }
}

/// 解析目录内链接（符号链接或 Windows junction）的实际目标。
///
/// 参数：`path` 可能是链接的 skill 目录。
/// 返回：链接目标路径（规范化 `..`、去掉 Windows `\\?\` 前缀）；
/// 不是链接或解析失败时原样返回。设计意图：某些受限进程直接遍历 junction
/// 会得到 `os error 448`（不受信任的装入点），而 `read_link` 读取重解析点本身
/// 不需要穿过它，解析后再读原件库就能拿到 SKILL.md。
fn resolve_link_path(path: &Path) -> PathBuf {
    let Ok(raw) = std::fs::read_link(path) else {
        return path.to_path_buf();
    };
    let dest = if raw.is_absolute() {
        raw
    } else {
        path.parent().unwrap_or(path).join(raw)
    };
    #[cfg(windows)]
    let dest = PathBuf::from(dest.to_string_lossy().trim_start_matches(r"\\?\"));
    let mut resolved = PathBuf::new();
    for part in dest.components() {
        if part == std::path::Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(part);
        }
    }
    resolved
}

/// 把磁盘上的 skill 目录算成一条占用统计。
///
/// 参数：`name` skill 名；`dir` skill 目录（可能是指向原件库的 junction）。
/// 返回：PromptSkillUsage；常驻 = name + description，全文单独算。
/// 读取 SKILL.md 时先解析链接目标，展示路径仍保留 agent 目录里的链接位置。
fn skill_usage(name: &str, dir: &Path) -> PromptSkillUsage {
    let display_md = dir.join("SKILL.md");
    let actual_dir = resolve_link_path(dir);
    let md = actual_dir.join("SKILL.md");
    let description = read_skill_description(&md);
    let missing = description.trim().is_empty();
    let constant_text = format!("{name} {description}");
    let constant_tokens = estimate_tokens(&constant_text);
    let (full_tokens, bytes) = skill_full_tokens(&actual_dir);
    PromptSkillUsage {
        name: name.to_string(),
        description,
        missing_description: missing,
        constant_tokens,
        full_tokens,
        bytes,
        path: crate::config::contract_tilde(&display_md),
    }
}

/// 收集一个 agent 实际启用的 skill 及其占用。
///
/// 参数：`agent` 注册表里的 agent 对象；`cfg` 已加载的配置。
/// 返回：(启用列表, 说明)。
/// 设计意图：已安装的 agent 以磁盘为准，普通 agent 读自己的 skills 目录；
/// 共享型 agent 额外读 `~/.agents/skills`，同名时以 agent 自己的目录为准；
/// 未安装的 agent 按使用范围规则从原件库估算，note 里写明未安装。
fn collect_skills(
    agent: &dyn crate::agents::Agent,
    cfg: &crate::config::Config,
) -> (Vec<PromptSkillUsage>, String) {
    let agent_id = agent.id();
    let home = crate::providers::store::home_dir();
    let shared_dir = home.join(".agents").join("skills");

    // 未安装：没有磁盘链接可数，按当前使用范围规则估算装上后的启用清单
    if !agent.installed() {
        if let Ok(items) = crate::skill_library::catalog(&cfg.skills) {
            let mut out: Vec<PromptSkillUsage> = items
                .iter()
                .filter(|(_, (_, rule))| rule_allows(rule, agent_id))
                .map(|(name, (path, _))| skill_usage(name, path))
                .collect();
            out.sort_by(|a, b| {
                b.constant_tokens
                    .cmp(&a.constant_tokens)
                    .then(a.name.cmp(&b.name))
            });
            let note = format!("技能按使用范围规则估算：装上后启用 {} 个", out.len());
            return (out, note);
        }
    }

    // 已安装：先扫本机目录，目录名 → 路径。没有 SKILL.md 的不算 skill
    let mut found: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut notes: Vec<String> = Vec::new();

    let own_dir = agent.skills_dir();
    if own_dir.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&own_dir) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let path = entry.path();
                // 链接（junction/symlink）先解析到真实目标再查 SKILL.md：
                // 受限进程直接穿越不受信任的 junction 会报 os error 448
                if resolve_link_path(&path).join("SKILL.md").is_file() {
                    found.insert(name, path);
                }
            }
        }
    } else if !agent.reads_shared_skills() {
        notes.push(format!(
            "没有技能目录 {}，近似按未启用技能统计",
            crate::config::contract_tilde(&own_dir)
        ));
    }

    if agent.reads_shared_skills() && shared_dir.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&shared_dir) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') || found.contains_key(&name) {
                    continue;
                }
                let path = entry.path();
                if resolve_link_path(&path).join("SKILL.md").is_file()
                    && shared_allows(cfg, &name, agent_id)
                {
                    found.insert(name, path);
                }
            }
        }
        // 共享目录里被规则停用/排除的，界面上看不到明细；note 里提一句计数，
        // 防止用户以为「规则里明明排除了，怎么还占着」与列表对不上
        if let Ok(rd) = std::fs::read_dir(&shared_dir) {
            let mut skipped = 0usize;
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') || found.contains_key(&name) {
                    continue;
                }
                if resolve_link_path(&entry.path()).join("SKILL.md").is_file() {
                    skipped += 1;
                }
            }
            if skipped > 0 {
                notes.push(format!(
                    "共享目录里还有 {skipped} 个未对该 agent 启用（被规则停用或排除），未列出"
                ));
            }
        }
    }

    let mut out: Vec<PromptSkillUsage> = found
        .iter()
        .map(|(name, path)| skill_usage(name, path))
        .collect();
    // 常驻多的排前面，和「谁最占地方」的问题直接对上
    out.sort_by(|a, b| b.constant_tokens.cmp(&a.constant_tokens).then(a.name.cmp(&b.name)));

    (out, notes.join("；"))
}

/// 把一条 MCP server 的本地配置文字拼成一段可估算的文本。
///
/// 参数：`id` server id；`name` 展示名；`transport` 协议字符串；
///       `command`/`args`/`url` 启动字段；`env_keys`/`header_keys` 环境与请求头的键名
///       （值不进文本 —— 密钥长度不代表工具定义大小，且避免把密钥原文送进估算）。
/// 返回：拼接后的文本。
/// 设计意图：**只做相对比较用** —— 它代表「这条 server 在配置里写了多少字」，
/// 不是模型真实吃到的量。真实工具定义要探测才知道，页面上标明「配置估算」。
fn mcp_config_text(
    id: &str,
    name: &str,
    transport: &str,
    command: &str,
    args: &[String],
    url: &str,
    env_keys: &[String],
    header_keys: &[String],
) -> String {
    let mut parts: Vec<String> = vec![
        format!("{id} {name} {transport}"),
    ];
    if !command.is_empty() {
        parts.push(command.to_string());
    }
    parts.extend(args.iter().cloned());
    if !url.is_empty() {
        parts.push(url.to_string());
    }
    for k in env_keys {
        parts.push(format!("{k}:"));
    }
    for k in header_keys {
        parts.push(format!("{k}:"));
    }
    parts.join(" ")
}

/// 从母版和实盘两边把 MCP 占用拼起来，返回单个 agent 的列表。
///
/// 参数：`agent_id` agent 标识；`masters` 母版全部 server；`scans` 全部实盘扫描；
///       `cache` 探测缓存（指纹命中时回填已探测数字）。
/// 返回：该 agent 的 MCP 列表。顺序：先母版里分配给它的（按 id），
///       再实盘扫到但母版没有的（未受管，自己在 agent 配置里手写的）。
/// 设计意图：母版分配是「本工具打算启用的」，实盘是「磁盘上真有的启用」。
/// 两边对不上的情况都要能看见：母版分配了但磁盘没有 = 待同步；
/// 磁盘有但母版没有 = 未受管。只列 enabled=true 的计入合计，
/// 停用的仍列出来但 enabled=false、合计不算。
/// 缓存命中（指纹 = 当前母版配置指纹）时该条直接是「已探测 · cache」，
/// 带探测日期和工具明细；指纹对不上说明配置改过，回退未探测。
fn collect_mcp_for_agent(
    agent_id: &str,
    masters: &[crate::mcp::model::McpServer],
    scans: &[McpAgentScan],
    cache: &ProbeCache,
) -> Vec<PromptMcpUsage> {
    let scan = scans.iter().find(|s| s.agent == agent_id);
    let mut out: Vec<PromptMcpUsage> = Vec::new();
    let mut seen: Vec<String> = Vec::new();

    for s in masters {
        if !s.agents.iter().any(|a| a == agent_id) {
            continue;
        }
        seen.push(s.id.clone());
        let env_keys: Vec<String> = s.env.keys().cloned().collect();
        let header_keys: Vec<String> = s.headers.keys().cloned().collect();
        let text = mcp_config_text(
            &s.id,
            s.display_name(),
            s.transport.as_str(),
            &s.command,
            &s.args,
            &s.url,
            &env_keys,
            &header_keys,
        );
        // 本地配置文字的估算只作相对比较，页面标注「配置估算，不含工具定义」
        let on_disk = scan
            .map(|sc| sc.servers.iter().any(|f| f.id == s.id && f.enabled))
            .unwrap_or(false);
        let _ = on_disk; // 信息已在 note 级别提示，列表行只显示启用与否

        // 缓存命中：指纹 = 当前这条母版配置的指纹时回填已探测数字
        let hit = cache
            .get(&s.id)
            .filter(|e| e.fingerprint == server_fingerprint(s));

        out.push(PromptMcpUsage {
            id: s.id.clone(),
            name: s.display_name().to_string(),
            transport: s.transport.as_str().to_string(),
            enabled: s.enabled,
            location: "母版 mcp.toml".to_string(),
            config_tokens: estimate_tokens(&text),
            probe_status: if hit.is_some() {
                "ok".to_string()
            } else {
                "none".to_string()
            },
            probe_source: if hit.is_some() {
                "cache".to_string()
            } else {
                String::new()
            },
            probed_at: hit.map(|e| e.probed_at.clone()).unwrap_or_default(),
            probe_error: String::new(),
            probed_tokens: hit.map(|e| e.probed_tokens).unwrap_or(0),
            tool_count: hit.map(|e| e.tool_count).unwrap_or(0),
            tools: hit.map(|e| e.tools.clone()).unwrap_or_default(),
        });
    }

    if let Some(sc) = scan {
        for f in &sc.servers {
            if seen.contains(&f.id) {
                continue;
            }
            seen.push(f.id.clone());
            let text = mcp_config_text(&f.id, &f.name, &f.transport, &f.command, &f.args, &f.url, &[], &[]);
            // 未受管条目也能探测：按扫描定义算指纹，命中缓存就回填
            let hit = cache
                .get(&f.id)
                .filter(|e| e.fingerprint == server_fingerprint(&mcp_from_found(f)));
            out.push(PromptMcpUsage {
                id: f.id.clone(),
                name: if f.name.is_empty() { f.id.clone() } else { f.name.clone() },
                transport: f.transport.clone(),
                enabled: f.enabled,
                location: f.location.clone(),
                config_tokens: estimate_tokens(&text),
                probe_status: if hit.is_some() { "ok".to_string() } else { "none".to_string() },
                probe_source: if hit.is_some() { "cache".to_string() } else { String::new() },
                probed_at: hit.map(|e| e.probed_at.clone()).unwrap_or_default(),
                probe_error: String::new(),
                probed_tokens: hit.map(|e| e.probed_tokens).unwrap_or(0),
                tool_count: hit.map(|e| e.tool_count).unwrap_or(0),
                tools: hit.map(|e| e.tools.clone()).unwrap_or_default(),
            });
        }
    }

    out
}

/// 把实盘扫描到的 server 还原成可探测的 McpServer 结构。
///
/// 参数：`f` 从 agent 配置扫到的 server。
/// 返回：McpServer。扫描结果不含 env/headers，这里留空；
/// 用途是未受管 MCP 的探测以及对应的缓存指纹计算。
fn mcp_from_found(f: &crate::mcp::scan::FoundServer) -> crate::mcp::model::McpServer {
    let transport = Transport::parse(&f.transport);
    crate::mcp::model::McpServer {
        id: f.id.clone(),
        name: if f.name.is_empty() {
            f.id.clone()
        } else {
            f.name.clone()
        },
        transport,
        command: if transport == Transport::Stdio {
            f.command.clone()
        } else {
            String::new()
        },
        args: if transport == Transport::Stdio {
            f.args.clone()
        } else {
            Vec::new()
        },
        cwd: String::new(),
        url: if transport == Transport::Stdio {
            String::new()
        } else {
            f.url.clone()
        },
        headers: Default::default(),
        env: Default::default(),
        enabled: f.enabled,
        agents: Vec::new(),
        note: format!("从 {} 扫描", f.location),
    }
}

/// 在所有实盘扫描里找一个处于启用状态的 server 定义。
///
/// 参数：`id` server 标识。
/// 返回：找到时返回可探测的 McpServer；用于母版里没有的未受管条目。
fn find_scanned_mcp(id: &str) -> Option<crate::mcp::model::McpServer> {
    for scan in crate::mcp::scan::scan_all() {
        if let Some(f) = scan.servers.iter().find(|s| s.id == id && s.enabled) {
            return Some(mcp_from_found(f));
        }
    }
    None
}

/// 判断某条 MCP 的传输方式是否支持探测。
///
/// 参数：`transport` 从配置读到的协议字符串。
/// 返回：true 表示支持；stdio 启动本地进程，http 走 Streamable HTTP，
/// 旧式 sse 需要长连接事件流，当前不支持。
fn probeable(transport: &str) -> bool {
    matches!(Transport::parse(transport), Transport::Stdio | Transport::Http)
}

/// 探测一个 MCP server 的工具定义，按传输方式分派。
///
/// 参数：`server` 母版里的 server 定义。
/// 返回：(工具明细, 合计 token)；失败时返回 Err 说明原因。
/// 设计意图：stdio 和外层 http 分别有各自的连接方式，统一入口方便界面调用；
/// 未知传输返回明确说明，不猜协议。
fn run_probe(server: &crate::mcp::model::McpServer) -> Result<(Vec<PromptMcpTool>, u64), String> {
    match server.transport {
        Transport::Stdio => match run_stdio_probe(server, &[]) {
            Err(err) if needs_system_python_retry(&err) => {
                // uv 管理目录里的 Python 链接若被 Windows 判为不受信任装入点（os error 448），
                // 重试时强制只用系统 Python，绕开 managed 安装的目录遍历
                match run_stdio_probe(server, &[("UV_PYTHON_PREFERENCE", "only-system")]) {
                    Ok(v) => Ok(v),
                    Err(retry_err) => Err(format!("{err}；改用系统 Python 重试失败：{retry_err}")),
                }
            }
            other => other,
        },
        Transport::Http => run_http_probe(server),
        Transport::Sse => Err(
            "旧式 SSE 传输（sse）需要长连接事件流，当前只支持 stdio 和 http 探测".to_string(),
        ),
    }
}

/// 判断错误是否来自 uv 无法遍历它管理的 Python 目录。
fn needs_system_python_retry(err: &str) -> bool {
    err.contains("os error 448")
        || err.contains("不受信任的装入点")
        || err.contains("untrusted mount point")
}

/// 结束探测启动的子进程树。
///
/// 参数：`child` 顶层子进程。Windows 上 `cmd /c npx` 会再拉起 node，
/// 只结束顶层会留下占着管道的孤儿进程；用 taskkill /T 连同整棵树结束。
fn kill_probe_child(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let pid = child.id().to_string();
        let mut killer = crate::proc::new("taskkill");
        killer
            .args(["/PID", &pid, "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = killer.status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// 真启动一个 stdio MCP server，调 initialize + tools/list 拿工具定义。
///
/// 参数：`server` 母版里的 server 定义（command/args/env/cwd）；
///       `extra_env` 仅本次探测追加的环境变量（如 uv 的系统 Python 回退）。
/// 返回：(工具明细, 合计 token)；失败时返回 Err 说明原因（人话）。
/// 设计意图：**只启动一次、只读工具列表、用完即杀**。
/// 协议：MCP JSON-RPC over stdio，Content-Length 帧或换行分隔两种都接受
/// （多数 node/python server 用换行 JSON）。最长等 `PROBE_TIMEOUT_SECS` 秒，
/// 先发 initialize 拿响应再发 tools/list，失败时把子进程 stderr 末尾带进错误。
/// 命令复用正式注入的 Windows 包装规则，母版里写 `npx` 也能找到 `.cmd`。
fn run_stdio_probe(
    server: &crate::mcp::model::McpServer,
    extra_env: &[(&str, &str)],
) -> Result<(Vec<PromptMcpTool>, u64), String> {
    // 复用正式注入的命令包装（Windows 上 npx/node 等会包成 cmd /c）
    let wrapped = crate::mcp::inject::shared::transport_entry(server);
    let command = wrapped
        .get("command")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(&server.command)
        .to_string();
    let args: Vec<String> = wrapped
        .get("args")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_else(|| server.args.clone());
    let mut cmd = crate::proc::new(&expand_for_probe(&command));
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if !server.cwd.trim().is_empty() {
        cmd.current_dir(expand_for_probe(&server.cwd));
    }
    for (k, v) in &server.env {
        cmd.env(k, v);
    }
    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动失败：{e}（命令：{command} {}）", args.join(" ")))?;

    let Some(mut stdin) = child.stdin.take() else {
        kill_probe_child(&mut child);
        return Err("拿不到子进程 stdin".to_string());
    };
    let Some(stdout) = child.stdout.take() else {
        kill_probe_child(&mut child);
        return Err("拿不到子进程 stdout".to_string());
    };
    let stderr_pipe = child.stderr.take();
    // 单独线程持续读 stderr，避免日志多的 server 写满管道后卡住
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_string(&mut buf);
        }
        buf
    });
    // stdout 交给独立线程按行推送，主线程用 recv_timeout 真正执行超时上限；
    // 直接卡在 read_line 上时，deadline 检查永远走不到，卡死的 server 会拖住界面。
    let (line_tx, line_rx) = std::sync::mpsc::channel::<Result<String, String>>();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if line_tx.send(Ok(line)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = line_tx.send(Err(e.to_string()));
                    break;
                }
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(PROBE_TIMEOUT_SECS);

    let result = (|| -> Result<(Vec<PromptMcpTool>, u64), String> {
        // initialize
        let init_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "agentcenter-prompt-probe", "version": "0.1" }
            }
        });
        write_line(&mut stdin, &init_req.to_string())
            .map_err(|e| format!("写入 initialize 失败：{e}"))?;
        let init_resp = read_rpc_response(&line_rx, &deadline, 1)
            .map_err(|e| format!("initialize 无响应：{e}"))?;
        ensure_init_ok(&init_resp)?;

        // notifications/initialized（best-effort，有些 server 不认也不回）
        let notif = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        });
        let _ = write_line(&mut stdin, &notif.to_string());

        // tools/list
        let list_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        });
        write_line(&mut stdin, &list_req.to_string())
            .map_err(|e| format!("写入 tools/list 失败：{e}"))?;
        let list_resp = read_rpc_response(&line_rx, &deadline, 2)
            .map_err(|e| format!("tools/list 无响应：{e}"))?;
        parse_tools(&list_resp)
    })();

    kill_probe_child(&mut child);
    let stderr_text = stderr_handle.join().unwrap_or_default();
    match result {
        Ok(ok) => Ok(ok),
        Err(err) => {
            let chars: Vec<char> = stderr_text.trim().chars().collect();
            let tail: String = chars[chars.len().saturating_sub(400)..].iter().collect();
            if tail.is_empty() {
                Err(err)
            } else {
                Err(format!("{err}（子进程输出：{tail}）"))
            }
        }
    }
}

/// 通过 Streamable HTTP 调远程 MCP 的 initialize + tools/list。
///
/// 参数：`server` 母版里的远程 server（url 与可选 headers）。
/// 返回：(工具明细, 合计 token)；失败时返回 Err 说明原因。
/// 设计意图：现代 MCP Streamable HTTP 用单个 POST 端点，响应可能是 JSON
/// 也可能是 SSE 事件流；服务端返回的 `Mcp-Session-Id` 要带在后续请求上。
/// 全部请求共用 `PROBE_TIMEOUT_SECS` 秒超时，不跟随重定向也不执行外部命令。
fn run_http_probe(
    server: &crate::mcp::model::McpServer,
) -> Result<(Vec<PromptMcpTool>, u64), String> {
    let url = server.url.trim();
    if url.is_empty() {
        return Err("远程型缺少 url".to_string());
    }
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(PROBE_TIMEOUT_SECS))
        .timeout_connect(Duration::from_secs(5))
        .build();

    let init_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "agentcenter-prompt-probe", "version": "0.1" }
        }
    });
    let init_resp = http_post(&agent, url, &server.headers, None, None, &init_req)
        .map_err(|e| format!("initialize 失败：{e}"))?;
    let session = init_resp.header("mcp-session-id").map(str::to_string);
    let init_val = read_http_response(init_resp, 1)
        .map_err(|e| format!("initialize 无响应：{e}"))?;
    ensure_init_ok(&init_val)?;
    let protocol = init_val
        .pointer("/result/protocolVersion")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("2024-11-05")
        .to_string();

    // notifications/initialized 是通知，不要求响应；兼容那些不校验它的服务端，
    // 失败不影响后面的 tools/list，最终结果由 tools/list 决定。
    let notif = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized",
        "params": {}
    });
    let _ = http_post(
        &agent,
        url,
        &server.headers,
        session.as_deref(),
        Some(protocol.as_str()),
        &notif,
    );

    let list_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    });
    let list_resp = http_post(
        &agent,
        url,
        &server.headers,
        session.as_deref(),
        Some(protocol.as_str()),
        &list_req,
    )
    .map_err(|e| format!("tools/list 失败：{e}"))?;
    let list_val = read_http_response(list_resp, 2)
        .map_err(|e| format!("tools/list 无响应：{e}"))?;
    parse_tools(&list_val)
}

/// 确认 initialize 响应里没有 JSON-RPC 错误，避免后续报看不懂的错。
fn ensure_init_ok(resp: &serde_json::Value) -> Result<(), String> {
    if resp.get("result").is_some() {
        return Ok(());
    }
    let err = resp
        .get("error")
        .map(|e| e.to_string())
        .unwrap_or_else(|| "响应里没有 result".to_string());
    Err(format!("initialize 返回错误：{err}"))
}

/// 向远程 MCP 端点 POST 一条 JSON-RPC 消息。
///
/// 参数：`agent` 带超时的 ureq 客户端；`url` 端点；`headers` 母版里的请求头；
/// `session` 初始化响应的会话 id；`protocol` 协商后的协议版本；`body` JSON-RPC 消息。
/// 返回：成功响应；HTTP 状态错误带上响应正文，传输错误带上原因。
fn http_post(
    agent: &ureq::Agent,
    url: &str,
    headers: &BTreeMap<String, String>,
    session: Option<&str>,
    protocol: Option<&str>,
    body: &serde_json::Value,
) -> Result<ureq::Response, String> {
    let mut req = agent
        .post(url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json, text/event-stream");
    for (k, v) in headers {
        req = req.set(k, v);
    }
    if let Some(sid) = session {
        req = req.set("Mcp-Session-Id", sid);
    }
    if let Some(ver) = protocol {
        req = req.set("MCP-Protocol-Version", ver);
    }
    match req.send_string(&body.to_string()) {
        Ok(resp) => Ok(resp),
        Err(ureq::Error::Status(code, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            Err(format!("HTTP {code}：{}", body.trim()))
        }
        Err(e) => Err(format!("请求失败：{e}")),
    }
}

/// 读取远程 MCP 响应，兼容普通 JSON 和 SSE 事件流。
///
/// 参数：`resp` HTTP 响应；`want_id` 要等待的 JSON-RPC id。
/// 返回：匹配 id 的响应 JSON；流结束仍找不到或解析失败时返回说明。
/// 设计意图：许多远程 MCP 服务端用 `text/event-stream` 回复单个 POST，
/// 找到目标 id 后立刻返回，不等长连接关闭，避免白等超时。
fn read_http_response(resp: ureq::Response, want_id: u64) -> Result<serde_json::Value, String> {
    let is_sse = resp.content_type().to_ascii_lowercase().contains("text/event-stream");
    if !is_sse {
        let text = resp
            .into_string()
            .map_err(|e| format!("读取响应失败：{e}"))?;
        let value: serde_json::Value = serde_json::from_str(text.trim())
            .map_err(|e| format!("响应不是合法 JSON：{e}（{}）", text.trim().chars().take(200).collect::<String>()))?;
        return if response_matches(&value, want_id) {
            Ok(value)
        } else {
            Err(format!("响应 id 不是 {want_id}：{value}"))
        };
    }

    let mut reader = BufReader::new(resp.into_reader());
    let mut line = String::new();
    let mut data: Vec<String> = Vec::new();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("读取 SSE 失败：{e}"))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if !data.is_empty() {
                let payload = data.join("\n");
                data.clear();
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload) {
                    if response_matches(&value, want_id) {
                        return Ok(value);
                    }
                }
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("data:") {
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            data.push(rest.to_string());
            // 单行 JSON 事件常见，解析成功就立刻返回，不依赖必须收到空行
            let payload = data.join("\n");
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload) {
                data.clear();
                if response_matches(&value, want_id) {
                    return Ok(value);
                }
            }
        }
    }
    if !data.is_empty() {
        let payload = data.join("\n");
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload) {
            if response_matches(&value, want_id) {
                return Ok(value);
            }
        }
    }
    Err(format!("SSE 响应里没有 id={want_id} 的结果"))
}

/// JSON-RPC 响应是否对应指定的请求 id。
fn response_matches(value: &serde_json::Value, want_id: u64) -> bool {
    value.get("id").and_then(serde_json::Value::as_u64) == Some(want_id)
}

/// 从 tools/list 响应里取出工具清单和估算 token 合计。
///
/// 参数：`list_resp` JSON-RPC 响应；返回：(工具明细, 合计)；
/// 没有 tools 数组时返回响应里的 JSON-RPC 错误说明。
fn parse_tools(
    list_resp: &serde_json::Value,
) -> Result<(Vec<PromptMcpTool>, u64), String> {
    let tools_arr = list_resp
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(|t| t.as_array())
        .ok_or_else(|| {
            let err = list_resp
                .get("error")
                .map(|e| e.to_string())
                .unwrap_or_else(|| "响应里没有 tools 数组".to_string());
            format!("tools/list 返回错误：{err}")
        })?;

    let mut tools = Vec::new();
    let mut total = 0u64;
    for t in tools_arr {
        let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let desc = t.get("description").and_then(|v| v.as_str()).unwrap_or("");
        let schema_text = t
            .get("inputSchema")
            .map(|s| s.to_string())
            .unwrap_or_default();
        // description 部分 = name + description；schema 部分 = 参数 schema JSON
        let description_tokens = estimate_tokens(&format!("{name} {desc}"));
        let schema_tokens = estimate_tokens(&schema_text);
        let tool_total = description_tokens + schema_tokens;
        total += tool_total;
        tools.push(PromptMcpTool {
            name,
            description_tokens,
            schema_tokens,
            total_tokens: tool_total,
        });
    }
    tools.sort_by(|a, b| b.total_tokens.cmp(&a.total_tokens).then(a.name.cmp(&b.name)));
    Ok((tools, total))
}

/// 把 `~` 路径展开成绝对路径（探测命令和 cwd 都可能写 `~`）。
///
/// 参数：`s` 原始字符串。
/// 返回：展开后的路径字符串。
fn expand_for_probe(s: &str) -> String {
    expand_tilde(s).to_string_lossy().to_string()
}

/// 往子进程 stdin 写一行 JSON 并刷盘。
///
/// 参数：`w` stdin 句柄；`line` 一行 JSON。
/// 返回：IO 错误转字符串。
fn write_line(w: &mut impl Write, line: &str) -> Result<(), String> {
    w.write_all(line.as_bytes())
        .and_then(|_| w.write_all(b"\n"))
        .and_then(|_| w.flush())
        .map_err(|e| e.to_string())
}

/// 从 stdio 子进程的响应里取目标 JSON-RPC 结果。
///
/// 参数：`lines` stdout 行通道；`deadline` 截止时间；`want_id` 要等的 id。
/// 返回：解析好的响应 JSON，或超时/退出/解析错误。
/// 同时支持两种帧：Content-Length 头加正文，以及直接换行 JSON。
/// 用 recv_timeout 控制等待，server 不回话时不会无限卡住。
fn read_rpc_response(
    lines: &std::sync::mpsc::Receiver<Result<String, String>>,
    deadline: &Instant,
    want_id: u64,
) -> Result<serde_json::Value, String> {
    let mut content_length: Option<usize> = None;
    let mut body: Vec<u8> = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!("超时（{PROBE_TIMEOUT_SECS} 秒内没有完整响应）"));
        }
        let line = match lines.recv_timeout(remaining) {
            Ok(Ok(line)) => line,
            Ok(Err(e)) => return Err(format!("读取响应失败：{e}")),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                return Err(format!("超时（{PROBE_TIMEOUT_SECS} 秒内没有完整响应）"))
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err("子进程已退出，没有返回响应".to_string())
            }
        };
        if let Some(len) = content_length {
            // Content-Length 头后的空行不算正文
            if body.is_empty() && line.trim().is_empty() {
                continue;
            }
            body.extend_from_slice(line.as_bytes());
            if body.len() >= len {
                let payload = body[..len].to_vec();
                content_length = None;
                body.clear();
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&payload) {
                    let id_ok = v.get("id").and_then(|x| x.as_u64()) == Some(want_id);
                    if id_ok || v.get("method").is_none() && v.get("result").is_some() {
                        return Ok(v);
                    }
                }
            }
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("content-length:") {
            if let Ok(len) = rest.trim().parse::<usize>() {
                content_length = Some(len);
            }
            continue;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let id_ok = v.get("id").and_then(|x| x.as_u64()) == Some(want_id);
            if id_ok || v.get("method").is_none() && v.get("result").is_some() {
                return Ok(v);
            }
        }
    }
}

/// 一条已缓存的探测结果（`~/.agents/prompt-probe-cache.json` 的条目）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProbeCacheEntry {
    /// 探测时母版配置的指纹。指纹对不上 = 配置改过，缓存作废
    pub fingerprint: String,
    /// 探测完成时间，ISO 8601 UTC
    pub probed_at: String,
    pub tool_count: u64,
    pub probed_tokens: u64,
    pub tools: Vec<PromptMcpTool>,
}

/// 缓存文件：server id → 条目。
type ProbeCache = BTreeMap<String, ProbeCacheEntry>;

/// 一条 server 配置的指纹：决定工具定义来源的那部分（command/args/env/cwd/url）。
///
/// 参数：`server` 母版里的 server。
/// 返回：sha256 十六进制串。
/// 设计意图：env 的值也进指纹 —— 换 key 可能换端点，工具列表可能跟着变。
/// name/note/分配关系不进指纹，改备注不失效缓存。
/// 与内部缓存结构同文件定义，serde 字段名走 camelCase 保持文件可读。
fn server_fingerprint(server: &crate::mcp::model::McpServer) -> String {
    let mut env_sorted: Vec<(&String, &String)> = server.env.iter().collect();
    env_sorted.sort_by(|a, b| a.0.cmp(b.0));
    let mut headers_sorted: Vec<(&String, &String)> = server.headers.iter().collect();
    headers_sorted.sort_by(|a, b| a.0.cmp(b.0));
    let mut parts = format!(
        "{}\n{}\n{}\n{}\n{}\n",
        server.transport.as_str(),
        server.command,
        server.args.join("\u{1f}"),
        server.cwd,
        server.url,
    );
    for (k, v) in env_sorted {
        parts.push_str(k);
        parts.push('\u{1f}');
        parts.push_str(v);
        parts.push('\n');
    }
    for (k, v) in headers_sorted {
        parts.push_str(k);
        parts.push('\u{1f}');
        parts.push_str(v);
        parts.push('\n');
    }
    crate::link::sha256_bytes(parts.as_bytes())
}

/// 缓存文件的路径：`~/.agents/prompt-probe-cache.json`。
fn probe_cache_path() -> PathBuf {
    crate::providers::store::home_dir()
        .join(".agents")
        .join("prompt-probe-cache.json")
}

/// 读缓存。文件不存在或损坏都返回空表（当作没探过，不让坏文件堵住页面）。
fn load_probe_cache() -> ProbeCache {
    let p = probe_cache_path();
    let Ok(text) = std::fs::read_to_string(&p) else {
        return BTreeMap::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

/// 把一条新探测结果合并进缓存并写回。写失败只记到 stderr，不影响本次返回。
///
/// 参数：`server_id` / `fingerprint` / `probed_at` / 工具明细与合计。
fn store_probe_cache(
    server_id: &str,
    fingerprint: &str,
    probed_at: &str,
    tools: &[PromptMcpTool],
    total: u64,
) {
    let mut cache = load_probe_cache();
    cache.insert(
        server_id.to_string(),
        ProbeCacheEntry {
            fingerprint: fingerprint.to_string(),
            probed_at: probed_at.to_string(),
            tool_count: tools.len() as u64,
            probed_tokens: total,
            tools: tools.to_vec(),
        },
    );
    let p = probe_cache_path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match serde_json::to_string_pretty(&cache) {
        Ok(text) => {
            if let Err(e) = std::fs::write(&p, text) {
                eprintln!("[prompt_usage] 写探测缓存失败：{e}");
            }
        }
        Err(e) => eprintln!("[prompt_usage] 序列化探测缓存失败：{e}"),
    }
}

/// 探测单个 MCP server 的工具定义占用。
///
/// 参数：`server_id` 母版里的 server id。
/// 返回：`PromptMcpProbe`。
/// 设计意图：入口给界面「探测」按钮。只认母版里的定义 ——
/// 实盘扫到但母版没有的 server 没有 command 上下文，探测不了，
/// 回 failed 说明原因。旧式 sse 回 unsupported，远程 http 走 Streamable HTTP 探测。
/// 先查缓存：指纹命中直接返回缓存结果（`source = "cache"`），不再探测；
/// 没命中才真探测，成功后落缓存（`source = "fresh"`）。
/// 探测是同步阻塞（启动进程或等远端响应，最多 `PROBE_TIMEOUT_SECS` 秒），调用方要在阻塞线程里跑，
/// 别占 IPC 线程。超时上限写在 `PROBE_TIMEOUT_SECS` 里，再慢的 server 也会回来。
pub fn probe_one(server_id: &str) -> PromptMcpProbe {
    let masters = match crate::mcp::store::load() {
        Ok(m) => m,
        Err(e) => {
            return PromptMcpProbe {
                id: server_id.to_string(),
                status: "failed".to_string(),
                source: String::new(),
                probed_at: String::new(),
                error: format!("读母版失败：{e}"),
                tool_count: 0,
                probed_tokens: 0,
                tools: Vec::new(),
            }
        }
    };
    // 母版里没有时回退到实盘扫描定义，让未受管的 MCP 也能探测
    let scanned = if masters.iter().any(|s| s.id == server_id) {
        None
    } else {
        find_scanned_mcp(server_id)
    };
    let Some(server) = masters.iter().find(|s| s.id == server_id).or(scanned.as_ref()) else {
        return PromptMcpProbe {
            id: server_id.to_string(),
            status: "failed".to_string(),
            source: String::new(),
            probed_at: String::new(),
            error: format!("母版和实盘配置里都没有 server：{server_id}"),
            tool_count: 0,
            probed_tokens: 0,
            tools: Vec::new(),
        };
    };
    if !probeable(server.transport.as_str()) {
        return PromptMcpProbe {
            id: server_id.to_string(),
            status: "unsupported".to_string(),
            source: String::new(),
            probed_at: String::new(),
            error: format!(
                "旧式 SSE 传输（{}）需要长连接事件流，暂不支持工具探测",
                server.transport.as_str()
            ),
            tool_count: 0,
            probed_tokens: 0,
            tools: Vec::new(),
        };
    }

    let fingerprint = server_fingerprint(server);

    // 缓存命中：指纹对得上就直接返回，不启动进程（`source = "cache"`）。
    // 界面上的「重新探测」按钮需要先绕过缓存再启动 —— 前端单独处理：
    // 它调 probe 时如果返回 cache，会提示用户「已是缓存结果」而不是假装重探了。
    let cache = load_probe_cache();
    if let Some(entry) = cache.get(server_id) {
        if entry.fingerprint == fingerprint {
            return PromptMcpProbe {
                id: server_id.to_string(),
                status: "ok".to_string(),
                source: "cache".to_string(),
                probed_at: entry.probed_at.clone(),
                error: String::new(),
                tool_count: entry.tool_count,
                probed_tokens: entry.probed_tokens,
                tools: entry.tools.clone(),
            };
        }
    }

    match run_probe(server) {
        Ok((tools, total)) => {
            let count = tools.len() as u64;
            let probed_at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
            store_probe_cache(server_id, &fingerprint, &probed_at, &tools, total);
            PromptMcpProbe {
                id: server_id.to_string(),
                status: "ok".to_string(),
                source: "fresh".to_string(),
                probed_at,
                error: String::new(),
                tool_count: count,
                probed_tokens: total,
                tools,
            }
        }
        Err(e) => PromptMcpProbe {
            id: server_id.to_string(),
            status: "failed".to_string(),
            source: String::new(),
            probed_at: String::new(),
            error: e,
            tool_count: 0,
            probed_tokens: 0,
            tools: Vec::new(),
        },
    }
}

/// 拼齐全部 agent 的占用报告。
///
/// 参数：无。读盘在内部完成。
/// 返回：整页报告。
/// 设计意图：一次读盘拼齐全部 agent，界面一打开就能横向对比。
/// AGENTS.md 部分直接复用 `doc::list_agent_docs()`（已算好字节和合成状态），
/// 这里只补 token 估算与通用/专用拆分；skill 部分走自己的 `collect_skills`；
/// MCP 走 母版分配 ∪ 实盘扫到的启用集合，并按探测缓存回填已探测的数字。
/// 本函数本身不写文件（缓存只在 `probe_one` 成功时写入）。
pub fn build_report() -> PromptUsageReport {
    let cfg = crate::config::Config::load().unwrap_or_default();
    let docs = crate::doc::list_agent_docs();
    let masters = crate::mcp::store::load().unwrap_or_default();
    let scans = crate::mcp::scan::scan_all();
    let cache = load_probe_cache();

    // 通用母版文本只读一次，各 agent 拆分时复用。
    // 报告顶上那两个数说的是母版本身的体量，按原文算
    let common_path = crate::doc::doc_path();
    let common_text = std::fs::read_to_string(&common_path).unwrap_or_default();
    let common_tokens = estimate_tokens(&common_text);
    let common_bytes = common_text.len() as u64;

    // 母版带 § 标签时，每个 agent 实际读到的通用部分是按段过滤后的内容，
    // 和原文不一样长，各 agent 的占用要按它真正读到的算
    let doc_master = crate::doc::Master::load();

    let mut agents_out: Vec<PromptAgentUsage> = Vec::new();

    for agent in crate::agents::all() {
        let agent_id = agent.id();
        let installed = agent.installed();
        let doc_entry = docs.iter().find(|d| d.agent == agent_id);

        // 这个 agent 读到的通用部分：过滤后的内容；没有标签或标签写错时退回原文
        let agent_common = match doc_master.common_for(agent_id) {
            crate::doc::Common::Filtered(text) => text,
            _ => common_text.clone(),
        };

        // ---- 指令文档 ----
        let (doc_tokens, doc_bytes, doc_path_str, has_specific, specific_tokens) =
            if let Some(d) = doc_entry {
                let common_tok = estimate_tokens(&agent_common);
                let specific_tok = if d.specific_exists {
                    let sp = crate::doc::specific_path(agent_id);
                    let st = std::fs::read_to_string(&sp).unwrap_or_default();
                    estimate_tokens(&st)
                } else {
                    0
                };
                // 合成产物字节数在 doc_entry.bytes 里（通用+专用拼好后）
                // token 按最终内容估算：无专用时 = 通用；有专用时重新拼更准
                let total_tok = if d.specific_exists {
                    let sp = crate::doc::specific_path(agent_id);
                    let st = std::fs::read_to_string(&sp).unwrap_or_default();
                    let merged = format!(
                        "{}\n\n{}\n",
                        agent_common.trim_end(),
                        st.trim_start()
                    );
                    estimate_tokens(&merged)
                } else {
                    common_tok
                };
                (
                    total_tok,
                    d.bytes,
                    d.target.clone(),
                    d.specific_exists,
                    specific_tok,
                )
            } else {
                // 没有指令文件的 agent（WorkBuddy 那套多文件、Qoder 工作区级等）
                (0, 0, String::new(), false, 0)
            };

        // ---- skill ----
        let (skills, skill_note) = collect_skills(agent.as_ref(), &cfg);
        let skills_constant: u64 = skills.iter().map(|s| s.constant_tokens).sum();

        // ---- MCP ----
        let mcp_list = collect_mcp_for_agent(agent_id, &masters, &scans, &cache);
        let mcp_config: u64 = mcp_list
            .iter()
            .filter(|m| m.enabled)
            .map(|m| m.config_tokens)
            .sum();
        let has_probed = mcp_list.iter().any(|m| m.probe_status == "ok");

        let total = doc_tokens + skills_constant + mcp_config;

        // ---- 说明 ----
        let mut notes: Vec<String> = Vec::new();
        if !installed {
            notes.push("未安装，以下数字为装上后的预估占用".to_string());
        }
        if doc_entry.is_none() {
            notes.push("没有单一全局指令文件（多文件或工作区级），文档占用记 0".to_string());
        }
        if !skill_note.is_empty() {
            notes.push(skill_note);
        }
        if agent.reads_shared_skills() {
            notes.push("原生读共享技能目录 ~/.agents/skills，列表已按使用范围规则展开".to_string());
        }

        agents_out.push(PromptAgentUsage {
            agent: agent_id.to_string(),
            label: agent.label().to_string(),
            installed,
            doc_tokens,
            doc_bytes,
            doc_path: doc_path_str,
            has_specific,
            // 这个 agent 的通用部分：母版带标签时是它看得到的那几段
            common_tokens: if doc_entry.is_some() {
                estimate_tokens(&agent_common)
            } else {
                0
            },
            specific_tokens,
            skills,
            mcp: mcp_list,
            total_constant_tokens: total,
            skills_constant_tokens: skills_constant,
            mcp_config_tokens: mcp_config,
            has_probed_mcp: has_probed,
            note: notes.join("；"),
        });
    }

    PromptUsageReport {
        agents: agents_out,
        common_tokens,
        common_bytes,
        method: METHOD_TEXT.to_string(),
    }
}

/// 单元测试：估算公式的几个关键点。
#[cfg(test)]
mod tests {
    use super::*;

    /// 英文按 4 字符 1 token、中文按字算、混排分别累加。
    #[test]
    fn estimate_mixed() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcdefgh"), 2);
        assert_eq!(estimate_tokens("你好世界"), 4);
        // 4 个 ASCII（1 token）+ 2 个汉字（2 token）
        assert_eq!(estimate_tokens("abcd你好"), 3);
    }

    /// 字节版估算对纯 ASCII 和纯中文都给出合理结果。
    #[test]
    fn estimate_bytes_basic() {
        assert_eq!(estimate_bytes(b"abcdefgh"), 2);
        assert_eq!(estimate_bytes("你好".as_bytes()), 2);
    }

    /// BOM 开头的 SKILL.md 也要能读出 description。
    #[test]
    fn bom_frontmatter_description() {
        let dir = std::env::temp_dir().join("agentcenter").join(format!(
            "prompt-usage-bom-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let md = dir.join("SKILL.md");
        std::fs::write(
            &md,
            "\u{feff}---\nname: demo\ndescription: 带 BOM 的描述\n---\n",
        )
        .unwrap();
        assert_eq!(read_skill_description(&md), "带 BOM 的描述");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// stdio 响应读取支持 Content-Length 帧，也支持超时返回。
    #[test]
    fn rpc_reader_handles_content_length_and_timeout() {
        let payload = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[]}}"#;
        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        tx.send(Ok(format!("Content-Length: {}\r\n\r\n", payload.len())))
            .unwrap();
        tx.send(Ok(payload.to_string())).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        let value = read_rpc_response(&rx, &deadline, 2).unwrap();
        assert_eq!(value.get("id").and_then(|v| v.as_u64()), Some(2));

        let (_idle_tx, idle_rx) = std::sync::mpsc::channel::<Result<String, String>>();
        let deadline = Instant::now() + Duration::from_millis(50);
        let err = read_rpc_response(&idle_rx, &deadline, 1).unwrap_err();
        assert!(err.contains("超时"), "{err}");
    }
}
