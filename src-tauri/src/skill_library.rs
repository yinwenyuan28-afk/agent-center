//! 统一原件库。旧目录只在同步时迁移，安装和修改范围都复用同一套链接检查。
use crate::config::{Config, SkillMappingConfig as Rule, SkillsConfig};
use crate::types::{LinkMode, PrivateLinkState as State, PrivateLinkView, SkillMappingView};
use crate::{agents, link};
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

/// 返回配置根目录，测试时跟随 AGENTCENTER_HOME。
pub fn root() -> PathBuf {
    crate::providers::store::home_dir().join(".agents")
}

/// 返回原件根目录，避免被会扫描公共目录的 agent 自动加载。
pub fn library() -> PathBuf {
    root().join("skills-library")
}

/// 校验来自配置、命令或第三方工具的目录名，防止路径越界及 Windows 命令解释。
pub fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && !name.starts_with('.')
            && !name.ends_with([' ', '.'])
            && !name.contains(['/', '\\', ':', '"', '%', '&', '|', '<', '>', '^', '!', '*', '?'])
            && !name.chars().any(char::is_control),
        "非法 skill 目录名：{name}"
    );
    Ok(())
}

/// 根据名称构造默认通用规则。仅在内存中使用，避免写出含义不清的空白名单。
pub fn common(name: &str) -> Rule {
    Rule {
        skill: name.into(),
        agents: vec![],
        exclude: vec![],
        disabled: false,
        mode: LinkMode::Auto,
    }
}

impl Rule {
    /// 校验一条持久化规则，拼错 agent 或空名单时不能放宽使用范围。
    fn validate(&self) -> Result<()> {
        validate_name(&self.skill)?;
        ensure!(
            [
                !self.agents.is_empty(),
                !self.exclude.is_empty(),
                self.disabled
            ]
            .into_iter()
            .filter(|v| *v)
            .count()
                == 1,
            "{} 必须且只能指定白名单、黑名单或停用，通用请移除记录",
            self.skill
        );
        ensure!(
            matches!(
                self.mode,
                LinkMode::Auto | LinkMode::Symlink | LinkMode::Junction
            ),
            "{} 仅支持目录链接",
            self.skill
        );
        for id in self.agents.iter().chain(&self.exclude) {
            ensure!(agents::find(id).is_some(), "未知 agent：{id}");
        }
        Ok(())
    }

    /// 根据 agent 标识返回是否应挂载，新 agent 自动遵循已有规则。
    fn allows(&self, id: &str) -> bool {
        !self.disabled
            && (self.agents.is_empty() || self.agents.iter().any(|a| a == id))
            && !self.exclude.iter().any(|a| a == id)
    }

    /// 返回可读范围，供命令行预览迁移。
    pub fn label(&self) -> String {
        if self.disabled {
            "停用".into()
        } else if !self.agents.is_empty() {
            format!("仅 {}", self.agents.join(","))
        } else if !self.exclude.is_empty() {
            format!("排除 {}", self.exclude.join(","))
        } else {
            "通用".into()
        }
    }
}

/// 收集现有原件和旧目录，返回名称对应的实际路径与规则。冲突不猜测来源。
pub fn catalog(cfg: &SkillsConfig) -> Result<BTreeMap<String, (PathBuf, Rule)>> {
    let mut items = BTreeMap::new();
    let mut names = HashSet::new();
    for m in &cfg.mappings {
        m.validate()?;
        ensure!(
            names.insert(m.skill.to_lowercase()),
            "重复规则：{}",
            m.skill
        );
    }
    let mut dirs = vec![
        library(),
        root().join("skills"),
        root().join("skills-backup"),
    ];
    if root().is_dir() {
        for entry in fs::read_dir(root())? {
            let e = entry?;
            if e.file_name()
                .to_string_lossy()
                .starts_with("skills-mapping-")
                && e.path().is_dir()
            {
                dirs.push(e.path());
            }
        }
    }
    names.clear();
    for dir in dirs {
        ensure!(
            !link::is_link(&dir),
            "请先检查指向其他位置的目录 {}",
            dir.display()
        );
        if !dir.exists() {
            continue;
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            ensure!(
                !link::is_link(&path),
                "请先检查原件目录中的链接 {}",
                path.display()
            );
            if !path.join("SKILL.md").is_file() {
                continue;
            }
            validate_name(&name)?;
            ensure!(
                names.insert(name.to_lowercase()),
                "原件库或旧目录存在同名 skill：{name}，请先比较并移走重复项（{}）",
                path.display()
            );
            let mut rule = cfg
                .mapping_for(&name)
                .cloned()
                .unwrap_or_else(|| common(&name));
            if dir == root().join("skills-backup")
                || (dir
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("skills-mapping-")
                    && cfg.mapping_for(&name).is_none())
            {
                rule = common(&name);
                rule.disabled = true;
            }
            items.insert(name, (path, rule));
        }
    }
    for m in &cfg.mappings {
        if !items.contains_key(&m.skill) {
            ensure!(
                !names.contains(&m.skill.to_lowercase()),
                "配置和原件大小写不同：{}",
                m.skill
            );
            items.insert(m.skill.clone(), (library().join(&m.skill), m.clone()));
        }
    }
    Ok(items)
}

