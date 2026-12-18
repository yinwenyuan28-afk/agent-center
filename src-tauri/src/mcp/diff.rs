//! MCP 母版与各 agent 现状的差异对比。
//!
//! **完全只读**。和 provider 的 diff 一样，先看清楚再决定改不改。
//!
//! 这里同时给矩阵页提供单格状态判定（[`classify`]），
//! 保证「待应用」徽标、卡片状态和 `mcp diff` 用的是同一套规则。

use super::model::{McpDiffLine, McpDiffReport, McpServer};
use super::scan::{self, FoundServer, McpAgentScan};

/// 一个 server 在某个 agent 配置里的实际状态（相对于母版）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CellState {
    /// 母版已分配，配置里存在且内容一致
    Synced,
    /// 母版已分配，配置里没有该条目
    PendingAdd,
    /// 母版已分配，但配置里的连接字段或启用状态不同
    PendingUpdate(String),
    /// 母版未分配，但该 agent 配置里启用着这个 server
    Extra,
    /// 母版全局停用，且该 agent 不支持保留停用条目
    Disabled,
    /// 母版未分配，配置里也没有
    Absent,
}

impl CellState {
    /// 转成给前端的稳定状态码；没有实际状态的格子不输出。
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Synced => Some("synced"),
            Self::PendingAdd => Some("pending_add"),
            Self::PendingUpdate(_) => Some("pending_update"),
            Self::Extra => Some("extra"),
            Self::Disabled => Some("disabled"),
            Self::Absent => None,
        }
    }

    /// 界面卡片上显示的说明文字。
    pub fn detail(&self) -> String {
        match self {
            Self::Synced => "已生效".to_string(),
            Self::PendingAdd => "待应用：配置里没有".to_string(),
            Self::PendingUpdate(reason) => format!("待应用：{reason}"),
            Self::Extra => "配置里已启用但未分配，应用时会移除或停用".to_string(),
            Self::Disabled => "全局停用，该 agent 不保留条目".to_string(),
            Self::Absent => String::new(),
        }
    }
}

/// 比对母版条目和 agent 配置里读到的同一条目，返回不同字段的说明。
///
/// 用和注入器相同的归一化规则：Windows 上 `cmd /c npx` 和 `npx` 视为同一份
/// 配置，避免因为包装形态不同一直报「待应用」。
fn compare_found(m: &McpServer, f: &FoundServer) -> Vec<String> {
    let mut diffs = Vec::new();

    if f.transport != m.transport.as_str() {
        diffs.push(format!("协议 {} → {}", f.transport, m.transport.as_str()));
    }
    if !m.is_remote() {
        let (fc, fa) = unwrap_cmd(&f.command, &f.args);
        let (mc, ma) = unwrap_cmd(&m.command, &m.args);
        if fc != mc {
            diffs.push("command 不同".to_string());
        }
        if fa != ma {
            diffs.push("args 不同".to_string());
        }
    } else if f.url != m.url {
        diffs.push("url 不同".to_string());
    }
    // 启用状态：母版是权威
    if f.enabled != m.enabled {
        diffs.push(format!(
            "启用状态 {} → {}",
            if f.enabled { "启用" } else { "停用" },
            if m.enabled { "启用" } else { "停用" }
        ));
    }

    diffs
}

/// 判定一条母版 server 在某个 agent 上的实际状态。
///
/// `scan` 为 `None` 表示没有该 agent 的扫描结果，此时按配置里没有处理。
/// 矩阵页和差异报告都调用这个函数，保证两边对同一格给出相同结论。
pub fn classify(m: &McpServer, agent: &str, scan: Option<&McpAgentScan>) -> CellState {
    let found = scan.and_then(|s| s.servers.iter().find(|f| f.id == m.id));
    let assigned = m.agents.iter().any(|a| a == agent);

    if assigned {
        // 和注入器用同一套「是否该写入」规则：全局停用且目标不支持
        // 保留停用条目时，注入器不会把它写进去。
        let wanted = !super::inject::shared::wanted(std::slice::from_ref(m), agent).is_empty();
        if !wanted {
            return CellState::Disabled;
        }

        let Some(f) = found else {
            return CellState::PendingAdd;
        };
        let diffs = compare_found(m, f);
        if diffs.is_empty() {
            CellState::Synced
        } else {
            CellState::PendingUpdate(diffs.join("；"))
        }
    } else if found.is_some_and(|f| f.enabled) {
        // 母版没分配，但 agent 配置里正启用着它：应用时会被移除或停用
        CellState::Extra
    } else {
        CellState::Absent
    }
}

