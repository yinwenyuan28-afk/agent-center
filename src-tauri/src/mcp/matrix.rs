//! MCP 分配矩阵：server 池 × agent 的勾选关系。
//!
//! 这是用户真正想要的核心视图——不是「同步」，而是
//! 「我配好的所有 MCP server 里，每个 agent 启用哪些」。
//!
//! 数据来源有两部分：
//! - **分配关系**存在母版每个 server 的 `agents` 字段里
//! - **池子**是母版里的全部 server
//!
//! 每一行还带每个 agent 的实际状态（来自 `diff::classify` 扫描结果），
//! 让界面能区分「母版已分配且配置已生效」和「母版分配了但还没应用」。
//!
//! **列来自 `agents::all()` 里支持 MCP 注入的那些**，
//! 这个模块不再自己维护 agent 清单。

use super::model::{McpServer, Transport};
use super::scan::{self, FoundServer, McpAgentScan};
use crate::agents;
use crate::providers::safe_write::{hash_bytes, hash_file};
use crate::types::McpImportPreview;
use std::collections::{BTreeMap, BTreeSet};
// 这三个结构定义在 types.rs 里，和前端契约一一对应；
// 这里 pub use 出去，让 commands 能通过 mcp::matrix::McpMatrix 引用
pub use crate::types::{AgentColumn, MatrixRow, McpMatrix};

/// 构建分配矩阵。
pub fn build() -> anyhow::Result<McpMatrix> {
    let servers = super::store::load()?;
    let scans = scan::scan_all();

    // 每个 agent 是否可用。优先用扫描结果里的 present，
    // 扫描不到（如未声明 mcp 能力）就看配置文件在不在。
    let columns: Vec<AgentColumn> = agents::mcp_capable()
        .iter()
        .map(|a| {
            let id = a.id();
            let scan = scans.iter().find(|s| s.agent == id);
            let available = scan.map(|s| s.present).unwrap_or_else(|| a.mcp_ready());
            let note = scan
                .and_then(|s| s.unsupported_reason.clone())
                .unwrap_or_default();
            AgentColumn {
                agent: id.to_string(),
                label: a.label().to_string(),
                available,
                note,
                single_slot: a.single_slot(),
                supported_kinds: a
                    .supported_kinds()
                    .iter()
                    .map(|k| k.as_str().to_string())
                    .collect(),
            }
        })
        .collect();

    let empty = servers.is_empty();

    let rows: Vec<MatrixRow> = servers
        .iter()
        .map(|s: &McpServer| MatrixRow {
            id: s.id.clone(),
            name: s.display_name().to_string(),
            transport: s.transport.as_str().to_string(),
            target: if s.is_remote() {
                s.url.clone()
            } else {
                format!("{} {}", s.command, s.args.join(" "))
                    .trim()
                    .to_string()
            },
            enabled: s.enabled,
            assigned: s.agents.clone(),
            // 每个 agent 一格的实际情况：配置里一致 / 缺失 / 内容不同 / 多出来
            states: columns
                .iter()
                .filter_map(|col| {
                    let scan = scans.iter().find(|sc| sc.agent == col.agent);
                    let state = super::diff::classify(s, &col.agent, scan);
                    let code = state.code()?;
                    Some(crate::types::McpCellState {
                        agent: col.agent.clone(),
                        state: code.to_string(),
                        detail: state.detail(),
                    })
                })
                .collect(),
            note: s.note.clone(),
        })
        .collect();

    Ok(McpMatrix {
        columns,
        rows,
        empty,
    })
}

/// 设置某个 server 在某个 agent 的启用状态。
///
/// 这是矩阵格子点击的处理：勾选就往 `agents` 里加，取消就移除。
/// **只改母版**，不碰 agent 配置——要生效需再执行注入。
pub fn set_assignment(server_id: &str, agent: &str, on: bool) -> anyhow::Result<()> {
    let mut servers = super::store::load()?;

    let Some(s) = servers.iter_mut().find(|s| s.id == server_id) else {
        anyhow::bail!("母版里没有 server：{server_id}");
    };

    if on {
        if !s.agents.iter().any(|a| a == agent) {
            s.agents.push(agent.to_string());
        }
    } else {
        s.agents.retain(|a| a != agent);
    }

    super::store::save(&servers)
}

