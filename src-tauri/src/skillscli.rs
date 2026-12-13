//! 复用本机已有的 skills CLI。仅子进程使用临时用户目录，真实目录只由 AgentCenter 修改。
use crate::{
    config::Config,
    link, skill_library as lib,
    skills::skill_lock_path,
    types::{ManagedSkill, RunResult},
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// 清理终端控制序列，把带颜色的原始输出变成可读的纯文本。
///
/// `skills` CLI 用 ANSI 转义码上色，还会用 `\r` + 光标控制画加载动画。
/// 直接透传到界面就是一片 `[38;5;145m` 这种乱码，所以必须处理：
///
/// 1. 去掉 CSI 序列（`ESC [ ... 终止字节`），覆盖颜色、光标移动、清屏
/// 2. 去掉 OSC 序列（`ESC ] ... BEL/ST`），覆盖标题设置之类
/// 3. `\r` 退回行首重绘的动画帧只保留最后一次，否则会出现几百行重复
/// 4. 连续重复行去重，进一步压缩加载动画的残渣
fn strip_ansi(input: &str) -> String {
    // 第一遍：剥掉转义序列，保留 \r 供下一步处理
    let mut cleaned = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if c != '\x1b' {
            cleaned.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                // CSI：吃掉 '[' 之后直到 0x40..=0x7E 的终止字节
                chars.next();
                for c2 in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c2) {
                        break;
                    }
                }
            }
            Some(']') => {
                // OSC：吃掉直到 BEL 或 ESC \
                chars.next();
                while let Some(c2) = chars.next() {
                    if c2 == '\x07' {
                        break;
                    }
                    if c2 == '\x1b' {
                        if chars.peek() == Some(&'\\') {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            // 单个 ESC + 一个字符的序列，整体丢掉
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }

    // 第二遍：逐行处理。同一行里出现多次 \r 说明是动画重绘，
    // 只保留最后一个 \r 之后的内容。
    let mut out = String::with_capacity(cleaned.len());
    for line in cleaned.lines() {
        let visible = match line.rfind('\r') {
            Some(idx) => &line[idx + 1..],
            None => line,
        };
        let trimmed = visible.trim_end();
        // 加载动画会留下大量空行，跳过
        if trimmed.is_empty() && !out.is_empty() {
            continue;
        }
        out.push_str(trimmed);
        out.push('\n');
    }

    // 第三遍：连续重复的行只留一份
    let mut result = String::with_capacity(out.len());
    let mut prev: Option<&str> = None;
    for line in out.lines() {
        if Some(line) == prev {
            continue;
        }
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(line);
        prev = Some(line);
    }

    result.trim().to_string()
}

/// 把命令输出整理成 [`RunResult`]。
///
/// 同时保留 stdout 和 stderr，因为 `skills` 的部分信息只出现在 stderr。
/// 输出里的 ANSI 控制序列会在这里被剥掉，界面拿到的就是纯文本。
fn to_result(out: std::process::Output) -> RunResult {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    let mut merged = String::new();
    let s = strip_ansi(&stdout);
    if !s.is_empty() {
        merged.push_str(&s);
    }
    let e = strip_ansi(&stderr);
    if !e.is_empty() {
        if !merged.is_empty() {
            merged.push('\n');
        }
        merged.push_str(&e);
    }

    let code = out.status.code().unwrap_or(-1);
    RunResult {
        ok: out.status.success(),
        exit_code: code,
        output: merged,
    }
}

/// 读取 lock 文件，组装成受管 skill 清单。
///
/// 直接读 JSON 而不是调 `skills list --json`，原因有两条：
/// 一是 `list` 的 `agents` 字段给的是显示名不是路径，信息量更低；
/// 二是读文件不受 CLI 是否存在的影响，界面不会因为没装 npx 就空白。
pub fn list_managed() -> anyhow::Result<Vec<ManagedSkill>> {
    let path = skill_lock_path();
    if !path.exists() {
        return Ok(Vec::new());
    }

    let text = std::fs::read_to_string(&path)?;
    let json: serde_json::Value = serde_json::from_str(&text)?;

    let Some(skills) = json.get("skills").and_then(|v| v.as_object()) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for (name, entry) in skills {
        let get_str = |k: &str| {
            entry
                .get(k)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        };

        out.push(ManagedSkill {
            name: name.clone(),
            source: get_str("source"),
            source_type: get_str("sourceType"),
            r#ref: entry
                .get("ref")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            hash_short: get_str("skillFolderHash").chars().take(8).collect(),
            installed_at: get_str("installedAt"),
            updated_at: get_str("updatedAt"),
            // 检查过才有结论，初始为未检查
            has_update: None,
        });
    }

    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// 按显式路径、全局 npm 包、最近使用的 npx 缓存查找现有入口，绝不自动下载工具。
fn cli_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("AGENTCENTER_SKILLS_CLI") {
        let path = PathBuf::from(path);
        ensure!(
            path.is_absolute() && path.is_file(),
            "AGENTCENTER_SKILLS_CLI 必须指向本机的 cli.mjs"
        );
        return Ok(path);
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path).filter(|d| d.is_absolute()) {
            for base in [dir.clone(), dir.join("../lib")] {
                let file = base.join("node_modules/skills/dist/cli.mjs");
                if file.is_file() {
                    return Ok(file);
                }
            }
        }
    }
    let cache = std::env::var_os("npm_config_cache")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if cfg!(windows) {
                dirs::cache_dir().unwrap_or_default().join("npm-cache")
            } else {
                dirs::home_dir().unwrap_or_default().join(".npm")
            }
        });
    fs::read_dir(cache.join("_npx"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join("node_modules/skills/dist/cli.mjs"))
        .filter(|p| p.is_file())
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
        .context(
            "未找到已安装或缓存的 skills CLI，请用 AGENTCENTER_SKILLS_CLI 指向已有的 dist/cli.mjs",
        )
}

