//! 从 Agent 配置导入主库。预览与确认使用同一份计算逻辑，只有确认能写文件。
//! 界面仅选择候选编号，不能提交密钥、端点或任意文件内容。

use super::model::{ModelSpec, Provider, ProviderKind};
use super::safe_write::{hash_bytes, hash_file};
use super::scan::{AgentScan, FoundProvider};
use super::store;
use crate::types::{
    ProviderImportGroup, ProviderImportOption, ProviderImportPreview, ProviderImportRow,
    ProviderImportSettings,
};
use anyhow::{ensure, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// 返回能读取至少一项输入输出参数的 Agent。Claude、Codex、Gemini 当前只提供模型 ID。
fn parameter_sources() -> Vec<(String, String)> {
    crate::agents::provider_capable()
        .into_iter()
        .filter(|a| !matches!(a.id(), "claude" | "codex" | "gemini"))
        .map(|a| (a.id().into(), a.label().into()))
        .collect()
}

/// 读取导入偏好和可选项，避免为显示设置而访问各个 Agent 的凭证。
pub fn settings() -> Result<ProviderImportSettings> {
    let config = crate::config::Config::load()
        .map_err(|_| anyhow::anyhow!("无法读取 agentcenter.toml，请检查文件格式和访问权限"))?;
    Ok(ProviderImportSettings {
        preferred_agent: config.provider_import.preferred_agent,
        agents: parameter_sources(),
    })
}

/// 校验界面选择并持久保存。空值表示恢复手动选择，不改变任何 Provider。
pub fn set_preference(agent: &str) -> Result<()> {
    ensure!(
        agent.is_empty() || parameter_sources().iter().any(|(id, _)| id == agent),
        "该 Agent 不支持读取模型输入输出参数"
    );
    crate::config::save_import_preference(&crate::config::config_path(), agent)
}

/// 候选的真实值只在本次调用中存在，不序列化到预览。
#[derive(PartialEq)]
enum Change {
    Key(String),
    Protocol(String, ProviderKind),
    Model,
    Field(String, Value),
}

/// 主库副本包含待新增的空记录。没有选择密钥的新增记录不会写入。
#[derive(Default)]
struct Plan {
    preview: ProviderImportPreview,
    providers: Vec<Provider>,
    changes: Vec<Change>,
    original_count: usize,
    master_hash: String,
}

/// 对端点只忽略主机大小写和末尾斜杠。协议和路径不能混用，以免把密钥交给错误地址。
fn endpoint(url: &str) -> Option<String> {
    let (scheme, rest) = url.trim().trim_end_matches('/').split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if !matches!(scheme.as_str(), "http" | "https")
        || host.is_empty()
        || rest.contains(['@', '?', '#', '$', '{', '}', '\\'])
        || rest.chars().any(char::is_whitespace)
    {
        return None;
    }
    Some(format!("{scheme}://{}/{path}", host.to_ascii_lowercase()))
}

/// 只接收配置里的明文，跳过命令、变量引用、掩码与常见占位符，不执行表达式。
fn key_of(found: &FoundProvider) -> Option<&str> {
    let s = found.import_key.0.trim();
    if s.is_empty()
        || s.starts_with(['!', '$', '{', '<', '%'])
        || s.contains(['*', '•'])
        || s.chars().any(char::is_whitespace)
        || s.ends_with("_API_KEY")
        || matches!(
            s.to_ascii_lowercase().as_str(),
            "null" | "none" | "undefined" | "redacted" | "your-api-key" | "dummy"
        )
    {
        return None;
    }
    Some(s)
}

/// 返回只用于人工辨认的短指纹。实际判等使用完整密钥。
fn fingerprint(key: &str) -> String {
    if key.is_empty() {
        return String::new();
    }
    format!("指纹 {}", &hash_bytes(key.as_bytes())[..8])
}

/// 为同名不同地址生成不冲突的主库 ID，保留原有记录及其分配。
fn unique_id(raw: &str, providers: &[Provider]) -> String {
    let clean: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    let base = match clean.trim_matches(['-', '.']) {
        "" => "imported",
        s => s,
    };
    let mut id = base.to_string();
    let mut n = 2;
    while providers.iter().any(|p| p.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// 显示单个字段的原值或候选值，空数组和未设置的值不参与覆盖。
fn display(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "是" } else { "否" }.into(),
        Value::String(s) => s.trim().into(),
        Value::Array(a) => a.iter().map(display).collect::<Vec<_>>().join("、"),
        _ => v.to_string(),
    }
}

/// 把相同候选合并来源，不同候选保留给用户选择。返回值通过 rows 和 changes 累积。
fn offer(
    rows: &mut Vec<ProviderImportRow>,
    changes: &mut Vec<Change>,
    action: &str,
    model: &str,
    label: &str,
    current: String,
    source: &str,
    value: String,
    change: Change,
) {
    let index = rows
        .iter()
        .position(|r| r.action == action && r.model == model && r.label == label);
    let row = match index {
        Some(i) => &mut rows[i],
        None => {
            rows.push(ProviderImportRow {
                action: action.into(),
                model: model.into(),
                label: label.into(),
                current,
                preferred_id: None,
                options: vec![],
            });
            rows.last_mut().unwrap()
        }
    };
    if let Some(opt) = row.options.iter_mut().find(|o| changes[o.id] == change) {
        if !opt.source.split("、").any(|s| s == source) {
            opt.source.push_str("、");
            opt.source.push_str(source);
        }
    } else {
        row.options.push(ProviderImportOption {
            id: changes.len(),
            source: source.into(),
            value,
        });
        changes.push(change);
    }
}

/// 枚举已知模型字段。价格逐项处理，以免替换输入价格时丢失输出或缓存价格。
const FIELDS: &[(&str, &str)] = &[
    ("name", "名称"),
    ("contextWindow", "上下文长度"),
    ("maxOutputTokens", "最大输出长度"),
    ("inputModalities", "输入类型"),
    ("outputModalities", "输出类型"),
    ("reasoning", "支持推理"),
    ("reasoningEfforts", "推理档位"),
    ("defaultEffort", "默认推理档位"),
    ("toolCall", "工具调用"),
    ("cost.input", "输入价格"),
    ("cost.output", "输出价格"),
    ("cost.cacheRead", "缓存读取价格"),
    ("cost.cacheWrite", "缓存写入价格"),
];

/// 生成一个端点的所有候选。按模型 ID 精确匹配，协议只调整来源 Agent。
fn group_for(
    target: &Provider,
    is_new: bool,
    sources: &[(&str, &FoundProvider)],
    changes: &mut Vec<Change>,
    preferred: &str,
) -> Result<ProviderImportGroup> {
    let mut rows = vec![];
    // 用模型和字段定位首选值，不能用展示字符串识别来源，也不能调整全局扫描顺序影响密钥。
    let mut preferred_values = BTreeMap::new();
    for &(agent, found) in sources {
        let source = if agent == "dsh" {
            format!(
                "dsh / {} / {}",
                found.location.split('/').next().unwrap_or(""),
                found.id
            )
        } else {
            format!("{agent} / {}", found.id)
        };
        if let Some(key) = key_of(found).filter(|k| *k != target.api_key) {
            offer(
                &mut rows,
                changes,
                "key",
                "",
                "API 密钥",
                fingerprint(&target.api_key),
                &source,
                fingerprint(key),
                Change::Key(key.into()),
            );
        }
        if let Some(kind) = found.api_kind.filter(|k| *k != target.kind_for(agent)) {
            offer(
                &mut rows,
                changes,
                "protocol",
                "",
                &format!("{agent} 协议"),
                target.kind_for(agent).label().into(),
                &source,
                kind.label().into(),
                Change::Protocol(agent.into(), kind),
            );
        }
        for model in found.models.iter().filter(|m| !m.id.trim().is_empty()) {
            let current = target.find_model(&model.id);
            if current.is_none() {
                offer(
                    &mut rows,
                    changes,
                    "model",
                    &model.id,
                    "新增模型",
                    String::new(),
                    &source,
                    model.id.clone(),
                    Change::Model,
                );
            }
            let old = serde_json::to_value(current)?;
            let new = serde_json::to_value(model)?;
            for &(field, label) in FIELDS {
                // 有首选来源时，其他客户端的能力子集只代表该客户端的限制。
                // 例如 Pi 只配置 text，不能据此建议删掉主库已有的 image。
                if field == "inputModalities"
                    && !preferred.is_empty()
                    && agent != preferred
                    && current.is_some_and(|m| {
                        model.input_modalities.len() < m.input_modalities.len()
                            && model
                                .input_modalities
                                .iter()
                                .all(|v| m.input_modalities.contains(v))
                    })
                {
                    continue;
                }
                let previous = field.split('.').fold(&old, |v, k| &v[k]);
                let next = field.split('.').fold(&new, |v, k| &v[k]);
                if display(next).is_empty() {
                    continue;
                }
                if agent == preferred
                    && matches!(
                        field,
                        "inputModalities"
                            | "outputModalities"
                            | "contextWindow"
                            | "maxOutputTokens"
                    )
                {
                    // 同一 Agent 多份配置给出了不同值时仍需用户决定，包含与主库相同的值。
                    let slot = preferred_values
                        .entry((model.id.clone(), field))
                        .or_insert(Some(next.clone()));
                    if slot.as_ref() != Some(next) {
                        *slot = None;
                    }
                }
                if next == previous {
                    continue;
                }
                offer(
                    &mut rows,
                    changes,
                    "field",
                    &model.id,
                    label,
                    display(previous),
                    &source,
                    display(next),
                    Change::Field(field.into(), next.clone()),
                );
            }
        }
    }
    // 相同值的来源已经合并。单独标记候选编号，保留其他来源供手动改选。
    for row in &mut rows {
        row.preferred_id = row.options.iter().find_map(|opt| {
            let Change::Field(field, value) = &changes[opt.id] else {
                return None;
            };
            let wanted = preferred_values
                .get(&(row.model.clone(), field.as_str()))?
                .as_ref()?;
            (wanted == value).then_some(opt.id)
        });
    }
    // 同一模型的新增操作排在字段之前，确保确认阶段可以检查父项是否已选择。
    rows.sort_by_key(|r| match r.action.as_str() {
        "key" => 0,
        "protocol" => 1,
        _ => 2,
    });
    Ok(ProviderImportGroup {
        id: target.id.clone(),
        name: target.name.clone(),
        base_url: target.base_url.clone(),
        kind: target.kind.label().into(),
        is_new,
        rows,
    })
}

/// 从指定主库和扫描结果生成计划，不写文件。版本覆盖主库字节、扫描顺序、模型及密钥。
fn plan(path: &Path, scans: &[AgentScan], preferred: &str) -> Result<Plan> {
    let master_hash = hash_file(path)?;
    let providers = store::load_from(&path.to_path_buf())
        .map_err(|_| anyhow::anyhow!("无法读取主库，请检查 providers.toml 的格式和访问权限"))?;
    let mut plan = Plan {
        original_count: providers.len(),
        providers,
        master_hash,
        ..Default::default()
    };
    let mut grouped: BTreeMap<String, Vec<(&str, &FoundProvider)>> = BTreeMap::new();
    // 用户修改偏好后，旧预览不能沿用新设置提交。
    let mut revision = serde_json::to_vec(&(preferred, scans))?;
    plan.preview.preferred_label = crate::agents::find(preferred)
        .map(|a| a.label().to_owned())
        .unwrap_or_default();
    revision.extend_from_slice(plan.master_hash.as_bytes());
    for scan in scans.iter().filter(|s| s.present) {
        if scan.providers.is_empty() || scan.unsupported_reason.is_some() {
            plan.preview.skipped.push(format!(
                "{} · {}",
                scan.agent,
                scan.unsupported_reason
                    .as_deref()
                    .unwrap_or("未读到 Provider，请检查配置格式或登录方式")
            ));
        }
        for found in &scan.providers {
            revision.extend_from_slice(hash_bytes(found.import_key.0.as_bytes()).as_bytes());
            let Some(url) = endpoint(&found.base_url).filter(|url| {
                Some(url) != endpoint(&super::claude_bridge::bridge_base_url()).as_ref()
            }) else {
                plan.preview.skipped.push(format!(
                    "{} / {} · 缺少可用的直连地址",
                    scan.agent, found.id
                ));
                continue;
            };
            grouped.entry(url).or_default().push((&scan.agent, found));
        }
    }
    plan.preview.revision = hash_bytes(&revision);
    for (url, sources) in grouped {
        let matches: Vec<_> = plan
            .providers
            .iter()
            .enumerate()
            .filter(|(_, p)| endpoint(&p.base_url).as_ref() == Some(&url))
            .map(|(i, _)| i)
            .collect();
        let is_new = matches.is_empty();
        let index = match matches.as_slice() {
            [i] => *i,
            [] => {
                let Some((_, found)) = sources.iter().find(|(_, f)| key_of(f).is_some()) else {
                    plan.preview.skipped.push(format!(
                        "{} / {} · 新增 Provider 需要明文 API 密钥",
                        sources[0].0, sources[0].1.id
                    ));
                    continue;
                };
                let id = unique_id(&found.id, &plan.providers);
                plan.providers.push(Provider {
                    name: if found.name.trim().is_empty() {
                        id.clone()
                    } else {
                        found.name.clone()
                    },
                    id,
                    base_url: found.base_url.trim().to_string(),
                    api_key: String::new(),
                    kind: found
                        .api_kind
                        .or_else(|| sources.iter().find_map(|(_, f)| f.api_kind))
                        .unwrap_or(ProviderKind::OpenaiChat),
                    agent_kinds: Default::default(),
                    models: vec![],
                    agents: vec![],
                    note: String::new(),
                    claude_model_map: Default::default(),
                    codex_requires_openai_auth: None,
                    codex_model: None,
                    codex_supports_websockets: None,
                    codex_model_catalog_url: None,
                });
                plan.providers.len() - 1
            }
            _ => {
                plan.preview
                    .skipped
                    .push(format!("{url} · 主库有多个相同地址，无法确定目标"));
                continue;
            }
        };
        let group = group_for(
            &plan.providers[index],
            is_new,
            &sources,
            &mut plan.changes,
            preferred,
        )?;
        if !group.rows.is_empty() {
            plan.preview.groups.push(group);
        }
    }
    Ok(plan)
}

/// 应用用户选择到内存副本，拒绝过期、重复、冲突和缺少父项的选择，最后一次性保存主库。
fn save(path: &Path, mut plan: Plan, revision: &str, ids: &[usize]) -> Result<usize> {
    ensure!(
        revision == plan.preview.revision,
        "主库、Agent 配置或导入设置已变化，请重新扫描"
    );
    let selected: BTreeSet<_> = ids.iter().copied().collect();
    ensure!(
        !selected.is_empty()
            && selected.len() == ids.len()
            && selected.iter().all(|&id| id < plan.changes.len()),
        "请选择有效的导入项"
    );
    for group in &plan.preview.groups {
        let target = plan
            .providers
            .iter_mut()
            .find(|p| p.id == group.id)
            .unwrap();
        for row in &group.rows {
            let mut picked = row.options.iter().filter(|o| selected.contains(&o.id));
            let Some(opt) = picked.next() else { continue };
            ensure!(picked.next().is_none(), "同一字段只能选择一个来源");
            match &plan.changes[opt.id] {
                Change::Key(key) => target.api_key.clone_from(key),
                Change::Protocol(agent, kind) => {
                    if *kind == target.kind {
                        target.agent_kinds.remove(agent);
                    } else {
                        target.agent_kinds.insert(agent.clone(), *kind);
                    }
                }
                Change::Model => target.models.push(ModelSpec::new(&row.model)),
                Change::Field(field, value) => {
                    let model = target
                        .models
                        .iter_mut()
                        .find(|m| m.id == row.model)
                        .ok_or_else(|| anyhow::anyhow!("请先勾选新增模型"))?;
                    let mut data = serde_json::to_value(&*model)?;
                    let mut slot = &mut data;
                    for key in field.split('.') {
                        slot = &mut slot[key];
                    }
                    *slot = value.clone();
                    *model = serde_json::from_value(data)?;
                }
            }
            ensure!(!target.api_key.is_empty(), "请为新增 Provider 选择密钥");
        }
    }
    let added = plan.providers.split_off(plan.original_count);
    plan.providers
        .extend(added.into_iter().filter(|p| !p.api_key.is_empty()));
    ensure!(
        hash_file(path)? == plan.master_hash,
        "主库已变化，请重新扫描"
    );
    store::save_to(&path.to_path_buf(), &plan.providers)?;
    Ok(selected.len())
}

/// 从所有已注册且支持读取 Provider 的 Agent 获得本轮扫描结果。
fn scan() -> Vec<AgentScan> {
    crate::agents::all()
        .iter()
        .filter_map(|a| a.provider_scan())
        .collect()
}

/// 返回只读预览。离开函数即释放本轮扫描持有的密钥。
pub fn preview() -> Result<ProviderImportPreview> {
    let preferred = settings()?.preferred_agent;
    Ok(plan(&store::path(), &scan(), &preferred)?.preview)
}

/// 按界面确认的版本及编号重新计算并写入，返回实际导入项数。
pub fn apply(revision: &str, ids: &[usize]) -> Result<usize> {
    let path = store::path();
    let preferred = settings()?.preferred_agent;
    save(&path, plan(&path, &scan(), &preferred)?, revision, ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::scan::{scan_opencode_in, scan_pi_in, scan_zcode_in};
    use std::{fs, path::PathBuf};

    /// 每个测试使用独立目录及虚构密钥，不改变真实家目录或进程环境。
    fn fixture(case: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("agentcenter").join(format!(
            "provider-import-{}-{}-{case}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("models.json"), r#"{"providers":{"sample":{"baseUrl":"https://SAMPLE.test/v1/","apiKey":"sk-test-only-pi-98765","api":"openai-responses","models":[{"id":"model-a","contextWindow":32768,"reasoning":false,"cost":{"input":1.5,"output":3.5}}]}}}"#).unwrap();
        fs::write(dir.join("opencode.jsonc"),r#"{
            // 地址相同，标识、密钥和协议不同
            "provider":{"other":{"npm":"@ai-sdk/anthropic","options":{"baseURL":"https://sample.test/v1","apiKey":"sk-test-only-other-4321"},
            "models":{"model-a":{"limit":{"context":65536,"output":1024}},"model-b":{}}}}
        }"#).unwrap();
        dir
    }

    /// 返回每行首项编号，模拟逐行明确勾选。
    fn first_choices(p: &Plan) -> Vec<usize> {
        p.preview
            .groups
            .iter()
            .flat_map(|g| g.rows.iter().map(|r| r.options[0].id))
            .collect()
    }

    /// 用真实的解析函数检查来源优先级，首选值排在后面也能正确选择，密钥和其他参数不受影响。
    #[test]
    fn model_source_is_field_specific_and_versioned() {
        let dir = fixture("preferred");
        let path = dir.join("providers.toml");
        fs::write(dir.join("config.json"), r#"{"provider":{"custom":{
            "kind":"anthropic","options":{"baseURL":"https://sample.test/v1","apiKey":"test-secret"},
            "models":{"model-a":{"limit":{"context":65536,"output":8192},
              "modalities":{"input":["text","image"],"output":["text"]},"reasoning":{"enabled":true}}}
        }}}"#).unwrap();
        let scans = [
            scan_pi_in(&dir),
            scan_opencode_in(&dir),
            scan_zcode_in(&dir),
        ];
        let p = plan(&path, &scans, "zcode").unwrap();
        assert_eq!(p.preview.preferred_label, "ZCode");
        let rows = &p.preview.groups[0].rows;
        let picked: Vec<_> = rows.iter().filter_map(|r| r.preferred_id).collect();
        assert_eq!(picked.len(), 4);
        let context = rows.iter().find(|r| r.label == "上下文长度").unwrap();
        assert_eq!(context.options.len(), 2);
        assert_eq!(context.preferred_id, Some(context.options[1].id));
        assert!(rows
            .iter()
            .filter(|r| r.action != "field" || r.label == "支持推理")
            .all(|r| r.preferred_id.is_none()));
        let manual = plan(&path, &scans, "").unwrap();
        assert!(manual.preview.groups[0]
            .rows
            .iter()
            .all(|r| r.preferred_id.is_none()));
        assert!(save(&path, manual, &p.preview.revision, &picked).is_err());
        let pi = plan(&path, &scans, "pi").unwrap();
        assert_eq!(
            pi.preview.groups[0]
                .rows
                .iter()
                .filter(|r| r.preferred_id.is_some())
                .count(),
            1
        );
        let mut ids = picked;
        ids.extend(
            rows.iter()
                .filter(|r| r.action == "key" || r.action == "model")
                .map(|r| r.options[0].id),
        );
        let revision = p.preview.revision.clone();
        save(&path, p, &revision, &ids).unwrap();
        let saved = store::load_from(&path).unwrap();
        let model = saved[0].find_model("model-a").unwrap();
        assert_eq!(model.context_window, Some(65536));
        assert_eq!(model.max_output_tokens, Some(8192));
        assert_eq!(model.input_modalities, ["text", "image"]);
        assert_eq!(model.output_modalities, ["text"]);
        assert_eq!(saved[0].api_key, "sk-test-only-pi-98765");
        let repeated = plan(&path, &scans, "zcode").unwrap();
        assert!(repeated.preview.groups[0]
            .rows
            .iter()
            .all(|r| r.preferred_id.is_none()));
    }

    /// 复现旧 ZCode 只写 text、新配置未声明图片、其他客户端也只写 text 的组合。
    /// 主库已支持图片时不能把缺失的声明当成首选来源要求删除图片。
    #[test]
    fn current_zcode_rules_do_not_recommend_losing_image_input() {
        let dir = fixture("zcode-input");
        let path = dir.join("providers.toml");
        fs::write(
            &path,
            r#"[[provider]]
id = "sample"
name = "Sample"
base_url = "https://sample.test/v1"
api_key = "mock"
kind = "openai-responses"
models = [{id = "model-a", inputModalities = ["text","image"]}]
"#,
        )
        .unwrap();
        fs::write(
            dir.join("config.json"),
            r#"{"provider":{"uuid":{
            "kind":"openai-compatible","options":{"baseURL":"https://sample.test/v1"},
            "models":{"model-a":{"limit":{"context":4096},"modalities":{"input":["text"]}}}
        }}}"#,
        )
        .unwrap();
        let mut current = serde_json::json!({"config":{
            "providerConfigRules":{"providerRules":[{"providerId":"uuid","providerName":"Sample",
                "config":{"personalModelIds":["model-a"],"api":{"baseUrl":"https://sample.test/v1","type":"openai-responses"}}}]},
            "modelConfigRules":{"providerModelRules":[{"providerId":"uuid","modelId":"model-a",
                "config":{"properties":{"contextWindow":1000000}}}]}
        }});
        let file = dir.join("provider_config.json");
        fs::write(&file, current.to_string()).unwrap();
        let mut pi = scan_pi_in(&dir);
        pi.providers[0].models[0].input_modalities = vec!["text".into()];
        let scans = [pi, scan_zcode_in(&dir)];
        assert_eq!(scans[1].providers.len(), 1);
        let z = &scans[1].providers[0];
        assert_eq!(z.api_kind, Some(ProviderKind::OpenaiResponses));
        assert_eq!(z.models[0].context_window, Some(1000000));
        assert!(z.models[0].input_modalities.is_empty());
        let p = plan(&path, &scans, "zcode").unwrap();
        assert!(!p.preview.groups[0]
            .rows
            .iter()
            .any(|r| r.label == "输入类型"));
        let manual = plan(&path, &scans, "").unwrap();
        assert!(manual.preview.groups[0]
            .rows
            .iter()
            .any(|r| r.label == "输入类型" && r.preferred_id.is_none()));
        for image in [true, false] {
            current["config"]["modelConfigRules"]["providerModelRules"][0]["config"]
                ["properties"]["inputFormat"] = serde_json::json!({"supportsImage":image,"supportsPdf":false,"supportsVideo":false});
            fs::write(&file, current.to_string()).unwrap();
            let zcode = scan_zcode_in(&dir);
            assert_eq!(zcode.providers[0].models[0].supports_images(), image);
            let plan = plan(&path, &[scans[0].clone(), zcode], "zcode").unwrap();
            let row = plan.preview.groups[0]
                .rows
                .iter()
                .find(|r| r.label == "输入类型");
            assert_eq!(row.is_some(), !image);
            if let Some(r) = row {
                assert_eq!(r.preferred_id, Some(r.options[0].id));
            }
        }
    }

    /// 更改首选来源应保留配置注释和其他设置，且后续保存全局配置不会丢失该偏好。
    #[test]
    fn preference_survives_config_round_trip() {
        let path = fixture("settings").join("agentcenter.toml");
        fs::write(&path, "# 保留注释\n[usage]\nenabled = ['pi']\n").unwrap();
        assert!(parameter_sources().iter().any(|(id, _)| id == "zcode"));
        for agent in ["zcode", "pi", ""] {
            crate::config::save_import_preference(&path, agent).unwrap();
            let raw = fs::read_to_string(&path).unwrap();
            assert!(raw.contains("# 保留注释"));
            let config: crate::config::Config = toml::from_str(&raw).unwrap();
            assert_eq!(config.usage.enabled, ["pi"]);
            let reloaded: crate::config::Config =
                toml::from_str(&toml::to_string_pretty(&config).unwrap()).unwrap();
            assert_eq!(reloaded.provider_import.preferred_agent, agent);
        }
    }

    /// 空主库预览不得写文件，确认后可重新解析且相同内容不会再次导入。
    #[test]
    fn preview_is_private_and_import_is_repeatable() {
        let dir = fixture("new");
        let path = dir.join("providers.toml");
        let input = fs::read(dir.join("models.json")).unwrap();
        let scans = [scan_pi_in(&dir)];
        let p = plan(&path, &scans, "").unwrap();
        assert!(!path.exists());
        assert!(p.preview.groups[0].is_new);
        assert!(!serde_json::to_string(&p.preview)
            .unwrap()
            .contains("sk-test"));
        assert!(!serde_json::to_string(&scans).unwrap().contains("sk-test"));
        assert!(!format!("{scans:?}").contains("sk-test"));
        let ids = first_choices(&p);
        save(
            &path,
            plan(&path, &scans, "").unwrap(),
            &p.preview.revision,
            &ids,
        )
        .unwrap();
        let saved = store::load_from(&path).unwrap();
        assert_eq!(saved[0].api_key, "sk-test-only-pi-98765");
        assert!(saved[0].agents.is_empty());
        assert_eq!(saved[0].models[0].reasoning, Some(false));
        assert_eq!(saved[0].models[0].cost.as_ref().unwrap().output, Some(3.5));
        assert_eq!(fs::read(dir.join("models.json")).unwrap(), input);
        assert!(plan(&path, &scans, "").unwrap().preview.groups.is_empty());
    }

    /// 先只补空与新增，再显式选择覆盖。已有分配、其他协议和未选择的字段必须保留。
    #[test]
    fn selected_changes_preserve_unrelated_values() {
        let dir = fixture("existing");
        let path = dir.join("providers.toml");
        fs::write(
            &path,
            r#"[[provider]]
id = "original"
name = "Original"
base_url = "https://sample.test/v1/"
api_key = "old-secret"
kind = "openai-responses"
agents = ["pi"]
models = [{id = "model-a", context_window = 42}]
"#,
        )
        .unwrap();
        let scans = [scan_opencode_in(&dir)];
        let p = plan(&path, &scans, "").unwrap();
        let group = &p.preview.groups[0];
        assert!(!group.is_new);
        let ids: Vec<_> = group
            .rows
            .iter()
            .filter(|r| r.current.is_empty())
            .map(|r| r.options[0].id)
            .collect();
        save(
            &path,
            plan(&path, &scans, "").unwrap(),
            &p.preview.revision,
            &ids,
        )
        .unwrap();
        let saved = store::load_from(&path).unwrap();
        assert_eq!(saved[0].api_key, "old-secret");
        assert_eq!(saved[0].models[0].context_window, Some(42));
        assert_eq!(saved[0].models[0].max_output_tokens, Some(1024));
        assert_eq!(saved[0].models[1].id, "model-b");
        assert!(saved[0].agent_kinds.is_empty());
        let p = plan(&path, &scans, "").unwrap();
        save(
            &path,
            plan(&path, &scans, "").unwrap(),
            &p.preview.revision,
            &first_choices(&p),
        )
        .unwrap();
        let saved = store::load_from(&path).unwrap();
        assert_eq!(saved[0].api_key, "sk-test-only-other-4321");
        assert_eq!(saved[0].models[0].context_window, Some(65536));
        assert_eq!(saved[0].kind_for("opencode"), ProviderKind::Anthropic);
        assert_eq!(saved[0].kind, ProviderKind::OpenaiResponses);
        assert_eq!(saved[0].agents, ["pi"]);
        assert_eq!(saved[0].id, "original");
    }

    /// 冲突、孤立字段、重复编号、过期预览全部拒绝，不允许部分写入。
    #[test]
    fn rejects_invalid_choices_and_stale_sources() {
        let dir = fixture("conflicts");
        let path = dir.join("providers.toml");
        let mut scans = [scan_pi_in(&dir), scan_opencode_in(&dir)];
        let p = plan(&path, &scans, "").unwrap();
        assert_eq!(p.preview.groups.len(), 1);
        let rows = &p.preview.groups[0].rows;
        let keys = &rows[0].options;
        assert_eq!(keys.len(), 2);
        let field = rows.iter().find(|r| r.label == "上下文长度").unwrap();
        assert_eq!(field.options.len(), 2);
        let key = keys[0].id;
        for ids in [
            vec![],
            vec![key, key],
            vec![usize::MAX],
            vec![key, keys[1].id],
            vec![key, field.options[0].id],
            vec![rows.iter().find(|r| r.action == "model").unwrap().options[0].id],
        ] {
            assert!(save(
                &path,
                plan(&path, &scans, "").unwrap(),
                &p.preview.revision,
                &ids
            )
            .is_err());
        }
        scans[0].providers[0].import_key.0.push('x');
        assert!(save(
            &path,
            plan(&path, &scans, "").unwrap(),
            &p.preview.revision,
            &[key]
        )
        .is_err());
        assert!(!path.exists());
        let p = plan(&path, &scans, "").unwrap();
        fs::write(&path, "# 外部更新").unwrap();
        let revision = p.preview.revision.clone();
        assert!(save(&path, p, &revision, &[key]).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "# 外部更新");
    }

    /// 端点路径区分大小写，HTTP 与 HTTPS 分开，缺少可用密钥的记录跳过。
    #[test]
    fn separates_endpoints_and_skips_placeholders() {
        let dir = fixture("endpoints");
        let path = dir.join("providers.toml");
        let mut scan = scan_pi_in(&dir);
        for url in [
            "http://sample.test/v1",
            "https://sample.test/V1",
            "",
            "https://sample.test/?key=hidden",
        ] {
            let mut next = scan.providers[0].clone();
            next.base_url = url.into();
            scan.providers.push(next);
        }
        let mut missing = scan.providers[0].clone();
        missing.base_url = "https://other.test".into();
        missing.import_key.0 = "{env:API_KEY}".into();
        scan.providers.push(missing);
        let p = plan(&path, &[scan], "").unwrap();
        assert_eq!(p.preview.groups.len(), 3);
        assert_eq!(p.preview.groups[2].id, "sample-3");
        assert_eq!(p.preview.skipped.len(), 3);
        assert!(!serde_json::to_string(&p.preview)
            .unwrap()
            .contains("hidden"));
    }
}