/// 返回已安装的 agent 及路径。隔离测试不能通过环境变量写到真实的外部目录。
pub fn targets() -> Vec<Box<dyn agents::Agent>> {
    let home = crate::providers::store::home_dir();
    agents::all()
        .into_iter()
        .filter(|a| {
            (std::env::var_os("AGENTCENTER_HOME").is_none() || a.skills_dir().starts_with(&home))
                && a.installed()
        })
        .collect()
}

/// 解析相对链接和 Windows 目录连接的扩展前缀，即使旧原件刚被移走也能识别。
fn destination(path: &Path) -> Option<PathBuf> {
    let raw = fs::read_link(path).ok()?;
    let dest = path.parent()?.join(raw);
    #[cfg(windows)]
    let dest = PathBuf::from(dest.to_string_lossy().trim_start_matches(r"\\?\"));
    // npx 创建的相对链接可能包含多层 ..，迁移后不能再依赖 canonicalize。
    let mut resolved = PathBuf::new();
    for part in dest.components() {
        if part == std::path::Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(part);
        }
    }
    Some(resolved)
}

/// 只有明确指向本工具同名原件的链接才可撤销，其他目录和外部链接保持原样。
fn managed(dest: &Path, name: &str) -> bool {
    dest == library().join(name)
        || dest == root().join("skills").join(name)
        || agents::ids()
            .iter()
            .any(|id| dest == root().join(format!("skills-mapping-{id}")).join(name))
}

/// 返回规则涉及的挂载位置和异常，供列表、预览、同步共用。
pub fn inspect(rule: &Rule) -> SkillMappingView {
    let src = library().join(&rule.skill);
    let exists = src.join("SKILL.md").is_file() && !link::is_link(&src);
    let mut links = vec![];
    let mut state = if exists { State::Ok } else { State::Broken };
    for a in targets() {
        let path = a.skills_dir().join(&rule.skill);
        let dest = destination(&path);
        let wanted = rule.allows(a.id());
        let present = path.exists() || link::is_link(&path);
        if !wanted && !present {
            continue;
        }
        let (s, note) = if link::is_link(&a.skills_dir()) {
            (State::Broken, Some("skills 根目录是链接，请先检查".into()))
        } else if !present {
            (State::Missing, Some("待挂载".into()))
        } else if wanted && dest.as_ref() == Some(&src) && exists {
            (State::Ok, None)
        } else if dest.as_ref().is_some_and(|d| managed(d, &rule.skill)) {
            (
                State::Broken,
                Some(
                    if wanted {
                        "需要重建"
                    } else {
                        "需要撤销"
                    }
                    .into(),
                ),
            )
        } else {
            (
                State::Broken,
                Some("同名真实目录或外部链接，请先处理".into()),
            )
        };
        if s == State::Broken || state == State::Ok {
            state = s;
        }
        links.push(PrivateLinkView {
            agent: a.id().into(),
            label: a.label().into(),
            path: crate::config::contract_tilde(&path),
            state: s,
            actual: dest.map(|_| link::detect_link_kind(&path)),
            note,
        });
    }
    SkillMappingView {
        skill: rule.skill.clone(),
        agents: rule.agents.clone(),
        exclude: rule.exclude.clone(),
        disabled: rule.disabled,
        store_path: crate::config::contract_tilde(&src),
        store_exists: exists,
        links,
        state,
        mode: rule.mode,
    }
}

/// 仅创建真正的目录链接；自动模式失败时在 Windows 尝试目录连接，绝不复制。
fn mount(path: &Path, src: &Path, mode: LinkMode) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    if mode == LinkMode::Auto {
        if let Err(err) = link::create_link(path, src, LinkMode::Symlink) {
            if !cfg!(windows) {
                return Err(err);
            }
            link::create_link(path, src, LinkMode::Junction)?;
        }
    } else {
        link::create_link(path, src, mode)?;
    }
    Ok(())
}

/// 比对单项规则与磁盘。先检查所有冲突，再撤销多余链接，最后补齐缺少的链接。
pub fn reconcile(rule: &Rule, dry: bool) -> Result<Vec<String>> {
    reconcile_except(rule, dry, None)
}