/// 批量设置：把某个 server 的分配列表整体替换。
///
/// 界面上一行有多个勾选框，一次保存整行的分配关系更可靠，
/// 避免多次单点写入造成中间态。
pub fn set_row(server_id: &str, agents: &[String]) -> anyhow::Result<()> {
    let mut servers = super::store::load()?;

    let Some(s) = servers.iter_mut().find(|s| s.id == server_id) else {
        anyhow::bail!("母版里没有 server：{server_id}");
    };

    // 去重并过滤掉不认识的 agent 名
    let known: Vec<&'static str> = agents::mcp_capable().iter().map(|a| a.id()).collect();
    let mut clean: Vec<String> = Vec::new();
    for a in agents {
        if known.contains(&a.as_str()) && !clean.contains(a) {
            clean.push(a.clone());
        }
    }

    s.agents = clean;
    super::store::save(&servers)
}

/// 一次导入的结果。
///
/// 分开记录新增、连接配置更新、分配合并和冲突，界面和 CLI 才能说明
/// 同名 server 到底被改了什么、为什么没改。
#[derive(Debug, Default)]
pub struct ImportReport {
    /// 母版里新增的 server id
    pub added: Vec<String>,
    /// 已存在 server 的连接配置更新说明
    pub updated: Vec<String>,
    /// 已存在 server 合并分配关系的说明
    pub assigned: Vec<String>,
    /// 当前配置里已不存在、从母版移除的分配说明
    pub removed: Vec<String>,
    /// 多个来源配置不一致、保留母版原值的说明
    pub conflicts: Vec<String>,
}

impl ImportReport {
    /// 本次是否改动了母版（有新增、更新或分配变化）。
    ///
    /// 冲突只提示不改写，所以不计入。
    pub fn changed(&self) -> bool {
        !self.added.is_empty()
            || !self.updated.is_empty()
            || !self.assigned.is_empty()
            || !self.removed.is_empty()
    }

    /// 生成给界面和 CLI 的纯文本摘要。
    pub fn summary(&self) -> String {
        let mut lines = Vec::new();
        if !self.added.is_empty() {
            lines.push(format!(
                "新增 {} 个 server：{}",
                self.added.len(),
                self.added.join(", ")
            ));
        }
        lines.extend(self.updated.iter().cloned());
        lines.extend(self.assigned.iter().cloned());
        lines.extend(self.removed.iter().cloned());
        lines.extend(self.conflicts.iter().cloned());
        if lines.is_empty() {
            "没有可导入或更新的 server".to_string()
        } else {
            lines.join("\n")
        }
    }
}

/// 判断「同名 server 是否同一份连接配置」用的归一化形态。
///
/// stdio 的 command 还原到最内层，和 diff 保持一致：Windows 上
/// `cmd /c npx` 与 `npx` 是同一份配置，不能因此被当成冲突。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Connection {
    Stdio { command: String, args: Vec<String> },
    Remote { transport: Transport, url: String },
}

/// 把扫描到的 server 归一化成连接配置。
fn connection_of_found(f: &FoundServer) -> Connection {
    let transport = Transport::parse(&f.transport);
    match transport {
        Transport::Stdio => {
            let (command, args) = super::diff::unwrap_cmd(&f.command, &f.args);
            Connection::Stdio {
                command: command.trim().to_string(),
                args,
            }
        }
        _ => Connection::Remote {
            transport,
            url: f.url.trim().to_string(),
        },
    }
}

/// 把母版里的 server 归一化成连接配置。
fn connection_of_master(m: &McpServer) -> Connection {
    match m.transport {
        Transport::Stdio => {
            let (command, args) = super::diff::unwrap_cmd(&m.command, &m.args);
            Connection::Stdio {
                command: command.trim().to_string(),
                args,
            }
        }
        transport => Connection::Remote {
            transport,
            url: m.url.trim().to_string(),
        },
    }
}