/// 本次任务独占的临时目录，防止多个进程同时改写同一份版本记录。
struct Stage(PathBuf);
impl Stage {
    /// 在原件同卷创建工作区，便于安装完成后直接移动目录。
    fn new() -> Result<Self> {
        let parent = lib::root().join("backup");
        fs::create_dir_all(&parent)?;
        let path = parent.join("skills-running");
        fs::create_dir(&path)
            .with_context(|| format!("已有任务运行或临时目录未清理：{}", path.display()))?;
        Ok(Self(path))
    }
    /// 返回临时公共库，只有子进程能通过默认路径看到它。
    fn skills(&self) -> PathBuf {
        self.0.join(".agents/skills")
    }
    /// 返回临时版本记录路径，保留官方格式和来源信息。
    fn lock(&self) -> PathBuf {
        self.0.join(".agents/.skill-lock.json")
    }
    /// 指定独立家目录，清除可能把更新导向用户真实 agent 的路径覆盖项。
    fn command(&self, cli: &Path, args: &[&str]) -> Command {
        let mut cmd = crate::proc::new("node");
        cmd.arg(cli)
            .args(args)
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("APPDATA", self.0.join("AppData/Roaming"))
            .env("LOCALAPPDATA", self.0.join("AppData/Local"))
            .env("XDG_CONFIG_HOME", self.0.join(".config"))
            .env("DISABLE_TELEMETRY", "1");
        for key in [
            "XDG_STATE_HOME",
            "FLATPAK_XDG_CONFIG_HOME",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "HERMES_HOME",
            "VIBE_HOME",
            "AUTOHAND_HOME",
            "GROK_HOME",
            "SARVAM_HOME",
            "REASONIX_HOME",
            "OPENCLAW_HOME",
            "OPENCLAW_STATE_DIR",
            "AGENTCENTER_HOME",
        ] {
            cmd.env_remove(key);
        }
        cmd
    }
}
impl Drop for Stage {
    /// 仅清理刚刚独占创建的临时副本，真实旧版存放在独立的历史备份中。
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 校验锁文件和其中的目录名。损坏的锁文件必须保留，不能按空库处理。
fn parse_lock(bytes: &[u8]) -> Result<Value> {
    let json: Value = serde_json::from_slice(bytes)?;
    for name in json["skills"]
        .as_object()
        .context("版本记录缺少 skills")?
        .keys()
    {
        lib::validate_name(name)?;
    }
    Ok(json)
}

/// 只把成功写入临时库、来源明确且有版本记录的 skill 传回。失败时还原已替换的原件。
fn publish(
    stage: &Stage,
    original: Option<Vec<u8>>,
    adding: bool,
    names: &[String],
) -> Result<Vec<String>> {
    let cfg = Config::load()?;
    lib::ready(&cfg.skills)?;
    let old = original.as_deref().map(parse_lock).transpose()?;
    let mut next =
        parse_lock(&fs::read(stage.lock()).context("没有生成版本记录，未导入，请使用可跟踪来源")?)?;
    let mut changes = vec![];
    for (name, entry) in next["skills"].as_object().unwrap() {
        let before = old
            .as_ref()
            .map(|j| &j["skills"][name])
            .unwrap_or(&Value::Null);
        let src = stage.skills().join(name);
        let dst = lib::library().join(name);
        if !adding && !names.is_empty() && !names.contains(name) {
            continue;
        }
        if adding {
            ensure!(
                !dst.exists() && before.is_null(),
                "已有同名 skill {name}，请用更新命令或先处理冲突"
            );
        } else {
            ensure!(!before.is_null(), "更新产生未请求的新条目 {name}");
            if before == entry
                && (!src.is_dir()
                    || (dst.is_dir() && link::sha256_dir(&src)? == link::sha256_dir(&dst)?))
            {
                continue;
            }
            ensure!(
                dst.join("SKILL.md").is_file(),
                "缺少原件 {name}，未覆盖版本记录"
            );
        }
        ensure!(
            entry["source"].is_string() && src.join("SKILL.md").is_file() && !link::is_link(&src),
            "缺少有效的第三方原件 {name}"
        );
        for file in walkdir::WalkDir::new(&src) {
            ensure!(
                !file?.file_type().is_symlink(),
                "第三方目录中包含外部链接：{name}"
            );
        }
        let rule = cfg
            .skills
            .mapping_for(name)
            .cloned()
            .unwrap_or_else(|| lib::common(name));
        lib::reconcile(&rule, true)?;
        changes.push((src, dst, rule));
    }
    if adding {
        ensure!(
            !changes.is_empty(),
            "未生成可跟踪的第三方 skill，未修改原件库"
        );
    }
    if let Some(mut merged) = old {
        for (_, _, rule) in &changes {
            merged["skills"][&rule.skill] = next["skills"][&rule.skill].clone();
        }
        next = merged;
    }
    if changes.is_empty() {
        return Ok(vec!["没有需要替换的原件".into()]);
    }
    let lock = skill_lock_path();
    ensure!(
        read_original()? == original,
        "任务期间版本记录已改变，请重试"
    );
    lib::prepare_library()?;
    let pending = stage.0.join("next-lock.json");
    fs::write(&pending, serde_json::to_vec_pretty(&next)?)?;
    if original.is_some() {
        link::backup_file_copy(&lock)?;
    }
    let mut moved = vec![];
    let commit = (|| -> Result<()> {
        for (src, dst, _) in &changes {
            let backup = if dst.exists() {
                Some(link::move_to_backup(dst)?)
            } else {
                None
            };
            moved.push((src, dst, backup));
            fs::rename(src, dst)?;
        }
        fs::rename(&pending, &lock)?;
        Ok(())
    })();
    if let Err(err) = commit {
        for (src, dst, backup) in moved.into_iter().rev() {
            if !src.exists() {
                fs::rename(dst, src)?;
            }
            if let Some(path) = backup {
                fs::rename(path, dst)?;
            }
        }
        return Err(err);
    }
    let mut log = vec![];
    for (_, _, rule) in changes {
        lib::reconcile(&rule, false)
            .context("原件与版本记录已保存，链接未全部同步，请执行 agentcenter skills sync")?;
        log.push(format!("[已同步] {}（{}）", rule.skill, rule.label()));
    }
    Ok(log)
}

/// 读取真实版本记录，区分首次使用和读取失败。
fn read_original() -> Result<Option<Vec<u8>>> {
    let path = skill_lock_path();
    if !path.try_exists()? {
        return Ok(None);
    }
    Ok(Some(fs::read(path)?))
}

/// 执行指定操作，检查只读副本，安装使用空库，更新以现有原件的副本为起点。
fn run(action: &str, source: Option<&str>, names: &[String]) -> Result<RunResult> {
    let cfg = Config::load()?;
    let adding = action == "add";
    if action != "check" {
        lib::ready(&cfg.skills)?;
    }
    // 调用时会切换工作目录，保留调用者传入的本地相对路径语义。
    let local = source
        .filter(|value| {
            value.starts_with("./")
                || value.starts_with("../")
                || value.starts_with(".\\")
                || value.starts_with("..\\")
        })
        .map(|value| {
            std::env::current_dir().map(|dir| dir.join(value).to_string_lossy().into_owned())
        })
        .transpose()?;
    let source = local.as_deref().or(source);
    let mut args = vec![action, "-g"];
    if action != "check" {
        args.push("-y");
    }
    if let Some(source) = source {
        ensure!(
            !source.trim().is_empty() && !source.starts_with('-'),
            "请输入仓库名或来源地址"
        );
        args.extend(["-a", "universal", "--copy"]);
        args.insert(1, source);
    }
    for name in names {
        lib::validate_name(name)?;
        ensure!(!name.starts_with('-'), "名称不能以连字符开头");
        if adding {
            args.push("--skill");
        }
        args.push(name);
    }
    let cli = cli_path()?;
    let stage = Stage::new()?;
    fs::create_dir_all(stage.skills())?;
    let original = read_original()?;
    if let Some(bytes) = &original {
        let lock = parse_lock(bytes)?;
        if !adding {
            fs::write(stage.lock(), bytes)?;
            let items = lib::catalog(&cfg.skills)?;
            for name in lock["skills"].as_object().unwrap().keys() {
                if !names.is_empty() && !names.contains(name) {
                    continue;
                }
                if let Some((src, _)) = items.get(name) {
                    if src.is_dir() {
                        link::copy_dir_recursive(src, &stage.skills().join(name))?;
                    }
                }
            }
        }
    }
    let mut result = to_result(
        stage
            .command(&cli, &args)
            .output()
            .context("无法运行本机 skills CLI")?,
    );
    // 上游输出中的安装建议会绕过使用范围，统一指向 AgentCenter 入口。
    result.output = result
        .output
        .replace(
            "npx skills add <package> -g",
            "agentcenter skills add <package>",
        )
        .replace("npx skills update", "agentcenter skills update");
    if result.ok && action != "check" && (adding || original.is_some() || stage.lock().exists()) {
        let log = publish(&stage, original, adding, names)
            .with_context(|| format!("{}\n导入失败", result.output))?;
        result.output.push_str(&format!("\n{}", log.join("\n")));
    }
    Ok(result)
}

/// 检查更新，保留官方退出码和输出，实际原件不变。
pub fn check_updates() -> RunResult {
    run("check", None, &[]).unwrap_or_else(|e| RunResult::failure(-1, format!("{e:#}")))
}
/// 安装指定来源和可选名称，默认遵循通用规则。
pub fn add(source: &str, names: &[String]) -> RunResult {
    run("add", Some(source), names).unwrap_or_else(|e| RunResult::failure(-1, format!("{e:#}")))
}
/// 更新指定 skill 或全部，保留现有名单和标签。
pub fn update(names: &[String]) -> RunResult {
    run("update", None, names).unwrap_or_else(|e| RunResult::failure(-1, format!("{e:#}")))
}