/// 导入前仅跳过将被移走的来源，提前发现其余位置的同名冲突。
fn reconcile_except(rule: &Rule, dry: bool, source: Option<&Path>) -> Result<Vec<String>> {
    let src = library().join(&rule.skill);
    if !dry {
        ensure!(
            src.join("SKILL.md").is_file() && !link::is_link(&src),
            "找不到原件 {}",
            src.display()
        );
    }
    let mut remove = vec![];
    let mut add = vec![];
    let mut log = vec![];
    for a in targets() {
        let dir = a.skills_dir();
        let path = dir.join(&rule.skill);
        if source == Some(path.as_path()) {
            continue;
        }
        let wanted = rule.allows(a.id());
        if !wanted && !path.exists() && !link::is_link(&path) {
            continue;
        }
        ensure!(
            !link::is_link(&dir),
            "{} 是目录链接，请先检查",
            dir.display()
        );
        if let Some(dest) = destination(&path) {
            if wanted && dest == src {
                continue;
            }
            ensure!(
                managed(&dest, &rule.skill),
                "保留外部链接 {}，请先处理",
                path.display()
            );
            log.push(format!("[撤销] {} → {}", rule.skill, a.id()));
            remove.push(path.clone());
        } else {
            ensure!(
                !path.exists() && !link::is_link(&path),
                "保留同名目录或未知链接 {}，请先处理",
                path.display()
            );
        }
        if wanted {
            log.push(format!("[挂载] {} → {}", rule.skill, a.id()));
            add.push(path);
        }
    }
    if !dry {
        for path in remove {
            ensure!(
                destination(&path).is_some_and(|d| managed(&d, &rule.skill)),
                "链接已变化：{}",
                path.display()
            );
            fs::remove_dir(&path).or_else(|_| fs::remove_file(&path))?;
        }
        for path in add {
            mount(&path, &src, rule.mode)
                .with_context(|| format!("挂载失败 {}", path.display()))?;
        }
    }
    Ok(log)
}

/// 保护旧库中未纳入版本管理的原始对话，迁移后仍按目录名忽略。
pub fn prepare_library() -> Result<()> {
    ensure!(!link::is_link(&library()), "原件库不能是链接");
    fs::create_dir_all(library())?;
    if root().join(".git").exists() {
        let ignore = library().join(".gitignore");
        ensure!(!link::is_link(&ignore), "请检查 {}", ignore.display());
        if !ignore.exists() {
            fs::write(ignore, "*/source-corpus/\n")?;
        }
    }
    Ok(())
}

/// 预览或执行迁移与同步。旧专用规则沿用，旧收藏先写停用记录再移动。
pub fn sync(dry: bool) -> Result<Vec<String>> {
    let mut cfg = Config::load()?;
    let items = catalog(&cfg.skills)?;
    let mut log = vec![];
    let mut moves = vec![];
    let mut changed = false;
    for (name, (path, rule)) in &items {
        let dst = library().join(name);
        ensure!(
            path.join("SKILL.md").is_file(),
            "缺少原件 {}",
            path.display()
        );
        if path != &dst {
            ensure!(!dst.exists(), "不能覆盖 {}", dst.display());
            log.push(format!(
                "[移入] {} → skills-library（{}）",
                path.display(),
                rule.label()
            ));
            moves.push((path, dst));
            if rule.disabled && !cfg.skills.mapping_for(name).is_some_and(|m| m.disabled) {
                cfg.skills.upsert_mapping(rule.clone());
                changed = true;
            }
        }
        log.extend(reconcile(rule, true)?);
    }
    if !dry && !log.is_empty() {
        prepare_library()?;
        if changed {
            cfg.save()?;
        }
        for (path, dst) in moves {
            fs::rename(path, &dst).with_context(|| format!("移入失败 {}", path.display()))?;
        }
        for (_, rule) in items.values() {
            reconcile(rule, false)?;
        }
    }
    if log.is_empty() {
        log.push("无需变更".into());
    }
    Ok(log)
}

/// 拒绝绕过迁移直接安装或更新，防止同一 skill 同时出现在两个库。
pub fn ready(cfg: &SkillsConfig) -> Result<()> {
    for (name, (path, _)) in catalog(cfg)? {
        ensure!(
            path == library().join(name),
            "请先在 Skills 页同步原件与链接，或执行 agentcenter skills sync（待迁移 {}）",
            path.display()
        );
    }
    Ok(())
}