/// 把连接配置翻译成面板和日志里能认出的短文本。
fn describe_connection(c: &Connection) -> String {
    match c {
        Connection::Stdio { command, args } => {
            format!("stdio {command} {}", args.join(" ")).trim().to_string()
        }
        Connection::Remote { transport, url } => format!("{} {url}", transport.as_str()),
    }
}

/// 用扫描结果更新母版里同名 server 的连接字段。
///
/// 只替换传输协议、命令、参数和地址；name、env、headers 等不去猜，
/// 扫描结果里也没有这些字段，保留母版里可能手工维护的值。
fn apply_connection(m: &mut McpServer, f: &FoundServer) {
    let transport = Transport::parse(&f.transport);
    m.transport = transport;
    match transport {
        Transport::Stdio => {
            m.command = f.command.clone();
            m.args = f.args.clone();
            m.url.clear();
        }
        Transport::Sse | Transport::Http => {
            m.url = f.url.clone();
            // 换成远程型后旧的 stdio 字段已经无效，清掉避免误导
            m.command.clear();
            m.args.clear();
            m.cwd.clear();
        }
    }
    if m.name.trim().is_empty() && !f.name.trim().is_empty() {
        m.name = f.name.clone();
    }
}

/// 按 id 汇总所有扫描结果，跳过未启用条目和 WorkBuddy 市场连接器。
fn group_sources(scans: &[McpAgentScan]) -> BTreeMap<String, Vec<(String, FoundServer)>> {
    let mut groups: BTreeMap<String, Vec<(String, FoundServer)>> = BTreeMap::new();
    for scan in scans {
        for f in &scan.servers {
            if f.id.starts_with("connector:") || !f.enabled {
                continue;
            }
            groups
                .entry(f.id.clone())
                .or_default()
                .push((scan.agent.clone(), f.clone()));
        }
    }
    groups
}

/// 把同一 id 的多个来源按连接配置去重，保留每个配置来自哪些 agent。
fn distinct_connections(sources: &[(String, FoundServer)]) -> Vec<(Connection, Vec<String>)> {
    let mut out: Vec<(Connection, Vec<String>)> = Vec::new();
    for (agent, f) in sources {
        let conn = connection_of_found(f);
        if let Some((_, agents)) = out.iter_mut().find(|(c, _)| *c == conn) {
            if !agents.iter().any(|a| a == agent) {
                agents.push(agent.clone());
            }
        } else {
            out.push((conn, vec![agent.clone()]));
        }
    }
    out
}

/// 冲突提示里的来源明细，例如 `claude: stdio old.exe；zcode: http http://...`。
fn describe_conflicts(distinct: &[(Connection, Vec<String>)]) -> String {
    distinct
        .iter()
        .map(|(conn, agents)| format!("{}: {}", agents.join("、"), describe_connection(conn)))
        .collect::<Vec<_>>()
        .join("；")
}

