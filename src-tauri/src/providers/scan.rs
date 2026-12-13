//! 从各 agent 的现有配置里读出 provider，用于和母版比对。
//!
//! **全部只读**。这个模块不改任何文件，只做解析和归一化。
//!
//! 归一化是关键：各家把同一个概念叫成不同名字（ZCode 叫 `kind`、
//! Pi 叫 `api`、Codex 叫 `wire_api`），这里统一映射到
//! [`FoundProvider`]，方便和母版逐字段比对。

use crate::providers::model::{ModelSpec, ProviderKind};
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;

/// 仅供后端确认导入时使用。避免扫描结果的调试输出和序列化泄露密钥。
#[derive(Clone)]
pub(super) struct ImportKey(pub String);

impl std::fmt::Debug for ImportKey {
    /// 对任意密钥只输出固定标记，返回格式化结果。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[已隐藏]")
    }
}

/// 从某个 agent 配置里读出来的 provider。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundProvider {
    /// 在这个 agent 里的键名
    pub id: String,
    pub name: String,
    pub base_url: String,
    /// 这个 agent 里**实际用的协议**。
    ///
    /// 协议是 provider × agent 的属性：同一个端点在 ZCode 里可能是
    /// `anthropic`、在 Pi 里是 `openai-responses`。回填时靠它发现
    /// 母版默认值和实际不一致。
    ///
    /// 各家的词表不同（ZCode `kind` / Pi `api` / Hermes `api_mode`），
    /// 这里统一归一成 [`ProviderKind`]，读不出来时为 None。
    pub api_kind: Option<ProviderKind>,
    /// 密钥指纹前 8 位。用于判断是否和母版同一把 key
    pub key_fp: String,
    #[serde(skip)]
    pub(super) import_key: ImportKey,
    /// 密钥长度
    pub key_len: usize,
    /// 这个 agent 定义的模型，带能读到的能力元数据
    pub models: Vec<ModelSpec>,
    /// 在哪读到的，如 "config.json · provider.xxx"
    pub location: String,
}

/// 一个 agent 的扫描结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentScan {
    pub agent: String,
    /// 配置文件是否存在
    pub present: bool,
    /// 扫描到的 provider
    pub providers: Vec<FoundProvider>,
    /// 读不到明文 key 的原因
    pub unsupported_reason: Option<String>,
}

fn home() -> PathBuf {
    // 与母版共用 home 解析，测试时能整体重定向
    super::store::home_dir()
}

fn fp(secret: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(secret.as_bytes());
    format!("{:x}", h.finalize()).chars().take(8).collect()
}

fn read_json(p: &PathBuf) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

/// 从 JSON 数组里取字符串列表（模态、档位这类）。
fn str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// 解析 ZCode 的模型条目。
///
/// 真实结构（`~/.zcode/v2/config.json`）：
/// ```jsonc
/// "models": {
///   "<modelId>": {
///     "name": "…",                                  // 可缺省
///     "reasoning": { "enabled": true, "variants": ["low","high"], "defaultVariant": "high" },
///     "limit": { "context": 1000000, "output": 128000 },
///     "modalities": { "input": ["text","image"], "output": ["text"] },
///     "zcode": { "modified": false, "priority": 99 }  // 内部状态，不读
///   }
/// }
/// ```
fn parse_zcode_model(id: &str, v: &Value) -> ModelSpec {
    let mut spec = ModelSpec::new(id);

    spec.name = v
        .get("name")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from);
    spec.context_window = v
        .get("limit")
        .and_then(|l| l.get("context"))
        .and_then(|x| x.as_u64());
    spec.max_output_tokens = v
        .get("limit")
        .and_then(|l| l.get("output"))
        .and_then(|x| x.as_u64());

    if let Some(mods) = v.get("modalities") {
        spec.input_modalities = str_list(mods.get("input"));
        spec.output_modalities = str_list(mods.get("output"));
    }

    if let Some(r) = v.get("reasoning") {
        spec.reasoning = r.get("enabled").and_then(|x| x.as_bool());
        spec.reasoning_efforts = str_list(r.get("variants"));
        spec.default_effort = r
            .get("defaultVariant")
            .and_then(|x| x.as_str())
            .map(String::from);
    }

    spec
}

/// 解析 Pi 的模型条目。
///
/// 真实结构（`~/.pi/agent/models.json` 的 `providers.*.models[]`）：
/// ```jsonc
/// {
///   "id": "…", "name": "…", "reasoning": true,
///   "input": ["text","image"],
///   "contextWindow": 1048576, "maxTokens": 131072,
///   "thinkingLevelMap": { "off": null, "low": "low", … },   // 值非 null 表示该档可用
///   "cost": { "input": 0.1, "output": 0.2, "cacheRead": 0.002, "cacheWrite": 0 }
/// }
/// ```
fn parse_pi_model(v: &Value) -> Option<ModelSpec> {
    let id = v.get("id").and_then(|x| x.as_str())?;
    let mut spec = ModelSpec::new(id);

    spec.name = v
        .get("name")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty() && *s != id)
        .map(String::from);
    spec.context_window = v.get("contextWindow").and_then(|x| x.as_u64());
    spec.max_output_tokens = v.get("maxTokens").and_then(|x| x.as_u64());
    spec.input_modalities = str_list(v.get("input"));
    spec.reasoning = v.get("reasoning").and_then(|x| x.as_bool());

    // thinkingLevelMap：键是档位，值为 null 表示该档不可用
    if let Some(map) = v.get("thinkingLevelMap").and_then(|x| x.as_object()) {
        spec.reasoning_efforts = map
            .iter()
            .filter(|(_, val)| !val.is_null())
            .map(|(k, _)| k.clone())
            .collect();
    }

    if let Some(c) = v.get("cost").and_then(|x| x.as_object()) {
        spec.cost = Some(crate::providers::model::ModelCost {
            input: c.get("input").and_then(|x| x.as_f64()),
            output: c.get("output").and_then(|x| x.as_f64()),
            cache_read: c.get("cacheRead").and_then(|x| x.as_f64()),
            cache_write: c.get("cacheWrite").and_then(|x| x.as_f64()),
        });
    }

    Some(spec)
}