/// 修改单项规则并立即同步。配置写入失败时按旧规则还原链接。
pub fn set_scope(name: &str, scope: &str, mut ids: Vec<String>) -> Result<String> {
    validate_name(name)?;
    let mut cfg = Config::load()?;
    ready(&cfg.skills)?;
    let old = cfg
        .skills
        .mapping_for(name)
        .cloned()
        .unwrap_or_else(|| common(name));
    let mut rule = common(name);
    rule.mode = old.mode;
    ids.sort();
    ids.dedup();
    match scope {
        "allow" => rule.agents = ids,
        "exclude" => rule.exclude = ids,
        "disabled" if ids.is_empty() => rule.disabled = true,
        "common" if ids.is_empty() => {}
        _ => bail!("请选择通用、白名单、黑名单或停用，只有名单可指定 agent"),
    }
    if scope == "common" {
        cfg.skills.remove_mapping(name);
    } else {
        rule.validate()?;
        cfg.skills.upsert_mapping(rule.clone());
    }
    reconcile(&rule, true)?;
    if let Err(e) = reconcile(&rule, false).and_then(|_| cfg.save()) {
        if let Err(restore) = reconcile(&old, false) {
            bail!("{e:#}，恢复失败：{restore:#}");
        }
        return Err(e);
    }
    Ok(format!("{name} 已设为{}，已同步链接", rule.label()))
}

/// 导入一个真实目录并应用使用范围。未指定名单时沿用既有配置。
pub fn import(src: &Path, ids: Vec<String>) -> Result<String> {
    let name = src
        .file_name()
        .and_then(|n| n.to_str())
        .context("目录名无效")?;
    validate_name(name)?;
    let cfg = Config::load()?;
    ready(&cfg.skills)?;
    let dst = library().join(name);
    ensure!(
        !dst.exists()
            && !link::is_link(&dst)
            && !link::is_link(src)
            && src.join("SKILL.md").is_file(),
        "原件已存在或来源无效：{name}"
    );
    let mut rule = cfg
        .skills
        .mapping_for(name)
        .cloned()
        .unwrap_or_else(|| common(name));
    let private = !ids.is_empty();
    if private {
        rule = common(name);
        rule.agents = ids;
        rule.validate()?;
    }
    ensure!(
        !link::is_link(src.parent().context("缺少父目录")?),
        "来源根目录是链接"
    );
    reconcile_except(&rule, true, Some(src))?;
    prepare_library()?;
    fs::rename(src, &dst)?;
    if private {
        // 原件一旦进入库，不能因为配置写入失败而被下一次同步当成通用项。
        let mut updated = cfg;
        updated.skills.upsert_mapping(rule.clone());
        if let Err(e) = updated.save() {
            fs::rename(&dst, src)?;
            return Err(e);
        }
    }
    reconcile(&rule, false).context("原件已移入，链接同步失败，请运行 agentcenter skills sync")?;
    Ok(format!("已移入原件库并同步：{name}（{}）", rule.label()))
}

/// 兼容原有 private add 命令，已有原件只改规则，散落目录先移入。
pub fn private_add(name: &str, ids: Vec<String>) -> Result<String> {
    validate_name(name)?;
    ensure!(
        !ids.is_empty() && ids.iter().all(|id| agents::find(id).is_some()),
        "请指定有效的 agent"
    );
    if !library().join(name).exists() {
        for a in targets()
            .into_iter()
            .filter(|a| ids.iter().any(|id| id == a.id()))
        {
            let path = a.skills_dir().join(name);
            if path.join("SKILL.md").is_file() && !link::is_link(&path) {
                return import(&path, ids);
            }
        }
    }
    set_scope(name, "allow", ids)
}

/// 保留旧命令语义，取消专用时改为通用，或撤销挂载并将原件移到历史备份。
pub fn remove_private(name: &str, to_shared: bool) -> Result<String> {
    let mut cfg = Config::load()?;
    ready(&cfg.skills)?;
    ensure!(
        cfg.skills
            .mapping_for(name)
            .is_some_and(|m| !m.agents.is_empty()),
        "没有 {name} 的白名单"
    );
    if to_shared {
        return set_scope(name, "common", vec![]);
    }
    let mut rule = common(name);
    rule.disabled = true;
    reconcile(&rule, false)?;
    let path = link::move_to_backup(&library().join(name))?;
    cfg.skills.remove_mapping(name);
    cfg.save()?;
    Ok(format!("已移至 {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 检查四种范围、未知 agent 和互斥规则，不访问用户文件。
    #[test]
    fn scope_matrix() {
        let mut r = common("demo");
        assert!(r.allows("codex") && r.allows("cursor"));
        r.agents.push("codex".into());
        assert!(r.validate().is_ok() && r.allows("codex") && !r.allows("cursor"));
        r.exclude.push("cursor".into());
        assert!(r.validate().is_err());
        r.agents.clear();
        assert!(
            r.validate().is_ok() && r.allows("codex") && !r.allows("cursor") && r.allows("new")
        );
        r.disabled = true;
        assert!(r.validate().is_err());
        r.exclude.clear();
        assert!(r.validate().is_ok() && !r.allows("codex"));
        r.disabled = false;
        assert!(r.validate().is_err());
        r.exclude.push("typo".into());
        assert!(r.validate().is_err());
        for bad in ["../test", r"..\test", "", "a&b", ".system", "D:foo"] {
            assert!(validate_name(bad).is_err());
        }
    }
}