/// 纯逻辑的导入：把扫描结果同步进给定的母版列表，返回改动报告。
///
/// 规则：
/// - 池子里没有的 id：新建，并记录所有出现过且启用的 agent
/// - 已存在的 id：始终合并 agent 分配；如果所有来源连接配置一致且
///   与母版不同，就用它更新母版的连接字段
/// - 多个来源配置不一致：保留母版原值，报告冲突，避免任选一份覆盖
/// - 已存在且母版启用的 server：对配置文件存在的 agent，当前配置里没有
///   启用它时移除母版里的分配，让母版与真实配置一致
/// - 配置文件不存在（未安装或还没初始化）的 agent 保留原分配，避免丢意图
///
/// 拆出纯函数是为了测试不依赖真实家目录。
pub fn import_from_scans(master: &mut Vec<McpServer>, scans: &[McpAgentScan]) -> ImportReport {
    let mut report = ImportReport::default();
    let groups = group_sources(scans);
    // 只对确实读到配置文件的 agent 做「配置里没有就移除分配」；
    // 未安装 / 还没建配置的 agent 无法判断，保留母版里原有分配。
    let present_agents: BTreeSet<&str> = scans
        .iter()
        .filter(|s| s.present)
        .map(|s| s.agent.as_str())
        .collect();

    for (id, sources) in &groups {
        let distinct = distinct_connections(sources);

        if let Some(existing) = master.iter_mut().find(|s| s.id.as_str() == id.as_str()) {
            // 已存在：先合并分配关系。之前的实现只在有新增 id 时保存，
            // 导致「只合并分配」的导入结果丢失，这里用 report.changed() 判断写盘。
            for (agent, _) in sources {
                if !existing.agents.iter().any(|a| a == agent) {
                    existing.agents.push(agent.clone());
                    report.assigned.push(format!("{id} 分配加入 {agent}"));
                }
            }

            if distinct.len() == 1 {
                let (conn, src_agents) = &distinct[0];
                let before = connection_of_master(existing);
                if before != *conn {
                    let before_text = describe_connection(&before);
                    apply_connection(existing, &sources[0].1);
                    report.updated.push(format!(
                        "{id} 连接配置以 {} 为准（{} → {}）",
                        src_agents.join("、"),
                        before_text,
                        describe_connection(conn)
                    ));
                }
            } else {
                report.conflicts.push(format!(
                    "{id} 的多个来源配置不一致（{}），保留母版原值，请手动编辑",
                    describe_conflicts(&distinct)
                ));
            }
        } else {
            // 新建：从第一个来源还原连接配置，分配记录所有出现过的 agent
            let first = &sources[0].1;
            let transport = Transport::parse(&first.transport);
            let mut agents: Vec<String> = Vec::new();
            for (agent, _) in sources {
                if !agents.iter().any(|a| a == agent) {
                    agents.push(agent.clone());
                }
            }

            master.push(McpServer {
                id: id.clone(),
                name: first.name.clone(),
                transport,
                command: if transport == Transport::Stdio {
                    first.command.clone()
                } else {
                    String::new()
                },
                args: if transport == Transport::Stdio {
                    first.args.clone()
                } else {
                    Vec::new()
                },
                cwd: String::new(),
                url: if transport == Transport::Stdio {
                    String::new()
                } else {
                    first.url.clone()
                },
                headers: Default::default(),
                env: Default::default(),
                enabled: true,
                agents,
                note: format!("从 {} 导入", first.location),
            });
            report.added.push(id.clone());

            if distinct.len() > 1 {
                let primary = distinct[0].1.join("、");
                report.conflicts.push(format!(
                    "{id} 的多个来源配置不一致（{}），已采用 {primary} 的配置，请核对",
                    describe_conflicts(&distinct)
                ));
            }
        }
    }

    // 按真实配置同步已有 server 的分配：当前启用的 agent 才保留。
    for existing in master.iter_mut() {
        if !existing.enabled {
            continue;
        }
        let actual_agents: BTreeSet<&str> = groups
            .get(&existing.id)
            .map(|sources| {
                sources
                    .iter()
                    .map(|(agent, _)| agent.as_str())
                    .collect()
            })
            .unwrap_or_default();

        let before = existing.agents.clone();
        existing.agents.retain(|agent| {
            if !present_agents.contains(agent.as_str()) {
                return true;
            }
            actual_agents.contains(agent.as_str())
        });
        for agent in before {
            if !existing.agents.iter().any(|a| a == &agent) {
                report.removed.push(format!(
                    "{} 移除分配 {agent}（当前配置里未启用）",
                    existing.id
                ));
            }
        }
    }

    report
}

/// 从各 agent 的现有配置导入 server 到池子。
///
/// 首次使用的引导步骤：扫描所有 agent，新增池子里没有的 server，
/// 更新同名 server 的连接配置并合并分配关系。
///
/// 只有 `report.changed()` 为真才写母版；冲突只提示不写。
pub fn import_from_agents() -> anyhow::Result<ImportReport> {
    let mut servers = super::store::load()?;
    let scans = scan::scan_all();
    let report = import_from_scans(&mut servers, &scans);

    if report.changed() {
        super::store::save(&servers)?;
    }

    Ok(report)
}

