//! skill 的收集、去重与标签管理。
//!
//! 核心约束（来自本机实测）：
//!
//! - 磁盘上 `~/.agents/skills-library` 必须保持平铺。ZCode 只扫
//!   `<skills>/<名字>/SKILL.md` 两层，加分类子目录就读不到，
//!   所以"分类"完全由标签索引承担。
//! - 标签存在 `~/.agents/agentcenter.toml` 里，不写进 skill 目录。
//!   那 6 个由 `npx skills` 管理的 skill 一旦目录内被改动，
//!   下次 update 就会报冲突。
//! - 比对用内容指纹而非目录名。同名不同内容必须报冲突，不能覆盖。

use crate::config::SkillTags;
use crate::types::{
    CollectPlan, OrphanAction, OrphanActionResult, OrphanRelation, OrphanSkill, Skill,
};
use crate::{link, skill_library as lib};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// `npx skills` 的 lock 文件位置：`~/.agents/.skill-lock.json`。
pub fn skill_lock_path() -> PathBuf {
    crate::providers::store::home_dir()
        .join(".agents")
        .join(".skill-lock.json")
}

/// 从 SKILL.md 的 frontmatter 里取出 description。
///
/// 支持三种写法，都是实际 skill 里出现过的：
///
/// 1. 单行：`description: 一句话说明`
/// 2. 折叠块：`description: >` 或 `description: >-`，内容在下面缩进的行
/// 3. 字面块：`description: |` 或 `description: |-`
///
/// 第 2、3 种如果只按行取值，会得到 `>` 这种残渣（本机三个 skill 就是
/// 这样），所以必须往下读缩进内容。
fn read_description(skill_md: &Path) -> String {
    let Ok(text) = fs::read_to_string(skill_md) else {
        return String::new();
    };

    // Windows 编辑器可能写入 UTF-8 BOM，去掉后第一行的 `---` 才能识别
    let text = text.trim_start_matches('\u{feff}');

    // 先截出 frontmatter 的正文部分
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

    // 找到 description 那一行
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

    // 判断是不是块标量
    let is_block = matches!(head, ">" | ">-" | "|" | "|-" | ">+" | "|+");

    if !is_block {
        // 单行：去掉两端引号
        return head.trim_matches('"').trim_matches('\'').to_string();
    }

    // 块标量：收集后续比 description 行缩进更深的行
    let desc_indent = fm[idx].len() - fm[idx].trim_start().len();
    let mut collected: Vec<String> = Vec::new();
    for line in &fm[idx + 1..] {
        let indent = line.len() - line.trim_start().len();
        let blank = line.trim().is_empty();
        if blank {
            // 空行在折叠块里表示段落分隔，保留
            collected.push(String::new());
            continue;
        }
        if indent <= desc_indent {
            break; // 回到同级或更浅，块结束
        }
        collected.push(line.trim().to_string());
    }

    // 折叠（>）把换行变空格，字面（|）保留换行；空行转成段落分隔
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

/// 统计目录里的文件数和总字节数，跳过 `.git`。
fn dir_stats(path: &Path) -> (usize, u64) {
    let mut count = 0;
    let mut size = 0u64;
    for entry in walkdir::WalkDir::new(path)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || e.file_name() != ".git")
        .flatten()
    {
        if entry.file_type().is_file() {
            count += 1;
            size += entry.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    (count, size)
}

/// 读取 `npx skills` 的 lock 文件，返回「skill 名 → 来源仓库」的映射。
///
/// 读不到或格式不符时返回空表，让 skill 全部显示为"未受管"，
/// 而不是让整个界面报错。
pub fn read_lock_sources() -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let Ok(text) = fs::read_to_string(skill_lock_path()) else {
        return out;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return out;
    };
    let Some(skills) = json.get("skills").and_then(|v| v.as_object()) else {
        return out;
    };
    for (name, entry) in skills {
        if let Some(src) = entry.get("source").and_then(|v| v.as_str()) {
            out.insert(name.clone(), src.to_string());
        }
    }
    out
}

/// 按当前实际路径列出所有原件，未迁移时仍然可查看旧目录和使用范围。
pub fn list_skills(cfg: &crate::config::SkillsConfig) -> anyhow::Result<Vec<Skill>> {
    let lock = read_lock_sources();
    let mut out = vec![];
    for (name, (path, rule)) in lib::catalog(cfg)? {
        let (file_count, size_bytes) = dir_stats(&path);
        let view = lib::inspect(&rule);
        let md = path.join("SKILL.md");
        out.push(Skill {
            description: if md.is_file() {
                read_description(&md)
            } else {
                format!("缺少原件：{}", path.display())
            },
            tags: cfg.tags.get(&name).cloned().unwrap_or_default(),
            managed: lock.contains_key(&name),
            source: lock.get(&name).cloned(),
            hash: link::sha256_dir(&path)
                .unwrap_or_default()
                .chars()
                .take(8)
                .collect(),
            file_count,
            size_bytes,
            name,
            agents: rule.agents,
            exclude: rule.exclude,
            disabled: rule.disabled,
            store_path: Some(crate::config::contract_tilde(&path)),
            link_state: view.state,
        });
    }
    Ok(out)
}

/// 扫描散落在各 agent 目录里的 skill。
///
/// 只扫已安装 agent 的 skills 目录。对于本身就是链接的条目，
/// 检查它是否有效；有效的链接指向中心库，属于已收好的状态，不算散落。
pub fn scan_orphans(tags: &SkillTags) -> anyhow::Result<Vec<OrphanSkill>> {
    let shared = lib::library();
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    // 中心库现有 skill 的指纹与描述，用于判断「是否相同」和冲突时对照
    let mut shared_hashes: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    if shared.exists() {
        for entry in fs::read_dir(&shared)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() && !entry.file_name().to_string_lossy().starts_with('.') {
                let name = entry.file_name().to_string_lossy().to_string();
                if let Ok(h) = link::sha256_dir(&path) {
                    shared_hashes.insert(name, h);
                }
            }
        }
    }

    // 注意：不能因为 agent "原生读共享目录" 就跳过它的 skills 目录。
    // Cursor 和 OpenCode 都会读 ~/.agents/skills，但各自的 ~/.cursor/skills、
    // ~/.config/opencode/skills 里也常有独立安装的 skill，那部分同样需要收集。
    // 唯一的例外是目录本身不存在，那时没什么可扫的。
    for agent in lib::targets() {
        let dir = &agent.skills_dir();
        if !dir.exists() {
            continue;
        }

        // read_dir 返回 Result，先取出 ReadDir 再决定是否遍历；
        // 单个目录读不到不该让整个扫描失败，所以用 continue 跳过。
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();

            // 隐藏目录和 .system 之类跳过
            if name.starts_with('.') {
                continue;
            }

            // 同一个 skill 可能在多个目录出现，用「路径」去重而不是名字
            let key = path.to_string_lossy().to_string();
            if !seen.insert(key) {
                continue;
            }

            let location = crate::config::contract_tilde(dir);

            // 本来就是链接：检查有效性
            if link::is_link(&path) {
                match link::read_link_target(&path) {
                    Some(dest) if dest.exists() => {
                        // 已指向中心库且有效，属于打理好的状态，不报告
                        continue;
                    }
                    _ => {
                        out.push(OrphanSkill {
                            name,
                            location,
                            agent: Some(agent.id().to_string()),
                            path: path.to_string_lossy().to_string(),
                            relation: OrphanRelation::BrokenLink,
                            description: String::new(),
                            file_count: 0,
                            size_bytes: 0,
                            hash: String::new(),
                        });
                        continue;
                    }
                }
            }

            if !path.is_dir() {
                continue;
            }
            // 没有 SKILL.md 的不算 skill
            if !path.join("SKILL.md").exists() {
                continue;
            }

            let relation = match shared_hashes.get(&name) {
                None => OrphanRelation::Unique,
                Some(h) => match link::sha256_dir(&path) {
                    Ok(local) if &local == h => OrphanRelation::Identical,
                    _ => OrphanRelation::Conflict,
                },
            };

            // 描述、大小、指纹都算一遍交给界面：冲突时用户要靠这些信息
            // 判断该采用哪一份，只给路径是看不出来的。
            let (file_count, size_bytes) = dir_stats(&path);
            let hash: String = link::sha256_dir(&path)
                .unwrap_or_default()
                .chars()
                .take(8)
                .collect();

            out.push(OrphanSkill {
                name,
                location,
                agent: Some(agent.id().to_string()),
                path: path.to_string_lossy().to_string(),
                relation,
                description: read_description(&path.join("SKILL.md")),
                file_count,
                size_bytes,
                hash,
            });
        }
    }

    // 借 tags 参数让签名与 list_skills 一致，便于上层统一处理
    let _ = tags;

    Ok(out)
}