/// 解析 WorkBuddy 的单条模型记录。
///
/// 真实结构（`~/.workbuddy/models.json` 是扁平数组）：
/// ```jsonc
/// {
///   "id": "…", "name": "…", "url": "…", "apiKey": "…",
///   "supportsToolCall": true, "supportsImages": false, "supportsReasoning": true,
///   "maxInputTokens": 1000000,                     // 可缺省
///   "reasoning": { "supportedEfforts": ["high"] }
/// }
/// ```
fn parse_workbuddy_model(v: &Value) -> Option<ModelSpec> {
    let id = v.get("id").and_then(|x| x.as_str())?;
    let mut spec = ModelSpec::new(id);

    spec.name = v
        .get("name")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty() && *s != id)
        .map(String::from);
    spec.context_window = v.get("maxInputTokens").and_then(|x| x.as_u64());
    spec.tool_call = v.get("supportsToolCall").and_then(|x| x.as_bool());
    spec.reasoning = v.get("supportsReasoning").and_then(|x| x.as_bool());

    // WorkBuddy 只有 supportsImages 一个布尔，反推成模态列表
    if let Some(img) = v.get("supportsImages").and_then(|x| x.as_bool()) {
        spec.input_modalities = if img {
            vec!["text".to_string(), "image".to_string()]
        } else {
            vec!["text".to_string()]
        };
    }

    spec.reasoning_efforts = str_list(v.get("reasoning").and_then(|r| r.get("supportedEfforts")));

    Some(spec)
}

/// 扫描 ZCode 的新旧配置。自定义供应商以设置页使用的 provider_config.json 为准。
pub fn scan_zcode() -> AgentScan {
    scan_zcode_in(&home().join(".zcode").join("v2"))
}

/// 根据新版模型规则读取明确声明的能力。没有 inputFormat 表示未知，不能推断为仅支持文本。
fn apply_zcode_properties(model: &mut ModelSpec, properties: &Value) {
    if let Some(limit) = properties["contextWindow"].as_u64() {
        model.context_window = Some(limit);
    }
    let format = &properties["inputFormat"];
    // 只有 PDF 或视频的关闭标记，无法判断图片能力，不能据此创建仅含 text 的列表。
    if model.input_modalities.is_empty() && !format["supportsImage"].is_boolean() {
        return;
    }
    for (key, kind) in [
        ("supportsImage", "image"),
        ("supportsVideo", "video"),
        ("supportsPdf", "pdf"),
    ] {
        if let Some(enabled) = format[key].as_bool() {
            if model.input_modalities.is_empty() {
                model.input_modalities.push("text".into());
            }
            if enabled && !model.input_modalities.iter().any(|v| v == kind) {
                model.input_modalities.push(kind.into());
            } else if !enabled {
                model.input_modalities.retain(|v| v != kind);
            }
        }
    }
}

/// 用当前供应商列表和模型规则更新扫描结果。只在同一供应商、地址和模型下沿用旧版独有字段。
fn merge_zcode_rules(providers: &mut Vec<FoundProvider>, config: &Value, rules: &[Value]) {
    let models = &config["modelConfigRules"];
    for rule in rules {
        let Some(id) = rule["providerId"].as_str() else {
            continue;
        };
        let settings = &rule["config"];
        let Some(base) = settings["api"]["baseUrl"]
            .as_str()
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let old = providers
            .iter()
            .position(|p| p.id == id)
            .map(|i| providers.remove(i))
            .filter(|p| p.base_url.trim_end_matches('/') == base.trim_end_matches('/'));
        let mut ids = str_list(settings.get("personalModelIds"));
        let mut specs = Vec::new();
        let model_rules: Vec<_> = ["providerModelRules", "manualProviderModelRules"]
            .into_iter()
            .filter_map(|name| models[name].as_array())
            .flatten()
            .filter(|r| r["providerId"].as_str() == Some(id))
            .collect();
        if !settings["personalModelIds"].is_array() {
            ids = str_list(settings.get("modelOrder"));
            for mid in model_rules.iter().filter_map(|r| r["modelId"].as_str()) {
                if !ids.iter().any(|existing| existing == mid) {
                    ids.push(mid.to_owned());
                }
            }
        }
        for mid in ids {
            let mut spec = old
                .as_ref()
                .and_then(|p| p.models.iter().find(|m| m.id == mid))
                .cloned()
                .unwrap_or_else(|| ModelSpec::new(&mid));
            // 旧文件可能长时间未更新。新版未配置图片能力时，不把旧 text 当作用户的选择。
            spec.input_modalities.clear();
            spec.context_window = None;
            for model_rule in model_rules
                .iter()
                .filter(|r| r["modelId"].as_str() == Some(&mid))
            {
                apply_zcode_properties(&mut spec, &model_rule["config"]["properties"]);
            }
            specs.push(spec);
        }
        let key = settings["access"]["apiKey"].as_str().unwrap_or("");
        providers.push(FoundProvider {
            id: id.into(),
            name: rule["providerName"].as_str().unwrap_or(id).into(),
            base_url: base.into(),
            api_kind: settings["api"]["type"].as_str().map(ProviderKind::parse),
            import_key: ImportKey(key.into()),
            key_fp: if key.len() >= 16 {
                fp(key)
            } else {
                String::new()
            },
            key_len: key.len(),
            models: specs,
            location: format!("provider_config.json · providerRules.{id}"),
        });
    }
}