/// 预览和确认共用的导入计划。
struct ImportPlan {
    /// 应用导入后应写入母版的完整 server 列表
    servers: Vec<McpServer>,
    /// 本次计划中的改动
    report: ImportReport,
    /// 扫描开始前的母版文件 hash，确认写入前用来发现外部修改
    master_hash: String,
    /// 母版 hash 和扫描结果的摘要，确认时与本轮比较
    revision: String,
}

/// 根据当前母版和扫描结果计算导入计划，不写任何文件。
fn scan_import_plan() -> anyhow::Result<ImportPlan> {
    let path = super::store::path();
    let master_hash = hash_file(&path)?;
    let mut servers = super::store::load()?;
    let scans = scan::scan_all();
    let report = import_from_scans(&mut servers, &scans);

    // 版本号同时覆盖母版内容和扫描结果：确认期间任一边变化都会要求重新预览
    let mut bytes = b"mcp-import-v1\0".to_vec();
    bytes.extend_from_slice(master_hash.as_bytes());
    bytes.extend_from_slice(&serde_json::to_vec(&scans)?);
    let revision = hash_bytes(&bytes);

    Ok(ImportPlan {
        servers,
        report,
        master_hash,
        revision,
    })
}

/// 把新增 server 展示成预览里的一行，包含连接方式和分配到的 agent。
fn describe_server_summary(s: &McpServer) -> String {
    let target = if s.is_remote() {
        format!("{} {}", s.transport.as_str(), s.url)
    } else {
        format!("stdio {} {}", s.command, s.args.join(" ")).trim().to_string()
    };
    let assigned = if s.agents.is_empty() {
        "未分配".to_string()
    } else {
        format!("分配 {}", s.agents.join("、"))
    };
    format!("{} · {} · {}", s.id, target, assigned)
}

/// 生成导入预览：只读扫描，列出确认后将要写入母版的新增、更新和分配变化。
pub fn preview_import() -> anyhow::Result<McpImportPreview> {
    let ImportPlan {
        servers,
        report,
        revision,
        ..
    } = scan_import_plan()?;

    // 新增项需要从计划后的母版里取连接方式和分配信息
    let added = report
        .added
        .iter()
        .map(|id| {
            servers
                .iter()
                .find(|s| s.id == *id)
                .map(describe_server_summary)
                .unwrap_or_else(|| id.clone())
        })
        .collect();

    Ok(McpImportPreview {
        revision,
        added,
        updated: report.updated,
        assigned: report.assigned,
        removed: report.removed,
        conflicts: report.conflicts,
    })
}