/// 把扫描结果分组，形成可执行的计划。
pub fn build_plan(orphans: Vec<OrphanSkill>) -> CollectPlan {
    let mut plan = CollectPlan::default();
    for o in orphans {
        match o.relation {
            OrphanRelation::Unique => plan.to_import.push(o),
            OrphanRelation::Identical => plan.to_dedupe.push(o),
            OrphanRelation::Conflict => plan.conflicts.push(o),
            OrphanRelation::BrokenLink => plan.broken.push(o),
        }
    }
    plan
}

/// 执行收集计划，返回逐条处理的结果说明。
///
/// 只处理 `to_import` 和 `to_dedupe`。冲突和坏链接一律不动 ——
/// 那两种情况需要人看过后再决定，工具替用户做决定风险太大。
pub fn apply_plan(plan: &CollectPlan) -> anyhow::Result<Vec<String>> {
    let mut log = vec![];
    for (group, action) in [
        (&plan.to_import, OrphanAction::Import),
        (&plan.to_dedupe, OrphanAction::Dedupe),
    ] {
        for item in group {
            let result = apply_action(&item.path, action);
            anyhow::ensure!(result.ok, "{}：{}", item.name, result.message);
            log.push(result.message);
        }
    }
    Ok(log)
}

/// 将单项结果转换成界面和命令行共用的日志结构，失败保留路径。
pub fn apply_action(path: &str, action: OrphanAction) -> OrphanActionResult {
    let src = Path::new(path);
    let name = src
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let result = apply_one(src, &name, action);
    OrphanActionResult {
        name,
        path: path.into(),
        action,
        ok: result.is_ok(),
        message: result.unwrap_or_else(|e| format!("{e:#}")),
    }
}