/// 比对母版与扫描结果。
pub fn compare(master: &[McpServer], scans: &[McpAgentScan]) -> McpDiffReport {
    let mut lines = Vec::new();
    let mut changed_files = 0usize;

    for scan in scans {
        let agent = &scan.agent;

        for m in master {
            let found = scan.servers.iter().find(|f| f.id == m.id);
            match classify(m, agent, Some(scan)) {
                CellState::Absent | CellState::Disabled => continue,
                CellState::Synced => {
                    let Some(f) = found else { continue };
                    lines.push(McpDiffLine {
                        agent: agent.clone(),
                        path: f.location.clone(),
                        action: "unchanged".into(),
                        target: m.id.clone(),
                        detail: "已一致".into(),
                    });
                }
                CellState::PendingAdd => {
                    changed_files += 1;
                    lines.push(McpDiffLine {
                        agent: agent.clone(),
                        path: agent_path(agent),
                        action: "add".into(),
                        target: m.id.clone(),
                        detail: format!(
                            "新增 {}（{}）",
                            m.display_name(),
                            if m.is_remote() { &m.url } else { &m.command }
                        ),
                    });
                }
                CellState::PendingUpdate(reason) => {
                    changed_files += 1;
                    let path = found
                        .map(|f| f.location.clone())
                        .unwrap_or_else(|| agent_path(agent));
                    lines.push(McpDiffLine {
                        agent: agent.clone(),
                        path,
                        action: "update".into(),
                        target: m.id.clone(),
                        detail: reason,
                    });
                }
                CellState::Extra => {
                    changed_files += 1;
                    let path = found
                        .map(|f| f.location.clone())
                        .unwrap_or_else(|| agent_path(agent));
                    lines.push(McpDiffLine {
                        agent: agent.clone(),
                        path,
                        action: "remove".into(),
                        target: m.id.clone(),
                        detail: format!("未分配给 {agent}，应用时会移除或停用"),
                    });
                }
            }
        }

        // agent 里有、母版没声明的：保持原样不动
        //
        // 这条规则对 WorkBuddy 尤其重要 —— 它有 83 个市场 connector，
        // 都不是用户主动维护的，绝不能因为母版没提到就被清掉。
        for f in &scan.servers {
            if master.iter().any(|m| m.id == f.id) {
                continue;
            }
            // 市场目录里的（带 connector: 前缀或 disabled）不单独报，否则刷屏
            if f.id.starts_with("connector:") || !f.enabled {
                continue;
            }
            lines.push(McpDiffLine {
                agent: agent.clone(),
                path: f.location.clone(),
                action: "unchanged".into(),
                target: f.id.clone(),
                detail: "存在但母版未声明，保持原样不动".into(),
            });
        }
    }

    let agent_count = lines
        .iter()
        .filter(|l| l.action != "unchanged")
        .map(|l| l.agent.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .len();

    McpDiffReport {
        lines,
        agent_count,
        changed_files,
    }
}

/// 各 agent 的主配置文件路径，用于 diff 的「新增」行。
///
/// 已有的 server 会显示扫描到的真实 location，这里只补「还没写进去」的情况。
/// 路径必须和对应注入器的写入目标一致，否则界面会指错文件。
fn agent_path(agent: &str) -> String {
    match agent {
        "claude" => "~/.claude.json".into(),
        "codex" => "~/.codex/config.toml".into(),
        "opencode" => {
            // OpenCode 是三份配置合并读、写进已经有 mcp 段的那份
            let p = crate::mcp::inject::opencode::write_target();
            p.display().to_string()
        }
        "pi" => "~/.pi/agent/mcp.json".into(),
        "zcode" => "~/.zcode/cli/config.json · mcp.servers".into(),
        "workbuddy" => "~/.workbuddy/connectors/default/mcp.json".into(),
        "cursor" => "~/.cursor/mcp.json".into(),
        "qoder" => "~/.qoder/settings.json".into(),
        "hermes" => crate::mcp::inject::hermes::config_path().display().to_string(),
        "dsh" => "~/.dsh/profiles/<profile>/cordis.patch.yml".into(),
        "gemini" => "~/.gemini/settings.json".into(),
        "grok" => "~/.grok/config.toml".into(),
        "kimi" => "~/.kimi-code/mcp.json".into(),
        "minimax" => "~/.minimax/mcp.json".into(),
        "copilot" => "~/.copilot/mcp-config.json".into(),
        "agy" => "~/.gemini/config/mcp_config.json".into(),
        "omp" => "~/.omp/default/agent/mcp.json".into(),
        // 新增 agent 但忘了补这张表时，至少显示它的展示名而不是内部 id
        other => match crate::agents::find(other) {
            Some(a) => {
                let label = a.label().to_string();
                format!("{label} 的 MCP 配置文件")
            }
            None => other.to_string(),
        },
    }
}

/// 把 `cmd /c npx ...` 还原成 `npx ...`。
///
/// 注入器在 Windows 上会给 npx / npm / node 这类命令包一层 `cmd /c`。
/// 母版和扫描结果可能一边包了、一边没包 —— 比之前还原到同一形态。
pub(super) fn unwrap_cmd(command: &str, args: &[String]) -> (String, Vec<String>) {
    let is_cmd = command.eq_ignore_ascii_case("cmd") || command.eq_ignore_ascii_case("cmd.exe");
    if !is_cmd || args.len() < 2 || args[0] != "/c" {
        return (command.to_string(), args.to_vec());
    }
    let inner = args[1].clone();
    (inner, args[2..].to_vec())
}

/// 便捷入口。
pub fn run() -> anyhow::Result<McpDiffReport> {
    let master = super::store::load()?;
    let scans = scan::scan_all();
    Ok(compare(&master, &scans))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::model::Transport;
    use std::collections::BTreeMap;

    fn master_server(id: &str, agents: &[&str]) -> McpServer {
        McpServer {
            id: id.into(),
            name: id.into(),
            transport: Transport::Stdio,
            command: "npx".into(),
            args: vec!["-y".into(), "pkg".into()],
            cwd: String::new(),
            url: String::new(),
            headers: BTreeMap::new(),
            env: BTreeMap::new(),
            enabled: true,
            agents: agents.iter().map(|s| s.to_string()).collect(),
            note: String::new(),
        }
    }

    fn found(id: &str, enabled: bool) -> FoundServer {
        FoundServer {
            id: id.into(),
            name: id.into(),
            transport: "stdio".into(),
            command: "npx".into(),
            args: vec!["-y".into(), "pkg".into()],
            url: String::new(),
            enabled,
            location: format!("test · {id}"),
        }
    }

    fn scan(agent: &str, servers: Vec<FoundServer>) -> McpAgentScan {
        McpAgentScan {
            agent: agent.into(),
            present: true,
            servers,
            unsupported_reason: None,
        }
    }

    /// 已分配且内容一致 → synced；已分配但配置没有 → pending_add。
    #[test]
    fn classify_synced_and_pending_add() {
        let server = master_server("fetch", &["claude"]);
        let present = scan("claude", vec![found("fetch", true)]);
        assert_eq!(
            classify(&server, "claude", Some(&present)),
            CellState::Synced
        );

        let empty = scan("claude", vec![]);
        assert_eq!(
            classify(&server, "claude", Some(&empty)),
            CellState::PendingAdd
        );
    }

    /// 配置里命令不同 → pending_update 并说明具体差异。
    #[test]
    fn classify_pending_update_reports_reason() {
        let server = master_server("fetch", &["claude"]);
        let mut f = found("fetch", true);
        f.args = vec!["-y".into(), "other".into()];
        let scan = scan("claude", vec![f]);

        match classify(&server, "claude", Some(&scan)) {
            CellState::PendingUpdate(reason) => assert!(reason.contains("args 不同")),
            other => panic!("期望 pending_update，得到 {other:?}"),
        }
    }

    /// 母版未分配但配置里启用着 → extra；配置里停用的已删除痕迹不算。
    #[test]
    fn classify_extra_only_when_enabled() {
        let server = master_server("fetch", &[]);
        let active = scan("claude", vec![found("fetch", true)]);
        assert_eq!(classify(&server, "claude", Some(&active)), CellState::Extra);

        let inactive = scan("claude", vec![found("fetch", false)]);
        assert_eq!(
            classify(&server, "claude", Some(&inactive)),
            CellState::Absent
        );
    }

    /// diff 必须把「池子里有、但未分配给该 agent」的条目报成 remove，
    /// 不能再说成「母版未声明，保持原样不动」。
    #[test]
    fn compare_reports_unassigned_pool_entry_as_remove() {
        let master = vec![master_server("fetch", &[])];
        let scans = vec![scan("claude", vec![found("fetch", true)])];

        let report = compare(&master, &scans);

        let line = report
            .lines
            .iter()
            .find(|l| l.target == "fetch")
            .expect("应有 fetch 的差异行");
        assert_eq!(line.action, "remove");
        assert_eq!(report.changed_files, 1);
        assert_eq!(report.agent_count, 1);
    }
}