/// 按确认时的预览版本重新计算并写入母版。
///
/// 预览之后母版或任一 agent 的 MCP 配置有变化，版本号不一致就直接拒绝，
/// 让用户重新预览确认，避免把没看过的改动静默写进去。
pub fn apply_import(revision: &str) -> anyhow::Result<ImportReport> {
    let plan = scan_import_plan()?;
    anyhow::ensure!(
        plan.revision == revision,
        "母版或 Agent 的 MCP 配置已变化，请重新预览后再确认"
    );
    if plan.report.changed() {
        // 扫描期间如果母版被别的操作改过，先拒绝写入
        anyhow::ensure!(
            hash_file(&super::store::path())? == plan.master_hash,
            "MCP 母版已被其他操作修改，请重新预览后再确认"
        );
        super::store::save(&plan.servers)?;
    }
    Ok(plan.report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一条扫描到的 server，字段填齐方便断言。
    fn found(
        id: &str,
        transport: &str,
        command: &str,
        args: &[&str],
        url: &str,
    ) -> FoundServer {
        FoundServer {
            id: id.into(),
            name: id.into(),
            transport: transport.into(),
            command: command.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            url: url.into(),
            enabled: true,
            location: format!("test · {id}"),
        }
    }

    /// 构造一个 agent 的扫描结果。
    fn scan(agent: &str, servers: Vec<FoundServer>) -> McpAgentScan {
        McpAgentScan {
            agent: agent.into(),
            present: true,
            servers,
            unsupported_reason: None,
        }
    }

    /// 构造母版条目。
    fn master_server(
        id: &str,
        transport: Transport,
        command: &str,
        args: &[&str],
        url: &str,
        agents: &[&str],
    ) -> McpServer {
        McpServer {
            id: id.into(),
            name: id.into(),
            transport,
            command: command.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            cwd: String::new(),
            url: url.into(),
            headers: Default::default(),
            env: Default::default(),
            enabled: true,
            agents: agents.iter().map(|s| s.to_string()).collect(),
            note: String::new(),
        }
    }

    /// 同名 server 在唯一来源里改了协议和地址时，应更新母版并合并分配。
    #[test]
    fn updates_existing_connection_and_merges_assignment() {
        let mut master = vec![master_server(
            "deepseek",
            Transport::Stdio,
            "C:/old/deepseek-mcp.exe",
            &[],
            "",
            &[],
        )];
        let scans = vec![scan(
            "zcode",
            vec![found("deepseek", "http", "", &[], "http://127.0.0.1:8765/mcp")],
        )];

        let report = import_from_scans(&mut master, &scans);

        assert!(report.changed());
        assert_eq!(report.updated.len(), 1);
        assert!(report.assigned.iter().any(|line| line.contains("zcode")));
        assert_eq!(master[0].transport, Transport::Http);
        assert_eq!(master[0].url, "http://127.0.0.1:8765/mcp");
        assert!(master[0].command.is_empty());
        assert_eq!(master[0].agents, ["zcode"]);
    }

    /// 只合并分配关系也要标记为有改动，并识别 Windows 包装写法等价。
    #[test]
    fn assignment_only_merge_is_changed_and_wrapped_command_matches() {
        let mut master = vec![master_server(
            "context7",
            Transport::Stdio,
            "cmd",
            &["/c", "npx", "-y", "pkg"],
            "",
            &["claude"],
        )];
        let scans = vec![scan(
            "codex",
            vec![found("context7", "stdio", "npx", &["-y", "pkg"], "")],
        )];

        let report = import_from_scans(&mut master, &scans);

        assert!(report.changed());
        assert!(report.updated.is_empty());
        assert_eq!(master[0].agents, ["claude", "codex"]);
        assert_eq!(report.assigned.len(), 1);
        assert!(report.conflicts.is_empty());
    }

    /// 多个来源配置不一致时保留母版原值，仍合并分配并报告冲突。
    #[test]
    fn conflicting_sources_keep_master_and_report_conflict() {
        let mut master = vec![master_server(
            "deepseek",
            Transport::Stdio,
            "C:/old/deepseek-mcp.exe",
            &[],
            "",
            &[],
        )];
        let scans = vec![
            scan(
                "claude",
                vec![found("deepseek", "stdio", "C:/other/deepseek-mcp.exe", &[], "")],
            ),
            scan(
                "zcode",
                vec![found("deepseek", "http", "", &[], "http://127.0.0.1:8765/mcp")],
            ),
        ];

        let report = import_from_scans(&mut master, &scans);

        assert!(report.updated.is_empty());
        assert_eq!(report.conflicts.len(), 1);
        assert!(report.conflicts[0].contains("不一致"));
        assert_eq!(master[0].transport, Transport::Stdio);
        assert_eq!(master[0].command, "C:/old/deepseek-mcp.exe");
        assert_eq!(master[0].agents, ["claude", "zcode"]);
    }

    /// 新 id 合并所有来源的分配；来源一致时只新增一条。
    #[test]
    fn new_server_merges_sources_with_same_connection() {
        let mut master = Vec::new();
        let scans = vec![
            scan(
                "claude",
                vec![found("fetch", "stdio", "uvx", &["mcp-server-fetch"], "")],
            ),
            scan(
                "zcode",
                vec![found("fetch", "stdio", "uvx", &["mcp-server-fetch"], "")],
            ),
        ];

        let report = import_from_scans(&mut master, &scans);

        assert!(report.changed());
        assert_eq!(report.added, ["fetch"]);
        assert!(report.conflicts.is_empty());
        assert_eq!(master.len(), 1);
        assert_eq!(master[0].agents, ["claude", "zcode"]);
    }

    /// 新 id 多来源不一致时仍新增，但报告冲突并提示采用的来源。
    #[test]
    fn new_server_with_conflict_reports_source() {
        let mut master = Vec::new();
        let scans = vec![
            scan(
                "claude",
                vec![found("deepseek", "stdio", "old.exe", &[], "")],
            ),
            scan(
                "zcode",
                vec![found("deepseek", "http", "", &[], "http://127.0.0.1:8765/mcp")],
            ),
        ];

        let report = import_from_scans(&mut master, &scans);

        assert_eq!(report.added, ["deepseek"]);
        assert_eq!(report.conflicts.len(), 1);
        assert!(report.conflicts[0].contains("claude"));
        assert_eq!(master[0].transport, Transport::Stdio);
        assert_eq!(master[0].agents, ["claude", "zcode"]);
    }

    /// 未启用条目和 WorkBuddy 市场连接器不参与导入。
    #[test]
    fn skips_disabled_and_connector_entries() {
        let mut master = Vec::new();
        let mut off = found("off", "stdio", "x", &[], "");
        off.enabled = false;
        let scans = vec![scan(
            "workbuddy",
            vec![found("connector:foo", "stdio", "x", &[], ""), off],
        )];

        let report = import_from_scans(&mut master, &scans);

        assert!(!report.changed());
        assert!(master.is_empty());
    }

    /// 母版里已分配到某个 agent，但该 agent 的实际配置里没有启用它：
    /// 导入时要把失效分配同步移除，并在报告里列出。
    #[test]
    fn syncs_away_assignment_missing_from_agent_config() {
        let mut master = vec![master_server(
            "fetch",
            Transport::Stdio,
            "uvx",
            &["mcp-server-fetch"],
            "",
            &["claude", "codex"],
        )];
        let scans = vec![
            scan(
                "claude",
                vec![found("fetch", "stdio", "uvx", &["mcp-server-fetch"], "")],
            ),
            scan("codex", vec![]),
        ];

        let report = import_from_scans(&mut master, &scans);

        assert!(report.changed());
        assert_eq!(master[0].agents, ["claude"]);
        assert_eq!(report.removed.len(), 1);
        assert!(report.removed[0].contains("codex"));
        assert!(report.removed[0].contains("移除分配"));
    }

    /// 配置文件不存在的 agent 无法判断实际状态，保留母版里的原分配。
    #[test]
    fn keeps_assignment_for_agent_with_missing_config_file() {
        let mut master = vec![master_server(
            "fetch",
            Transport::Stdio,
            "uvx",
            &["mcp-server-fetch"],
            "",
            &["claude", "codex"],
        )];
        let claude = scan(
            "claude",
            vec![found("fetch", "stdio", "uvx", &["mcp-server-fetch"], "")],
        );
        let mut codex = scan("codex", vec![]);
        codex.present = false;
        let scans = vec![claude, codex];

        let report = import_from_scans(&mut master, &scans);

        assert_eq!(master[0].agents, ["claude", "codex"]);
        assert!(report.removed.is_empty());
    }

    /// 全局停用的 server 不按当前配置清理分配，避免把停用期间的分配意图洗掉。
    #[test]
    fn keeps_assignments_for_globally_disabled_server() {
        let mut master = vec![master_server(
            "fetch",
            Transport::Stdio,
            "uvx",
            &["mcp-server-fetch"],
            "",
            &["claude"],
        )];
        master[0].enabled = false;
        let scans = vec![scan("claude", vec![])];

        let report = import_from_scans(&mut master, &scans);

        assert_eq!(master[0].agents, ["claude"]);
        assert!(report.removed.is_empty());
    }
}