/// 复核来源、内容和名单，避免散落项处理在被排除的 agent 下重新创建链接。
fn apply_one(src: &Path, name: &str, action: OrphanAction) -> anyhow::Result<String> {
    use anyhow::{ensure, Context};
    lib::validate_name(name)?;
    let agent = lib::targets()
        .into_iter()
        .find(|a| a.skills_dir().join(name) == src)
        .context("不是已知 agent 的 skill")?;
    ensure!(
        !link::is_link(&agent.skills_dir()),
        "请先检查 agent 的 skills 根目录"
    );
    if matches!(action, OrphanAction::RemoveLink | OrphanAction::Delete) && link::is_link(src) {
        ensure!(!src.exists(), "不能删除有效链接");
        fs::remove_dir(src).or_else(|_| fs::remove_file(src))?;
        return Ok("已移除坏链接".into());
    }
    ensure!(
        !link::is_link(src) && src.join("SKILL.md").is_file(),
        "来源已变化，请重新扫描"
    );
    // 旧目录中的同名冲突可能恰好需要先移走此副本，不能让迁移检查阻止处理。
    if matches!(action, OrphanAction::Delete) {
        return Ok(format!(
            "已移至备份 {}",
            link::move_to_backup(src)?.display()
        ));
    }
    let cfg = crate::config::Config::load()?;
    lib::ready(&cfg.skills)?;
    let dst = lib::library().join(name);
    let rule = cfg
        .skills
        .mapping_for(name)
        .cloned()
        .unwrap_or_else(|| lib::common(name));
    match action {
        OrphanAction::Import => lib::import(src, vec![]),
        OrphanAction::Privatize => lib::import(src, vec![agent.id().into()]),
        OrphanAction::Delete => unreachable!(),
        OrphanAction::RemoveLink => anyhow::bail!("此处已经不是坏链接"),
        OrphanAction::Dedupe | OrphanAction::TakeShared | OrphanAction::TakeOrphan => {
            ensure!(
                dst.join("SKILL.md").is_file() && !link::is_link(&dst),
                "请先检查原件 {}",
                dst.display()
            );
            if matches!(action, OrphanAction::Dedupe) {
                ensure!(
                    link::sha256_dir(src)? == link::sha256_dir(&dst)?,
                    "两份内容已不同，请重新选择"
                );
            }
            let backup = if matches!(action, OrphanAction::TakeOrphan) {
                let backup = link::move_to_backup(&dst)?;
                if let Err(e) = fs::rename(src, &dst) {
                    fs::rename(&backup, &dst)?;
                    return Err(e.into());
                }
                backup
            } else {
                link::move_to_backup(src)?
            };
            lib::reconcile(&rule, false)?;
            Ok(format!("已按范围同步，旧版在 {}", backup.display()))
        }
    }
}