/// 从指定的 ZCode v2 目录读取 Provider，返回扫描结果，便于隔离验证导入偏好。
pub(super) fn scan_zcode_in(dir: &std::path::Path) -> AgentScan {
    let path = dir.join("config.json");
    let personal = dir.join("provider_config.json");
    let present = path.exists() || personal.exists();
    let mut providers = Vec::new();

    if let Some(json) = read_json(&path) {
        if let Some(map) = json.get("provider").and_then(|v| v.as_object()) {
            for (id, p) in map {
                let name = p.get("name").and_then(|v| v.as_str()).unwrap_or(id);
                let options = p.get("options");
                let base = options
                    .and_then(|o| o.get("baseURL"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let key = options
                    .and_then(|o| o.get("apiKey"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let models = p
                    .get("models")
                    .and_then(|v| v.as_object())
                    .map(|m| {
                        m.iter()
                            .map(|(mid, mv)| parse_zcode_model(mid, mv))
                            .collect()
                    })
                    .unwrap_or_default();

                providers.push(FoundProvider {
                    id: id.clone(),
                    name: name.to_string(),
                    base_url: base.to_string(),
                    api_kind: p
                        .get("kind")
                        .and_then(|k| k.as_str())
                        .map(ProviderKind::parse),
                    import_key: ImportKey(key.to_string()),
                    key_fp: if key.len() >= 16 {
                        fp(key)
                    } else {
                        String::new()
                    },
                    key_len: key.len(),
                    models,
                    location: format!("config.json · provider.{id}"),
                });
            }
        }
    }

    let mut unsupported_reason = None;
    if personal.exists() {
        let json = read_json(&personal).unwrap_or_default();
        if let Some(rules) = json
            .pointer("/config/providerConfigRules/providerRules")
            .and_then(Value::as_array)
        {
            merge_zcode_rules(&mut providers, &json["config"], rules);
        } else {
            // 新版配置损坏时不能把可能过期的旧记录当作首选。
            providers.clear();
            unsupported_reason =
                Some("无法读取 provider_config.json 的供应商规则，已跳过旧配置".into());
        }
    }
    AgentScan {
        agent: "zcode".into(),
        present,
        providers,
        unsupported_reason,
    }
}

/// 扫描 Pi。当前配置把密钥写在 models.json，旧配置还可能从 auth.json 读取。
///
/// `models.json` 里有些 provider 只有名字没有 baseUrl（模型定义从远端目录拉，
/// 存在 `models-store.json` 缓存里）。所以 baseUrl 要三级回退：
/// models.json → models-store.json → 空。
pub fn scan_pi() -> AgentScan {
    scan_pi_in(&home().join(".pi").join("agent"))
}

/// 从指定目录读取 Pi 定义与旧登录信息，返回扫描结果，方便隔离测试。
pub(super) fn scan_pi_in(dir: &std::path::Path) -> AgentScan {
    let auth_path = dir.join("auth.json");
    let models_path = dir.join("models.json");
    let store_path = dir.join("models-store.json");
    let present = auth_path.exists() || models_path.exists();
    let mut providers = Vec::new();

    let auth = read_json(&auth_path);
    let models = read_json(&models_path);
    let store = read_json(&store_path);

    /// 从 models-store 缓存里找某个 provider 第一个带 baseUrl 的模型。
    fn cached_base(store: &Option<Value>, id: &str) -> String {
        store
            .as_ref()
            .and_then(|s| s.get(id))
            .and_then(|v| v.get("models"))
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.iter().find_map(|m| m.get("baseUrl")))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    }

    /// 从缓存里拿模型 id 列表。
    fn cached_models(store: &Option<Value>, id: &str) -> Vec<String> {
        store
            .as_ref()
            .and_then(|s| s.get(id))
            .and_then(|v| v.get("models"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    }

    // 只遍历 auth.json 会漏掉由当前版本写入的全部独立 Provider。
    let definitions = models
        .as_ref()
        .and_then(|m| m.get("providers"))
        .and_then(Value::as_object);
    let logins = auth.as_ref().and_then(Value::as_object);
    let ids: std::collections::BTreeSet<_> = definitions
        .into_iter()
        .chain(logins)
        .flat_map(|m| m.keys())
        .collect();
    for id in ids {
        let def = definitions.and_then(|p| p.get(id));
        let inline = def
            .and_then(|v| v.get("apiKey"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let key = inline
            .or_else(|| logins?.get(id)?.get("key")?.as_str())
            .unwrap_or("");

        let name = def
            .and_then(|d| d.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or(id);

        // baseUrl 三级回退
        let base = def
            .and_then(|d| d.get("baseUrl"))
            .and_then(|v| v.as_str())
            .map(String::from)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cached_base(&store, id));

        // 模型列表：models.json 优先（带元数据），空了从缓存补（只有 id）
        let models_from_def: Vec<ModelSpec> = def
            .and_then(|d| d.get("models"))
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(parse_pi_model).collect())
            .unwrap_or_default();
        let models_final = if models_from_def.is_empty() {
            cached_models(&store, id)
                .into_iter()
                .map(ModelSpec::new)
                .collect()
        } else {
            models_from_def
        };

        providers.push(FoundProvider {
            id: id.clone(),
            name: name.to_string(),
            base_url: base,
            api_kind: def
                .and_then(|d| d.get("api"))
                .and_then(|v| v.as_str())
                .map(ProviderKind::parse),
            import_key: ImportKey(key.to_string()),
            key_fp: if key.len() >= 16 {
                fp(key)
            } else {
                String::new()
            },
            key_len: key.len(),
            models: models_final,
            location: format!(
                "{} · {id}",
                if inline.is_some() {
                    "models.json"
                } else {
                    "auth.json"
                }
            ),
        });
    }

    AgentScan {
        agent: "pi".into(),
        present,
        providers,
        unsupported_reason: None,
    }
}

/// 扫描 opencode：`opencode.jsonc` / `opencode.json` 的 provider 条目。
///
/// 和注入器保持一致：`.jsonc` 优先；key 读条目内联的
/// `options.apiKey`（V1）或 `settings.apiKey`（V2）。
pub fn scan_opencode() -> AgentScan {
    scan_opencode_in(&home().join(".config").join("opencode"))
}

/// 按 OpenCode 的文件优先级读取指定目录，返回可供导入和比对的配置。
pub(super) fn scan_opencode_in(dir: &std::path::Path) -> AgentScan {
    let cfg = if dir.join("opencode.jsonc").exists() {
        dir.join("opencode.jsonc")
    } else {
        dir.join("opencode.json")
    };
    let present = cfg.exists();
    let mut providers = Vec::new();

    // 与写入端共用注释解析，避免把带注释的有效配置误判为空。
    let json: Option<Value> = std::fs::read_to_string(&cfg)
        .ok()
        .and_then(|s| serde_json::from_str(&super::opencode::strip_jsonc(&s)).ok());

    // 新版结构在 providers 下，旧版在 provider 下
    let block = json
        .as_ref()
        .and_then(|j| j.get("providers").or_else(|| j.get("provider")));

    if let Some(map) = block.and_then(|v| v.as_object()) {
        for (id, p) in map {
            let name = p.get("name").and_then(|v| v.as_str()).unwrap_or(id);
            let base = p
                .get("settings")
                .and_then(|s| s.get("baseURL"))
                .or_else(|| p.get("options").and_then(|o| o.get("baseURL")))
                .and_then(|v| v.as_str())
                .unwrap_or("");

            // key 内联在条目里：V2 在 settings.apiKey，V1 在 options.apiKey
            let key = p
                .get("settings")
                .and_then(|s| s.get("apiKey"))
                .or_else(|| p.get("options").and_then(|o| o.get("apiKey")))
                .and_then(|v| v.as_str())
                .unwrap_or("");

            let models: Vec<ModelSpec> = p
                .get("models")
                .and_then(|v| v.as_object())
                .map(|m| {
                    m.iter()
                        .map(|(mid, mv)| {
                            // 两者共用 limit 和 modalities，OpenCode 还允许布尔型 reasoning。
                            let mut spec = parse_zcode_model(mid, mv);
                            spec.reasoning = mv
                                .get("reasoning")
                                .and_then(Value::as_bool)
                                .or(spec.reasoning);
                            spec.tool_call = mv.get("tool_call").and_then(Value::as_bool);
                            spec.name = mv
                                .get("name")
                                .and_then(|x| x.as_str())
                                .filter(|s| !s.is_empty() && *s != mid)
                                .map(String::from);
                            spec
                        })
                        .collect()
                })
                .unwrap_or_default();

            providers.push(FoundProvider {
                id: id.clone(),
                name: name.to_string(),
                base_url: base.to_string(),
                // V2 用 package，V1 用 npm；含 anthropic 即 Anthropic，否则按 chat 兼容层
                api_kind: p
                    .get("package")
                    .or_else(|| p.get("npm"))
                    .and_then(|v| v.as_str())
                    .map(|pkg| {
                        if pkg.contains("anthropic") {
                            ProviderKind::Anthropic
                        } else if pkg.contains("openai") && !pkg.contains("compatible") {
                            ProviderKind::OpenaiResponses
                        } else {
                            ProviderKind::OpenaiChat
                        }
                    }),
                import_key: ImportKey(key.to_string()),
                key_fp: if key.len() >= 16 {
                    fp(key)
                } else {
                    String::new()
                },
                key_len: key.len(),
                models,
                location: format!(
                    "{} · provider.{id}",
                    cfg.file_name().unwrap().to_string_lossy()
                ),
            });
        }
    }

    AgentScan {
        agent: "opencode".into(),
        present,
        providers,
        unsupported_reason: None,
    }
}

/// 扫描 Codex：`~/.codex/config.toml` 的 `model_providers` 表。
///
/// key 现在内联在表的 `experimental_bearer_token` 里；旧形态是
/// `env_key` 指向环境变量名。两种都读，内联的优先。
pub fn scan_codex() -> AgentScan {
    let path = home().join(".codex").join("config.toml");
    let present = path.exists();
    let mut providers = Vec::new();

    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(doc) = text.parse::<toml_edit::DocumentMut>() {
            if let Some(tbl) = doc.get("model_providers").and_then(|v| v.as_table()) {
                for (id, v) in tbl {
                    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or(id);
                    let base = v.get("base_url").and_then(|x| x.as_str()).unwrap_or("");

                    // key：内联 bearer token 优先，其次 env_key 指向的环境变量
                    let inline = v
                        .get("experimental_bearer_token")
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    let env_key = v.get("env_key").and_then(|x| x.as_str()).unwrap_or("");
                    let key = if !inline.is_empty() {
                        inline.to_string()
                    } else if env_key.is_empty() {
                        String::new()
                    } else {
                        std::env::var(env_key).unwrap_or_default()
                    };
                    let key_len = key.len();

                    providers.push(FoundProvider {
                        id: id.to_string(),
                        name: name.to_string(),
                        base_url: base.to_string(),
                        // Codex 只有 responses 一种往上写的可能
                        api_kind: Some(
                            v.get("wire_api")
                                .and_then(|x| x.as_str())
                                .map(ProviderKind::parse)
                                .unwrap_or(ProviderKind::OpenaiResponses),
                        ),
                        // env_key 仅用于原有指纹比对，不能把环境变量的内容复制进主库。
                        import_key: ImportKey(inline.to_string()),
                        key_fp: if key.len() >= 16 {
                            fp(&key)
                        } else {
                            String::new()
                        },
                        key_len,
                        // 顶层 model 只属于当前选中的 provider。
                        models: doc
                            .get("model_provider")
                            .and_then(|x| x.as_str())
                            .filter(|p| *p == id)
                            .and_then(|_| doc.get("model")?.as_str())
                            .map(ModelSpec::new)
                            .into_iter()
                            .collect(),
                        location: format!("config.toml · model_providers.{id}"),
                    });
                }
            }
        }
    }

    // 先算出结论再构造结构体：结构体字面量里 providers 会被 move，
    // 之后就不能再借用它了
    let unsupported_reason = if present && providers.is_empty() {
        Some("config.toml 里没有 model_providers 表，当前走内置 openai + OAuth".to_string())
    } else {
        None
    };

    AgentScan {
        agent: "codex".into(),
        present,
        providers,
        unsupported_reason,
    }
}

/// 扫描 Claude：它没有 provider 列表，只有一个当前端点。
pub fn scan_claude() -> AgentScan {
    let path = home().join(".claude").join("settings.json");
    let present = path.exists();
    let mut providers = Vec::new();

    if let Some(json) = read_json(&path) {
        if let Some(env) = json.get("env") {
            let base = env
                .get("ANTHROPIC_BASE_URL")
                .and_then(|v| v.as_str())
                .unwrap_or("官方 Anthropic");
            let key = env
                .get("ANTHROPIC_AUTH_TOKEN")
                .or_else(|| env.get("ANTHROPIC_API_KEY"))
                .and_then(|v| v.as_str())
                .unwrap_or("");

            if !key.is_empty() || env.get("ANTHROPIC_BASE_URL").is_some() {
                // Claude 只有一个槽位，用 base_url 作为识别标识
                providers.push(FoundProvider {
                    id: "current".to_string(),
                    name: base.to_string(),
                    base_url: base.to_string(),
                    // Claude 只有 ANTHROPIC_* 这一套，恒为 Anthropic
                    api_kind: Some(ProviderKind::Anthropic),

                    import_key: ImportKey(key.to_string()),
                    key_fp: if key.len() >= 16 {
                        fp(key)
                    } else {
                        String::new()
                    },
                    key_len: key.len(),
                    models: [
                        "ANTHROPIC_MODEL",
                        "ANTHROPIC_DEFAULT_OPUS_MODEL",
                        "ANTHROPIC_DEFAULT_SONNET_MODEL",
                        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                    ]
                    .into_iter()
                    .filter_map(|k| env.get(k)?.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(ModelSpec::new)
                    .collect(),
                    location: "settings.json · env.ANTHROPIC_*".to_string(),
                });
            }
        }
    }

    let unsupported_reason = if present && providers.is_empty() {
        Some("settings.json 里没有 ANTHROPIC_AUTH_TOKEN，可能用的是订阅登录".to_string())
    } else {
        None
    };

    AgentScan {
        agent: "claude".into(),
        present,
        providers,
        unsupported_reason,
    }
}

/// 扫描 WorkBuddy：`~/.workbuddy/models.json` 是扁平数组。
///
/// 同一个 provider 的多个模型各占一条，按 url 聚合去重。
pub fn scan_workbuddy() -> AgentScan {
    let path = home().join(".workbuddy").join("models.json");
    let present = path.exists();
    let mut providers: Vec<FoundProvider> = Vec::new();

    if let Some(json) = read_json(&path) {
        if let Some(arr) = json.as_array() {
            for entry in arr {
                let url = entry.get("url").and_then(|v| v.as_str()).unwrap_or("");
                if url.is_empty() {
                    continue;
                }
                let key = entry.get("apiKey").and_then(|v| v.as_str()).unwrap_or("");
                let model_id = entry.get("id").and_then(|v| v.as_str()).unwrap_or("");

                // 同端点可能有多把密钥，分别保留给用户选择。
                let spec = parse_workbuddy_model(entry);
                if let Some(existing) = providers
                    .iter_mut()
                    .find(|p| p.base_url == url && p.import_key.0 == key)
                {
                    if let Some(s) = spec {
                        if !existing.models.iter().any(|m| m.id == s.id) {
                            existing.models.push(s);
                        }
                    }
                } else {
                    providers.push(FoundProvider {
                        id: model_id.to_string(),
                        name: entry
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or(model_id)
                            .to_string(),
                        base_url: url.to_string(),
                        // useCustomProtocol: true 表示走自定义协议（responses）
                        api_kind: entry
                            .get("useCustomProtocol")
                            .and_then(|v| v.as_bool())
                            .map(|custom| {
                                if custom {
                                    ProviderKind::OpenaiResponses
                                } else {
                                    ProviderKind::OpenaiChat
                                }
                            }),

                        import_key: ImportKey(key.to_string()),
                        key_fp: if key.len() >= 16 {
                            fp(key)
                        } else {
                            String::new()
                        },
                        key_len: key.len(),
                        models: spec.into_iter().collect(),
                        location: format!("models.json · {url}"),
                    });
                }
            }
        }
    }

    AgentScan {
        agent: "workbuddy".into(),
        present,
        providers,
        unsupported_reason: None,
    }
}

/// 读取 DSH 各配置目录和共享密钥文件，沿用写入端的路径及环境变量命名规则。
pub fn scan_dsh() -> AgentScan {
    let cred = super::dsh::DshInjector::cred_path();
    let refs = read_dsh_yaml(&cred).unwrap_or_default();
    let mut providers = Vec::new();
    let mut present = cred.exists();
    let mut failed = false;
    for dir in super::dsh::DshInjector::target_profile_dirs() {
        let path = dir.join("cordis.patch.yml");
        if !path.exists() {
            continue;
        }
        present = true;
        let Some(config) = read_dsh_yaml(&path) else {
            failed = true;
            continue;
        };
        let profile = dir.file_name().unwrap_or_default().to_string_lossy();
        collect_dsh(&config, &refs["refs"], &profile, &mut providers);
    }
    let unsupported_reason = if failed {
        Some("部分 cordis.patch.yml 无法解析，请检查 YAML 格式".into())
    } else if present && providers.is_empty() {
        Some("cordis.patch.yml 里没有可读的 Provider".into())
    } else {
        None
    };
    AgentScan {
        agent: "dsh".into(),
        present,
        providers,
        unsupported_reason,
    }
}

/// 只读解析 YAML 为统一结构，保留嵌套数组，解析失败时不给界面返回含凭证的原文。
fn read_dsh_yaml(path: &std::path::Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    let yaml: serde_yaml::Value = serde_yaml::from_str(&text).ok()?;
    serde_json::to_value(yaml).ok()
}

/// 递归读取补丁条目和 insert 分组。新格式位于 llm-pi-ai.config.providers，兼容旧顶层写法。
fn collect_dsh(node: &Value, refs: &Value, profile: &str, out: &mut Vec<FoundProvider>) {
    if let Some(items) = node.as_array() {
        for item in items {
            collect_dsh(item, refs, profile, out);
        }
        return;
    }
    if let Some(insert) = node.get("insert") {
        collect_dsh(insert, refs, profile, out);
    }
    let providers = if node["id"] == "llm-pi-ai" || node["name"] == "@deepseek-ai/dsh-llm-pi-ai" {
        &node["config"]["providers"]
    } else {
        &node["providers"]
    };
    let Some(map) = providers.as_object() else {
        return;
    };
    for (id, p) in map {
        let env = p["apiKeyEnv"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| super::dsh::env_var_name(id));
        let key = refs[&env].as_str().unwrap_or("");
        out.push(FoundProvider {
            id: id.clone(),
            name: p["displayName"].as_str().unwrap_or(id).into(),
            base_url: p["baseURL"]
                .as_str()
                .or_else(|| p["baseUrl"].as_str())
                .unwrap_or("")
                .into(),
            api_kind: p["api"].as_str().map(ProviderKind::parse),
            import_key: ImportKey(key.into()),
            key_fp: if key.len() >= 16 {
                fp(key)
            } else {
                String::new()
            },
            key_len: key.len(),
            models: p["models"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(parse_pi_model)
                .collect(),
            location: format!("{profile}/cordis.patch.yml · providers.{id}"),
        });
    }
}

/// 验证 DSH 数组内的 Provider 能关联自定义密钥名并提取模型参数。
#[cfg(test)]
#[test]
fn dsh_import_reads_nested_providers() {
    let config = serde_json::json!([{"insert":[{"id":"llm-pi-ai","config":{"providers":{
        "demo":{"apiKeyEnv":"CUSTOM_TOKEN","baseURL":"https://example.test","api":"openai-responses",
            "models":[{"id":"sample","maxTokens":4096}]}
    }}}]}]);
    let mut found = vec![];
    collect_dsh(
        &config,
        &serde_json::json!({"CUSTOM_TOKEN":"test-only"}),
        "desktop",
        &mut found,
    );
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].import_key.0, "test-only");
    assert_eq!(found[0].models[0].max_output_tokens, Some(4096));
    assert_eq!(found[0].api_kind, Some(ProviderKind::OpenaiResponses));
}

/// 扫描 Hermes 的 custom_providers 列表，与写入端选择同一配置文件。
pub fn scan_hermes() -> AgentScan {
    let path = crate::providers::hermes::config_path();
    let present = path.exists();
    let mut providers = Vec::new();

    if let Ok(text) = std::fs::read_to_string(&path) {
        // 只读可写的 `custom_providers:` 列表。v12 的 `providers:` 字典
        // 归 Hermes 自己管，写入会被拒绝，扫描也不把它当成可管理条目。
        if let Some(block) = find_yaml_top_block(&text, "custom_providers") {
            providers = parse_hermes_custom_providers(block);
        }
    }

    AgentScan {
        agent: "hermes".into(),
        present,
        providers,
        unsupported_reason: None,
    }
}

/// 解析 Hermes 的 `custom_providers:` 列表。
///
/// 结构（缩进 2 的 `- name:` 开始一项）：
///
/// ```yaml
/// custom_providers:
///   - name: command
///     base_url: https://...
///     api_key: sk-xxx
///     api_mode: chat_completions
///     model: deepseek/deepseek-v4.1-flash
///     models:
///       deepseek/deepseek-v4.1-flash:
///         context_length: 1000000
///         supports_tools: true
/// ```
fn parse_hermes_custom_providers(block: Vec<&str>) -> Vec<FoundProvider> {
    #[derive(Default)]
    struct Cur {
        id: String,
        base: String,
        api_key: String,
        api_mode: String,
        model: String,
        models: Vec<ModelSpec>,
    }

    let mut out: Vec<FoundProvider> = Vec::new();
    let mut cur: Option<Cur> = None;
    let mut cur_model: Option<ModelSpec> = None;

    fn flush_model(cur: &mut Option<Cur>, m: &mut Option<ModelSpec>) {
        if let (Some(c), Some(spec)) = (cur.as_mut(), m.take()) {
            c.models.push(spec);
        }
    }

    fn flush_provider(out: &mut Vec<FoundProvider>, cur: &mut Option<Cur>) {
        let Some(mut c) = cur.take() else { return };
        if c.id.is_empty() {
            return;
        }
        // 只配置默认模型时也要导入，列表里的同名模型保留更完整的参数。
        if !c.model.is_empty() && !c.models.iter().any(|m| m.id == c.model) {
            c.models.push(ModelSpec::new(c.model));
        }
        out.push(FoundProvider {
            id: c.id.clone(),
            name: c.id.clone(),
            base_url: c.base.clone(),
            // Hermes 使用下划线协议名，不能让通用解析器把它们全部识别成 Chat。
            api_kind: match c.api_mode.as_str() {
                "" | "bedrock_converse" => None,
                "anthropic_messages" => Some(ProviderKind::Anthropic),
                "codex_responses" => Some(ProviderKind::OpenaiResponses),
                mode => Some(ProviderKind::parse(mode)),
            },
            import_key: ImportKey(c.api_key.to_string()),
            key_fp: if c.api_key.len() >= 16 {
                fp(&c.api_key)
            } else {
                String::new()
            },
            key_len: c.api_key.len(),
            models: c.models,
            location: format!("config.yaml · custom_providers[{}]", c.id),
        });
    }

    for line in block {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let t = line.trim();

        // `- name: xxx` 开始一项
        if indent == 2 && t.starts_with("- ") {
            flush_model(&mut cur, &mut cur_model);
            flush_provider(&mut out, &mut cur);
            let name = t.strip_prefix("- ").unwrap_or("").trim();
            let id = name.strip_prefix("name:").map(|v| v.trim()).unwrap_or("");
            cur = Some(Cur {
                id: unquote_yaml(id),
                ..Default::default()
            });
            continue;
        }

        if indent == 4 {
            flush_model(&mut cur, &mut cur_model);
            let Some((k, v)) = t.split_once(':') else {
                continue;
            };
            let k = k.trim();
            let v = unquote_yaml(v.trim());
            if let Some(c) = cur.as_mut() {
                match k {
                    "base_url" => c.base = v,
                    "api_key" => c.api_key = v,
                    "api_mode" => c.api_mode = v,
                    "model" => c.model = v,
                    _ => {}
                }
            }
            continue;
        }

        if indent == 6 {
            flush_model(&mut cur, &mut cur_model);
            if t.ends_with(':') {
                // 未声明的输入类型保持为空，避免用推测值覆盖主库。
                cur_model = Some(ModelSpec::new(unquote_yaml(t.trim_end_matches(':'))));
            }
            continue;
        }

        if indent >= 8 {
            if let Some((k, v)) = t.split_once(':') {
                let k = k.trim();
                let v = v.trim();
                if let Some(spec) = cur_model.as_mut() {
                    match k {
                        "context_length" => {
                            spec.context_window = v.parse::<u64>().ok();
                        }
                        "max_tokens" => {
                            spec.max_output_tokens = v.parse::<u64>().ok();
                        }
                        "supports_tools" => {
                            spec.tool_call = Some(v == "true");
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    flush_model(&mut cur, &mut cur_model);
    flush_provider(&mut out, &mut cur);
    out
}

/// 确认 Hermes 的特殊协议名、单模型写法和列表写法都按实际配置读取。
#[cfg(test)]
#[test]
fn hermes_import_reads_protocol_and_default_model() {
    let found = parse_hermes_custom_providers(vec![
        "  - name: first",
        "    api_mode: codex_responses",
        "    model: only",
        "  - name: second",
        "    api_mode: anthropic_messages",
        "    model: shared",
        "    models:",
        "      'shared':",
        "        context_length: 4096",
    ]);
    assert_eq!(found[0].api_kind, Some(ProviderKind::OpenaiResponses));
    assert_eq!(found[0].models[0].id, "only");
    assert_eq!(found[1].api_kind, Some(ProviderKind::Anthropic));
    assert_eq!(found[1].models.len(), 1);
    assert_eq!(found[1].models[0].context_window, Some(4096));
}

/// 去掉 YAML 标量的引号。
fn unquote_yaml(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        return t[1..t.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\");
    }
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        return t[1..t.len() - 1].replace("''", "'");
    }
    t.to_string()
}

/// 从 YAML 文本里取一个顶层键的完整区段（含缩进内容，不含该键行）。
fn find_yaml_top_block<'a>(text: &'a str, key: &str) -> Option<Vec<&'a str>> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.starts_with(&format!("{key}:")))?;

    let mut end = lines.len();
    for (i, l) in lines.iter().enumerate().skip(start + 1) {
        if l.trim().is_empty() {
            continue;
        }
        if l.len() - l.trim_start().len() == 0 {
            end = i;
            break;
        }
    }
    Some(lines[start + 1..end].to_vec())
}

/// 扫描 Gemini CLI：`.env` 里的 key / 端点 / 模型。
///
/// 本机未安装，按 cc-switch 的 `gemini_config.rs` 实现。
pub fn scan_gemini() -> AgentScan {
    let dir = home().join(".gemini");
    let env_path = dir.join(".env");
    let present = env_path.exists() || dir.join("settings.json").exists();
    let mut providers = Vec::new();

    if let Ok(text) = std::fs::read_to_string(&env_path) {
        let mut key = String::new();
        let mut base = String::new();
        let mut model = String::new();
        for line in text.lines() {
            let t = line.trim();
            let t = t.strip_prefix("export ").unwrap_or(t).trim_start();
            if let Some((k, v)) = t.split_once('=') {
                let v = v.trim();
                match k.trim() {
                    "GEMINI_API_KEY" | "GOOGLE_API_KEY" => key = unquote_yaml(v),
                    "GOOGLE_GEMINI_BASE_URL" => base = unquote_yaml(v),
                    "GEMINI_MODEL" => model = unquote_yaml(v),
                    _ => {}
                }
            }
        }
        if !base.is_empty() || !key.is_empty() {
            let mut models = Vec::new();
            if !model.is_empty() {
                models.push(ModelSpec::new(model));
            }
            providers.push(FoundProvider {
                id: "gemini".to_string(),
                name: "Gemini CLI".to_string(),
                base_url: base,
                // Gemini 只有自家协议；第三方端点由它自己的 adapter 处理
                api_kind: Some(ProviderKind::GoogleGenAi),
                import_key: ImportKey(key.to_string()),
                key_fp: if key.len() >= 16 {
                    fp(&key)
                } else {
                    String::new()
                },
                key_len: key.len(),
                models,
                location: ".env · GEMINI_API_KEY / GOOGLE_GEMINI_BASE_URL".to_string(),
            });
        }
    }

    let unsupported = if present && providers.is_empty() {
        Some("走 Google 官方登录，.env 里没有第三方端点".to_string())
    } else {
        None
    };
    AgentScan {
        agent: "gemini".into(),
        present,
        providers,
        unsupported_reason: unsupported,
    }
}

/// 扫描 Grok Build：`config.toml` 的 `models.default` + 对应 `[model.*]` 表。
pub fn scan_grok() -> AgentScan {
    let path = home().join(".grok").join("config.toml");
    let present = path.exists();
    let mut providers = Vec::new();

    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(doc) = text.parse::<toml_edit::DocumentMut>() {
            let default = doc
                .get("models")
                .and_then(|m| m.get("default"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !default.is_empty() {
                if let Some(t) = doc
                    .get("model")
                    .and_then(|t| t.as_table_like())
                    .and_then(|t| t.get(default))
                    .and_then(|i| i.as_table_like())
                {
                    let name = t.get("name").and_then(|v| v.as_str()).unwrap_or(default);
                    let base = t.get("base_url").and_then(|v| v.as_str()).unwrap_or("");
                    let model = t.get("model").and_then(|v| v.as_str()).unwrap_or("");
                    let api_key = t.get("api_key").and_then(|v| v.as_str()).unwrap_or("");
                    let ctx = t
                        .get("context_window")
                        .and_then(|v| v.as_integer())
                        .map(|v| v as u64);

                    let mut spec = ModelSpec::new(model);
                    spec.name = Some(name.to_string());
                    spec.context_window = ctx;

                    providers.push(FoundProvider {
                        id: default.to_string(),
                        name: name.to_string(),
                        base_url: base.to_string(),
                        api_kind: t
                            .get("api_backend")
                            .and_then(|v| v.as_str())
                            .map(ProviderKind::parse),
                        import_key: ImportKey(api_key.to_string()),
                        key_fp: if api_key.len() >= 16 {
                            fp(api_key)
                        } else {
                            String::new()
                        },
                        key_len: api_key.len(),
                        models: if model.is_empty() { vec![] } else { vec![spec] },
                        location: format!("config.toml · model.\"{default}\""),
                    });
                }
            }
        }
    }

    let unsupported = if present && providers.is_empty() {
        Some("走 xAI 官方登录，没有第三方模型表".to_string())
    } else {
        None
    };
    AgentScan {
        agent: "grok".into(),
        present,
        providers,
        unsupported_reason: unsupported,
    }
}

/// 扫描 OpenClaw：`openclaw.json` 的 `models.providers`。
pub fn scan_openclaw() -> AgentScan {
    let path = home().join(".openclaw").join("openclaw.json");
    let present = path.exists();
    let mut providers = Vec::new();

    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(json) = serde_json::from_str::<Value>(&text) {
            if let Some(map) = json
                .pointer("/models/providers")
                .and_then(|v| v.as_object())
            {
                for (id, p) in map {
                    let key = p.get("apiKey").and_then(|v| v.as_str()).unwrap_or("");
                    let models = p
                        .get("models")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|m| {
                                    let mid = m.get("id").and_then(|v| v.as_str())?;
                                    let mut spec = ModelSpec::new(mid);
                                    spec.name =
                                        m.get("name").and_then(|v| v.as_str()).map(String::from);
                                    spec.context_window =
                                        m.get("contextWindow").and_then(|v| v.as_u64());
                                    spec.max_output_tokens =
                                        m.get("maxTokens").and_then(|v| v.as_u64());
                                    Some(spec)
                                })
                                .collect()
                        })
                        .unwrap_or_default();

                    providers.push(FoundProvider {
                        id: id.clone(),
                        name: id.clone(),
                        base_url: p
                            .get("baseUrl")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        api_kind: p
                            .get("api")
                            .and_then(|v| v.as_str())
                            .map(ProviderKind::parse),
                        import_key: ImportKey(key.to_string()),
                        key_fp: if key.len() >= 16 {
                            fp(key)
                        } else {
                            String::new()
                        },
                        key_len: key.len(),
                        models,
                        location: format!("openclaw.json · models.providers.{id}"),
                    });
                }
            }
        }
    }

    AgentScan {
        agent: "openclaw".into(),
        present,
        providers,
        unsupported_reason: None,
    }
}

/// 扫描 Kimi Code：`config.toml` 的 `[providers.<id>]` + `[models.<alias>]`。
pub fn scan_kimi() -> AgentScan {
    let dir = if let Ok(v) = std::env::var("KIMI_CODE_HOME") {
        let v = v.trim();
        if v.is_empty() {
            home().join(".kimi-code")
        } else {
            PathBuf::from(v)
        }
    } else {
        home().join(".kimi-code")
    };
    let path = dir.join("config.toml");
    let present = path.exists();
    let mut providers = Vec::new();

    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(doc) = text.parse::<toml_edit::DocumentMut>() {
            // 先建 provider id → 模型列表 的索引（模型在 [models.<alias>] 下）
            let mut by_provider: std::collections::BTreeMap<String, Vec<ModelSpec>> =
                Default::default();
            if let Some(models) = doc.get("models").and_then(|i| i.as_table_like()) {
                for (alias, item) in models.iter() {
                    let Some(t) = item.as_table_like() else {
                        continue;
                    };
                    let Some(pid) = t.get("provider").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let mid = t.get("model").and_then(|v| v.as_str()).unwrap_or(alias);
                    let mut spec = ModelSpec::new(mid);
                    spec.name = t
                        .get("display_name")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    spec.context_window = t
                        .get("max_context_size")
                        .and_then(|v| v.as_integer())
                        .map(|v| v as u64);
                    by_provider.entry(pid.to_string()).or_default().push(spec);
                }
            }

            if let Some(tbl) = doc.get("providers").and_then(|i| i.as_table_like()) {
                for (id, item) in tbl.iter() {
                    let Some(t) = item.as_table_like() else {
                        continue;
                    };
                    let key = t.get("api_key").and_then(|v| v.as_str()).unwrap_or("");
                    providers.push(FoundProvider {
                        id: id.to_string(),
                        name: id.to_string(),
                        base_url: t
                            .get("base_url")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        api_kind: t
                            .get("type")
                            .and_then(|v| v.as_str())
                            .map(kimi_type_to_kind),
                        import_key: ImportKey(key.to_string()),
                        key_fp: if key.len() >= 16 {
                            fp(key)
                        } else {
                            String::new()
                        },
                        key_len: key.len(),
                        models: by_provider.get(id).cloned().unwrap_or_default(),
                        location: format!("config.toml · providers.{id}"),
                    });
                }
            }
        }
    }

    AgentScan {
        agent: "kimi".into(),
        present,
        providers,
        unsupported_reason: None,
    }
}

/// Kimi 的 `type` → 本工具协议。
fn kimi_type_to_kind(s: &str) -> ProviderKind {
    match s {
        "anthropic" => ProviderKind::Anthropic,
        "openai_responses" => ProviderKind::OpenaiResponses,
        "google-genai" | "vertexai" => ProviderKind::GoogleGenAi,
        _ => ProviderKind::OpenaiChat,
    }
}

/// 扫描 MiniMax Code：`config.yaml` 的 `custom_provider` 段。
pub fn scan_minimax() -> AgentScan {
    let dir = {
        let mut found = None;
        for var in ["MINIMAX_DATA_DIR", "MAVIS_DATA_DIR"] {
            if let Ok(v) = std::env::var(var) {
                let v = v.trim();
                if !v.is_empty() {
                    found = Some(PathBuf::from(v));
                    break;
                }
            }
        }
        found.unwrap_or_else(|| home().join(".minimax"))
    };
    let path = dir.join("config.yaml");
    let present = path.exists();
    let mut providers = Vec::new();

    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Some(block) = find_yaml_top_block(&text, "custom_provider") {
            providers = parse_mcode_custom_providers(block);
        }
    }

    AgentScan {
        agent: "minimax".into(),
        present,
        providers,
        unsupported_reason: None,
    }
}

/// 解析 MCode 的 `custom_provider:` 段。
///
/// 这里是**字典**（二级键就是 provider id），和 Hermes 的列表不同。
/// 只收 `kind` 为 `custom`（或缺省）的节点 —— 其它是 MCode 自己的账号。
fn parse_mcode_custom_providers(block: Vec<&str>) -> Vec<FoundProvider> {
    #[derive(Default)]
    struct Cur {
        id: String,
        name: String,
        base: String,
        api: String,
        api_key: String,
        kind: String,
        models: Vec<ModelSpec>,
    }

    let mut out: Vec<FoundProvider> = Vec::new();
    let mut cur: Option<Cur> = None;
    let mut cur_model: Option<ModelSpec> = None;

    fn flush_model(cur: &mut Option<Cur>, m: &mut Option<ModelSpec>) {
        if let (Some(c), Some(spec)) = (cur.as_mut(), m.take()) {
            c.models.push(spec);
        }
    }

    fn flush_provider(out: &mut Vec<FoundProvider>, cur: &mut Option<Cur>) {
        let Some(c) = cur.take() else { return };
        if c.id.is_empty() || (!c.kind.is_empty() && c.kind != "custom") {
            return;
        }
        out.push(FoundProvider {
            id: c.id.clone(),
            name: if c.name.is_empty() {
                c.id.clone()
            } else {
                c.name.clone()
            },
            base_url: c.base,
            api_kind: if c.api.is_empty() {
                // MiniMax Code 省略 api 时使用 Anthropic Messages，与写入端一致。
                Some(ProviderKind::Anthropic)
            } else {
                Some(ProviderKind::parse(&c.api))
            },
            import_key: ImportKey(c.api_key.to_string()),
            key_fp: if c.api_key.len() >= 16 {
                fp(&c.api_key)
            } else {
                String::new()
            },
            key_len: c.api_key.len(),
            models: c.models,
            location: format!("config.yaml · custom_provider.{}", c.id),
        });
    }

    // 当前所在子段：None 表示 provider 的直属字段，
    // "options" / "models" 表示进入了对应子段。
    // 没有这个状态就无法区分缩进 6 的 `baseURL:`（options 下）
    // 和 `glm-5.2:`（models 下）—— 两者缩进相同。
    let mut section: Option<&str> = None;

    for line in block {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let t = line.trim();

        // 二级键：一个 provider
        if indent == 2 && t.ends_with(':') {
            flush_model(&mut cur, &mut cur_model);
            flush_provider(&mut out, &mut cur);
            cur = Some(Cur {
                id: t.trim_end_matches(':').to_string(),
                ..Default::default()
            });
            section = None;
            continue;
        }

        // 三级键：name / kind / api / options / models
        if indent == 4 {
            flush_model(&mut cur, &mut cur_model);
            let Some((k, v)) = t.split_once(':') else {
                continue;
            };
            let k = k.trim();
            let v = unquote_yaml(v.trim());
            match k {
                "options" => {
                    section = Some("options");
                    continue;
                }
                "models" => {
                    section = Some("models");
                    continue;
                }
                _ => {}
            }
            if let Some(c) = cur.as_mut() {
                match k {
                    "name" => c.name = v,
                    "kind" => c.kind = v,
                    "api" => c.api = v,
                    _ => {}
                }
            }
            continue;
        }

        // 缩进 6：看当前子段
        if indent == 6 {
            match section {
                Some("options") => {
                    let Some((k, v)) = t.split_once(':') else {
                        continue;
                    };
                    let v = unquote_yaml(v.trim());
                    if let Some(c) = cur.as_mut() {
                        match k.trim() {
                            "baseURL" => c.base = v,
                            "apiKey" => c.api_key = v,
                            _ => {}
                        }
                    }
                    continue;
                }
                Some("models") => {
                    flush_model(&mut cur, &mut cur_model);
                    if t.ends_with(':') {
                        let mut spec = ModelSpec::new(t.trim_end_matches(':').to_string());
                        spec.input_modalities = vec!["text".to_string()];
                        cur_model = Some(spec);
                    }
                    continue;
                }
                _ => continue,
            }
        }

        // 模型字段（缩进 8）与 limit 下的字段（缩进 10）
        if indent >= 8 {
            let Some((k, v)) = t.split_once(':') else {
                continue;
            };
            let v = v.trim();
            if let Some(spec) = cur_model.as_mut() {
                match k.trim() {
                    "name" => spec.name = Some(unquote_yaml(v)),
                    "reasoning" => spec.reasoning = Some(v == "true"),
                    "context" => spec.context_window = v.parse().ok(),
                    "output" => spec.max_output_tokens = v.parse().ok(),
                    _ => {}
                }
            }
        }
    }

    flush_model(&mut cur, &mut cur_model);
    flush_provider(&mut out, &mut cur);
    out
}

/// 扫描全部支持的 agent。
pub fn scan_all() -> Vec<AgentScan> {
    vec![
        scan_zcode(),
        scan_pi(),
        scan_opencode(),
        scan_codex(),
        scan_claude(),
        scan_workbuddy(),
        scan_dsh(),
        scan_hermes(),
        scan_gemini(),
        scan_grok(),
        scan_openclaw(),
        scan_kimi(),
        scan_minimax(),
    ]
}
