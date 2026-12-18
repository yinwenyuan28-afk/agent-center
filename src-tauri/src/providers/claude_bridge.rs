//! Claude Code 只说 Anthropic Messages。上游是 OpenAI Chat / Responses 时，
//! 本地听 `127.0.0.1:15722`，把 `/v1/messages` 翻成上游的协议再翻回来。
//!
//! 转发前先翻译模型名：代理模式下注入器写进 `settings.json` 的是稳定别名
//! （`claude-opus-5` / `claude-sonnet-5` / `claude-haiku-5-5`，见 `claude.rs` 的
//! `PROXY_ALIASES`），别名只是让 Claude Code 按它认识的模型表算窗口和思考参数，
//! 不是上游真有这个模型。桥接按桥接文件里的档位映射把别名换成上游真实模型 id
//! 之后再决定走哪条路径。不翻译就原样转发时，上游会拿别名当真实的 Claude 模型
//! 查套餐权益，直接报 `403 MODEL_NOT_IN_PLAN`。
//!
//! 模型 id 去掉厂商前缀后以 `claude-` 开头的（翻译后的真实模型也算），认为
//! 上游提供 `/messages`，原样转发；其余走转换：母版协议是 OpenAI Responses
//! 就翻成 `/responses`，其余翻成 `/chat/completions`。
//!
//! 上游回复里的推理内容（Responses 的 reasoning 项、`reasoning_summary_text`
//! 增量，Chat 的 `reasoning_content`）翻成 Anthropic `thinking` 块回传。
//! 不传的话，Claude Code 在模型思考期间（高推理档位下动辄数秒到数分钟）
//! 界面完全没有输出，看起来像卡死，也没法用 Ctrl+O 展开看思考摘要。
//!
//! 转换只在 agentcenter 窗口开着时生效。密钥不写进这个文件，
//! Claude Code 用 `ANTHROPIC_AUTH_TOKEN` 带过来，这里原样交给上游。

use super::model::{ClaudeModelMap, ProviderKind};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;

pub const BRIDGE_PORT: u16 = 15722;

pub fn bridge_base_url() -> String {
    format!("http://127.0.0.1:{BRIDGE_PORT}")
}

pub fn config_path() -> PathBuf {
    super::store::home_dir()
        .join(".agents")
        .join("claude-bridge.json")
}

/// 去掉 `vendor/` 这类前缀之后，是不是 Claude 原生模型名。
pub fn model_speaks_messages(id: &str) -> bool {
    id.rsplit(|c| c == '/' || c == ':')
        .next()
        .unwrap_or(id)
        .trim()
        .to_ascii_lowercase()
        .starts_with("claude-")
}

/// 这一家要不要经本地转换再交给 Claude Code。
///
/// **只看协议，不看模型名**。早期实现还会按「模型 id 不是 claude- 开头」
/// 判断，但那个推断是错的：Anthropic 兼容端点（如 MiniMax 的
/// `api.minimax.cn/anthropic`）本来就提供 `/v1/messages`，模型名是
/// 厂商自己的（`MiniMax-M3`），直连完全正常。按模型名判断会把这类
/// 端点错误地送去 `/chat/completions`，直接 404。
///
/// 协议在母版里是按 agent 分开的（`agent_kinds.claude`），用户可以
/// 明确指定这一家对 Claude 用哪种协议 —— 以声明为准。
///
/// 判断模型名的函数仍然保留，因为转换层内部要用它决定单个请求走哪条
/// 上游路径（混合了 claude-* 模型的网关）。
pub fn needs_bridge(kind: ProviderKind, _model_ids: &[String]) -> bool {
    !matches!(kind, ProviderKind::Anthropic)
}

/// 生成桥接文件 `~/.agents/claude-bridge.json` 的内容。
///
/// 参数：
/// - `upstream`：上游端点地址（母版的 `base_url`）。
/// - `kind`：该 provider 对 Claude 使用的上游协议。
/// - `model_map`：注入器已经解析好的档位映射（每档填最终的真实模型 id，
///   母版没写映射时按模型下标回退也在这里算完）。
///
/// 返回值：带换行结尾的 JSON 文本。`model_map` 全空时不写这个键，
/// 保持与旧版桥接文件同样的形状，老的读取方不受影响。
///
/// 设计意图：桥接在独立进程里（界面进程或 `bridge run` 子进程）运行，
/// 看不到母版，只能看这个文件。档位映射必须在写入时一并记下，
/// 转换层才能在转发前把 `claude.rs` 写入的稳定别名换成真实模型名。
pub fn bridge_file_content(upstream: &str, kind: ProviderKind, model_map: &ClaudeModelMap) -> String {
    let mut value = json!({
        "upstream": upstream,
        "kind": kind.as_str(),
    });
    if !model_map.is_empty() {
        if let Some(obj) = value.as_object_mut() {
            obj.insert(
                "model_map".to_string(),
                serde_json::to_value(model_map).unwrap_or(Value::Null),
            );
        }
    }
    let mut s = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string());
    s.push('\n');
    s
}

/// 窗口进程里听一次。端口已被占用就放弃，不报错。
pub fn ensure_started() {
    static START: Once = Once::new();
    START.call_once(|| {
        std::thread::spawn(|| {
            if let Err(e) = serve() {
                eprintln!("Claude 协议转换没听上：{e}");
            }
        });
    });
}

/// 端口上现在有没有东西在听。
///
/// 用「连一下看能不能建立 TCP 连接」判断，比查端口占用表简单。
/// 只回答「有没有人在听」，不区分是谁 —— 那个交给 [is_our_bridge]。
pub fn port_in_use() -> bool {
    use std::net::SocketAddr;
    let addr: SocketAddr = ([127, 0, 0, 1], BRIDGE_PORT).into();
    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok()
}

/// 端口上听的是不是本工具的转换层。
///
/// 请求 `GET /health` 看返回的 `service` 字段。这样能区分：
/// - 我们的转换层在听（可能是 GUI 进程起的，也可能是 `bridge start` 起的）
/// - 端口被别的程序占了
///
/// 两种情况的处置完全不同：前者什么都不用做，后者要让用户先查清占用者。
pub fn is_our_bridge() -> bool {
    use std::io::{Read, Write};
    use std::net::SocketAddr;

    let addr: SocketAddr = ([127, 0, 0, 1], BRIDGE_PORT).into();
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500))
    else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));

    if stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }

    let mut buf = [0u8; 512];
    let mut got = Vec::new();
    // 读到够判断就停：响应体很短，通常一次就够
    while got.len() < 400 {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => got.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&got);
    // 新版本：/health 直接报出服务名。
    // 旧版本（没有 /health）：对任何非 POST /v1/messages 都回 404 + 固定错误体。
    // 两种情况都是「我们的转换层在听」，只是新旧版本差异 —— 不认旧版会
    // 让升级过渡期把用户自己的转换层误报成「被其它程序占用」。
    text.contains("agentcenter-claude-bridge") || text.contains("只接受 POST /v1/messages")
}

/// 后台运行进程的 pid 记录文件。
///
/// `bridge start` 启动的子进程会把 pid 写在这里，`bridge stop` 读它来杀。
/// 放在 `~/.agents/` 而不是临时目录，这样重启后仍能停掉上一个进程。
pub fn pidfile_path() -> PathBuf {
    super::store::home_dir()
        .join(".agents")
        .join("claude-bridge.pid")
}

/// 转换层的当前状态，供 `bridge status` 用。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeStatus {
    /// 端口号
    pub port: u16,
    /// 端口上有没有进程在听
    pub listening: bool,
    /// 在听的是不是本工具的转换层（`GET /health` 认出来的）
    pub ours: bool,
    /// 转换配置文件的路径
    pub config_path: String,
    /// 转换配置是否存在
    pub configured: bool,
    /// 上游地址，未配置时为空
    pub upstream: String,
    /// 上游协议，未配置时为空
    pub kind: String,
    /// 后台进程的 pid，没有后台进程时为 None
    pub pid: Option<u32>,
}

/// 读当前状态。不启动任何东西。
pub fn status_report() -> BridgeStatus {
    let listening = port_in_use();
    let ours = listening && is_our_bridge();
    let (configured, upstream, kind) = match read_bridge_file() {
        Ok(f) => (true, f.upstream, f.kind),
        Err(_) => (false, String::new(), String::new()),
    };

    BridgeStatus {
        port: BRIDGE_PORT,
        listening,
        ours,
        config_path: crate::config::contract_tilde(&config_path()),
        configured,
        upstream,
        kind,
        pid: read_pid(),
    }
}

/// 前台阻塞运行，直到进程被结束。
///
/// `bridge run` 用这个。端口被占时返回错误而不是静默退出 ——
/// 用户明确要求运行，静默退出会让人以为起来了。
pub fn run_blocking() -> anyhow::Result<()> {
    serve().map_err(|e| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            anyhow::anyhow!(
                "端口 {BRIDGE_PORT} 已被占用。可能已有一个转换进程在跑，用 `agentcenter bridge status` 查看"
            )
        } else {
            anyhow::anyhow!("监听 {BRIDGE_PORT} 失败：{e}")
        }
    })
}

/// 读 pidfile，校验那个进程还活着。
///
/// pid 会被系统复用，所以不能只看「进程存不存在」，还要确认它确实是
/// agentcenter —— 否则可能误杀一个凑巧复用同号的其他程序。
pub fn read_pid() -> Option<u32> {
    let text = std::fs::read_to_string(pidfile_path()).ok()?;
    let pid: u32 = text.trim().parse().ok()?;
    if process_is_agentcenter(pid) {
        Some(pid)
    } else {
        // pid 已失效或已被别的程序复用，清掉陈旧记录
        let _ = std::fs::remove_file(pidfile_path());
        None
    }
}

/// 判断某个 pid 是不是还在跑的 agentcenter 进程。
fn process_is_agentcenter(pid: u32) -> bool {
    let filter = format!("PID eq {pid}");
    let Ok(out) = crate::proc::output("tasklist", &["/FI", &filter, "/NH", "/FO", "CSV"], None)
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    text.contains("agentcenter")
}

/// 后台启动一个 `agentcenter bridge run`。
///
/// 返回新进程的 pid。已经在听时直接返回现有 pid（或 0 表示有人在听
/// 但不是我们起的），不重复启动。
pub fn start_detached() -> anyhow::Result<u32> {
    if port_in_use() {
        if is_our_bridge() {
            // 已经有一个本工具的转换层在听（很可能是图形界面进程起的），
            // 不需要再起一个
            if let Some(pid) = read_pid() {
                return Ok(pid);
            }
            anyhow::bail!(
                "端口 {BRIDGE_PORT} 上已经有一个 agentcenter 转换层在听（可能是图形界面进程起的），不需要再启动"
            );
        }
        anyhow::bail!(
            "端口 {BRIDGE_PORT} 已被其它程序占用。用 `netstat -ano | findstr 15722` 查出 pid 后处理"
        );
    }

    let exe = std::env::current_exe()
        .map_err(|e| anyhow::anyhow!("拿不到自身路径，无法后台启动：{e}"))?;

    let mut cmd = crate::proc::new(&exe.to_string_lossy());
    cmd.arg("bridge").arg("run");
    // 脱离当前终端：不继承标准输入输出，否则调用方退出时管道断开，
    // 子进程写日志会失败。输出直接丢弃，日志靠 bridge status 看
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    let child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("启动转换进程失败：{e}"))?;
    let pid = child.id();

    // 等一下确认它真的起来了。转换层是 bind 之后立刻可连，
    // 300ms 足够；等不到就报错，不假装成功
    let addr: std::net::SocketAddr = ([127, 0, 0, 1], BRIDGE_PORT).into();
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            let _ = std::fs::write(pidfile_path(), pid.to_string());
            return Ok(pid);
        }
    }

    anyhow::bail!("转换进程已启动（pid {pid}）但端口 {BRIDGE_PORT} 没听上，请用 `bridge run` 前台排查")
}

/// 停掉后台启动的进程。
///
/// 返回被停掉的 pid。没有后台进程时返回 None。
pub fn stop_detached() -> anyhow::Result<Option<u32>> {
    let Some(pid) = read_pid() else {
        return Ok(None);
    };

    let status = crate::proc::status("taskkill", &["/PID", &pid.to_string(), "/F"], None)
        .map_err(|e| anyhow::anyhow!("执行 taskkill 失败：{e}"))?;
    let _ = std::fs::remove_file(pidfile_path());

    if status.success() {
        Ok(Some(pid))
    } else {
        // 进程可能刚好自己退了，pidfile 已清掉，当作已停
        Ok(Some(pid))
    }
}


fn serve() -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", BRIDGE_PORT))?;
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        std::thread::spawn(move || {
            let _ = handle_conn(stream);
        });
    }
    Ok(())
}

struct Incoming {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn handle_conn(mut stream: TcpStream) -> std::io::Result<()> {
    let _ = stream.set_nodelay(true);
    let Some(req) = read_request(&mut stream)? else {
        return Ok(());
    };

    // 标识端点。只用来回答「这个端口上是不是我们的转换层」——
    // `bridge start` 靠它区分「已经有一个 agentcenter 在跑」和
    // 「端口被别的程序占了」，两种情况的处置完全不同。
    // 不带任何上游信息，被本机其他程序探测到也没有危害。
    if req.method == "GET" && req.path.split('?').next() == Some("/health") {
        return write_json(
            &mut stream,
            200,
            &json!({"service": "agentcenter-claude-bridge", "port": BRIDGE_PORT}),
        );
    }

    // 词元计数端点：Claude Code 在算上下文用量时可能调 POST /v1/messages/count_tokens。
    // 翻译型上游没有这个端点（只有 Anthropic 官方有），回 404 会让客户端每次都报错重试；
    // 本地按文字量估一个数返回，精度粗但够上下文管理用，不需要连上游。
    if req.method == "POST"
        && req.path.split('?').next() == Some("/v1/messages/count_tokens")
    {
        let payload: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        return write_json(
            &mut stream,
            200,
            &json!({"input_tokens": estimate_input_tokens(&payload)}),
        );
    }

    if req.method != "POST" || !is_messages_path(&req.path) {
        return write_json(
            &mut stream,
            404,
            &json!({"type":"error","error":{"type":"not_found_error","message":"只接受 POST /v1/messages"}}),
        );
    }
    let payload: Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(e) => {
            return write_json(
                &mut stream,
                400,
                &json!({"type":"error","error":{"type":"invalid_request_error","message":e.to_string()}}),
            );
        }
    };
    let cfg = match read_bridge_file() {
        Ok(c) => c,
        Err(msg) => {
            return write_json(
                &mut stream,
                503,
                &json!({"type":"error","error":{"type":"api_error","message":msg}}),
            );
        }
    };
    let model = payload.get("model").and_then(|v| v.as_str()).unwrap_or("");
    // 先把稳定别名（如 claude-opus-5）换成母版映射的上游真实模型名，再按
    // 真实模型名决定上游路径。顺序不能反：别名长着 claude- 的样子，
    // 先路由会误判成「上游原生支持 Messages」并把别名原样发去上游查套餐。
    // 回复组装仍用客户端发来的 `model`（别名），让 Claude Code 按自己
    // 认识的模型名看待这次回复。
    let upstream_model = translate_model(model, &cfg.model_map);
    let route = route_for(&upstream_model, &cfg.kind);
    if route == Route::Unsupported {
        return write_json(
            &mut stream,
            400,
            &json!({
                "type":"error",
                "error":{
                    "type":"invalid_request_error",
                    "message":"Google 原生协议还不能转成 Claude 的 Messages。请改用 OpenAI Chat 或 Responses。"
                }
            }),
        );
    }
    let key = incoming_key(&req.headers);
    let url = upstream_url(&cfg.upstream, route.path());
    let stream_mode = payload.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    // 只有模型名真正被翻译过时才改请求体，免得动到不相关的字段顺序与内容。
    let effective_payload;
    let effective_ref = if upstream_model != model {
        let mut cloned = payload.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert(
                "model".to_string(),
                Value::String(upstream_model.clone()),
            );
        }
        effective_payload = cloned;
        &effective_payload
    } else {
        &payload
    };
    let outbound = match route {
        Route::Messages => effective_ref.clone(),
        Route::Chat => to_chat_body(effective_ref),
        Route::Responses => to_responses_body(effective_ref),
        Route::Unsupported => unreachable!(),
    };
    // anthropic-version 用客户端带来的值（没有才用默认）：直通的 Messages
    // 上游可能按版本决定行为，写死旧版本会让它走旧分支。
    let anthropic_version = incoming_header(&req.headers, "anthropic-version")
        .unwrap_or_else(|| "2023-06-01".to_string());
    let mut send = upstream_agent()
        .post(&url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .set("Accept-Encoding", "identity")
        .set("Authorization", &format!("Bearer {key}"))
        .set("x-api-key", &key)
        .set("anthropic-version", &anthropic_version);
    // anthropic-beta 只在直通上游时转发：服务端分类检查要靠它与请求体的
    // safeguards 字段配对（见官方 gateway 协议说明）。翻译型上游不认
    // Anthropic 的 beta 语义，传过去也没用，还可能被严格的上游拒收。
    if route == Route::Messages {
        if let Some(beta) = incoming_header(&req.headers, "anthropic-beta") {
            send = send.set("anthropic-beta", &beta);
        }
    }
    let text = match serde_json::to_string(&outbound) {
        Ok(t) => t,
        Err(e) => {
            return write_json(
                &mut stream,
                500,
                &json!({"type":"error","error":{"type":"api_error","message":e.to_string()}}),
            );
        }
    };
    match send.send_string(&text) {
        Ok(resp) => forward_ok(&mut stream, resp, route, model, stream_mode),
        Err(ureq::Error::Status(code, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            // 上游错误原样带回类型与消息：统一抹成 api_error 会让 Claude Code
            // 把参数错误也当成服务端故障重试，真正的错因反而看不到。
            let parsed = serde_json::from_str::<Value>(&body).ok();
            let err_type = parsed
                .as_ref()
                .and_then(|v| v.pointer("/error/type"))
                .and_then(|t| t.as_str())
                .unwrap_or("api_error")
                .to_string();
            let msg = parsed
                .as_ref()
                .and_then(|v| {
                    v.pointer("/error/message")
                        .or_else(|| v.pointer("/message"))
                        .or_else(|| v.pointer("/detail"))
                        .and_then(|m| m.as_str())
                        .map(|s| s.to_string())
                })
                .unwrap_or(body);
            write_json(
                &mut stream,
                code,
                &json!({"type":"error","error":{"type":err_type,"message":msg}}),
            )
        }
        Err(e) => write_json(
            &mut stream,
            502,
            &json!({"type":"error","error":{"type":"api_error","message":e.to_string()}}),
        ),
    }
}

fn forward_ok(
    stream: &mut TcpStream,
    resp: ureq::Response,
    route: Route,
    model: &str,
    stream_mode: bool,
) -> std::io::Result<()> {
    if route == Route::Messages {
        if stream_mode {
            pipe_chunked(stream, resp.into_reader())
        } else {
            let body = resp.into_string().unwrap_or_default();
            write_raw(stream, 200, "application/json", body.as_bytes())
        }
    } else if stream_mode {
        let reader = resp.into_reader();
        let mut out = AnthropicStream::new(model);
        write_sse_headers(stream)?;
        let translated = std::io::BufReader::new(reader);
        for line in std::io::BufRead::lines(translated) {
            let Ok(line) = line else { break };
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            let piece = match route {
                Route::Chat => out.push_chat(data),
                Route::Responses => out.push_responses(data),
                _ => String::new(),
            };
            if !piece.is_empty() {
                write_chunk(stream, piece.as_bytes())?;
            }
        }
        let tail = out.finish();
        if !tail.is_empty() {
            write_chunk(stream, tail.as_bytes())?;
        }
        write_chunk(stream, b"")
    } else {
        let body = resp.into_string().unwrap_or_default();
        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let converted = match route {
            Route::Chat => chat_response_to_anthropic(&parsed, model),
            Route::Responses => responses_response_to_anthropic(&parsed, model),
            _ => parsed,
        };
        write_json(stream, 200, &converted)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Messages,
    Chat,
    Responses,
    Unsupported,
}

impl Route {
    fn path(self) -> &'static str {
        match self {
            Route::Messages => "messages",
            Route::Chat => "chat/completions",
            Route::Responses => "responses",
            Route::Unsupported => "messages",
        }
    }
}

/// 把请求里的模型名按档位映射换成上游真实模型 id。
///
/// 参数：
/// - `model`：Claude Code 发来的模型名。代理模式下是注入器写入的稳定别名
///   （`claude-opus-5` / `claude-sonnet-5` / `claude-haiku-5-5`）。
/// - `map`：桥接文件里记下的档位映射，四档都已在写入时解析成真实模型 id。
///
/// 返回值：翻译后的模型名；映射里没有对应档位时原样返回。
///
/// 设计意图：档位按去掉厂商前缀（最后一个 `/` 或 `:` 之后）再判断，
/// 这样 `anthropic/claude-opus-5` 这类写法也能进 Opus 档；不在三档里
/// 的其它 `claude-*`（如小快模型用的 Haiku 之外的写法、未来新增档位）
/// 回退到默认档。非 `claude-*` 的名字不是别名，原样放行（用户手写的
/// 真实模型名，如 `deepseek/deepseek-v4.1-flash`）。
fn translate_model(model: &str, map: &ClaudeModelMap) -> String {
    let bare = model
        .rsplit(|c| c == '/' || c == ':')
        .next()
        .unwrap_or(model)
        .trim()
        .to_ascii_lowercase();
    let mapped = if bare.starts_with("claude-opus") {
        map.opus.as_deref()
    } else if bare.starts_with("claude-sonnet") {
        map.sonnet.as_deref()
    } else if bare.starts_with("claude-haiku") {
        map.haiku.as_deref()
    } else if bare.starts_with("claude-") {
        map.default_model.as_deref()
    } else {
        None
    };
    match mapped {
        Some(id) if !id.trim().is_empty() => id.to_string(),
        _ => model.to_string(),
    }
}

fn route_for(model: &str, kind: &str) -> Route {
    if kind == "google-generative-ai" && !model_speaks_messages(model) {
        return Route::Unsupported;
    }
    if model_speaks_messages(model) {
        return Route::Messages;
    }
    if kind == "openai-responses" {
        Route::Responses
    } else {
        Route::Chat
    }
}

/// base 已经以 `/v1` 结尾就不再加一段。
pub fn upstream_url(base: &str, route: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/{route}")
    } else {
        format!("{base}/v1/{route}")
    }
}

#[derive(serde::Deserialize)]
struct BridgeFile {
    upstream: String,
    kind: String,
    /// 档位别名到上游真实模型 id 的映射，写入时已经解析好（见
    /// `bridge_file_content`）。旧版桥接文件没有这个键，缺失时按空映射
    /// 处理：别名原样转发，与旧行为一致，不会因为升级桥接文件就突然断掉。
    #[serde(default)]
    model_map: ClaudeModelMap,
}

fn read_bridge_file() -> Result<BridgeFile, String> {
    let path = config_path();
    let text = std::fs::read_to_string(&path).map_err(|_| {
        "还没有转换上游。先在 agentcenter 里把这个 provider 应用到 Claude。".to_string()
    })?;
    serde_json::from_str(&text).map_err(|e| format!("转换配置读不了：{e}"))
}

fn is_messages_path(path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    path == "/v1/messages" || path == "/messages"
}

/// 全进程共用的上游 HTTP 客户端。
///
/// 返回值：进程内唯一的 `ureq::Agent`（`OnceLock` 保证只建一次）。
/// 设计意图：每个请求新建 Agent 会丢掉连接池，每次都要重新做一次
/// TLS 握手才能连上上游。任务里请求又多又密（每轮对话、每次工具调用
/// 检查都是一次请求），这笔握手开销累积起来很可观；共用一个 Agent
/// 后连接可以复用。`ureq::Agent` 本身是线程安全的，各连接线程共用无碍。
fn upstream_agent() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(600))
            .build()
    })
}

/// 在请求头列表里按名字取第一个值（键名已在读取请求时统一转小写）。
///
/// 参数：`headers` 是 [`read_request`] 读到的头列表，`name` 是小写键名。
/// 返回值：找到返回其值副本，没有返回 `None`。
fn incoming_header(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
}

/// 本地估算一次请求的输入词元数，供 `/v1/messages/count_tokens` 端点用。
///
/// 参数：`payload` 是 count_tokens 请求体（含 system / messages / tools）。
/// 返回值：估算的输入词元数，至少 1。
///
/// 设计意图：翻译型上游没有 count_tokens 接口，客户端问用量时只能本地估。
/// 估法：system 与 messages 里所有字符串的字符数，ASCII 字符按 4 个顶 1 个
/// 词元、非 ASCII（如中文）按 1 个字符顶 1 个词元，再加上 tools 定义本身
/// 的字符数（工具定义也要计入上游输入）。这只是粗估，给上下文管理定个
/// 量级用，不追求精确。
fn estimate_input_tokens(payload: &Value) -> u64 {
    fn weighted_chars(text: &str) -> f64 {
        text.chars()
            .map(|c| if c.is_ascii() { 0.25 } else { 1.0 })
            .sum()
    }
    fn collect_strings(value: &Value, out: &mut String) {
        match value {
            Value::String(s) => out.push_str(s),
            Value::Array(arr) => {
                for item in arr {
                    collect_strings(item, out);
                }
            }
            Value::Object(map) => {
                for v in map.values() {
                    collect_strings(v, out);
                }
            }
            _ => {}
        }
    }
    let mut weighted = 0.0f64;
    let mut text = String::new();
    for key in ["system", "messages"] {
        if let Some(v) = payload.get(key) {
            text.clear();
            collect_strings(v, &mut text);
            weighted += weighted_chars(&text);
        }
    }
    if let Some(tools) = payload.get("tools") {
        let serialized = serde_json::to_string(tools).unwrap_or_default();
        weighted += weighted_chars(&serialized);
    }
    let estimated = weighted.ceil() as u64;
    if estimated == 0 {
        1
    } else {
        estimated
    }
}

fn incoming_key(headers: &[(String, String)]) -> String {
    for (k, v) in headers {
        if k == "x-api-key" {
            return v.clone();
        }
    }
    for (k, v) in headers {
        if k == "authorization" {
            return v
                .strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
                .unwrap_or(v)
                .to_string();
        }
    }
    String::new()
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Incoming>> {
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let header_end = loop {
        if buf.len() > 2 * 1024 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "请求头过大",
            ));
        }
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_sep(&buf) {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let mut headers = Vec::new();
    let mut content_length = 0usize;
    let mut chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
            headers.push((key, val));
        }
    }
    // 分块编码（Transfer-Encoding: chunked）的请求没有 Content-Length：
    // 按旧逻辑读会得到空 body、整条请求被当坏 JSON 拒掉。Claude Code
    // 本身发定长 body，但其它客户端/代理会分块发，这里一并认了。
    let body = if chunked {
        read_chunked_body(stream, buf[header_end + 4..].to_vec())?
    } else {
        if content_length > 20 * 1024 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "请求体过大",
            ));
        }
        let mut body = buf[header_end + 4..].to_vec();
        while body.len() < content_length {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(content_length);
        body
    };
    Ok(Some(Incoming {
        method,
        path,
        headers,
        body,
    }))
}

/// 解码一具分块编码（chunked）的请求体。
///
/// 参数：
/// - `stream`：已连上的客户端连接，用来在缓冲数据不够时继续读。
/// - `initial`：读请求头时顺带读进来的、头后面的字节（可能已有整块数据）。
///
/// 返回值：解码后的完整请求体。超过 20MB 上限或中途断流时返回错误。
///
/// 设计意图：分块编码的格式是「长度行（十六进制，可带扩展）+ 数据 +
/// CRLF」反复出现，最后以一个 0 长度块收尾。解码时维护一个可增长的
/// 缓冲区和消费位置，数据不够就从连接继续读；结尾块后面的尾随头不
/// 需要消费，因为本桥接回完响应就关连接。
fn read_chunked_body(stream: &mut TcpStream, mut buf: Vec<u8>) -> std::io::Result<Vec<u8>> {
    const MAX_BODY: usize = 20 * 1024 * 1024;
    let mut body: Vec<u8> = Vec::new();
    let mut pos = 0usize;
    let mut tmp = [0u8; 8192];
    loop {
        // 找长度行的结尾，没有就继续读。
        let line_end = loop {
            if let Some(rel) = buf[pos..].windows(2).position(|w| w == b"\r\n") {
                break pos + rel;
            }
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "分块请求体中途结束",
                ));
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.len() > MAX_BODY + 2 * 1024 * 1024 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "请求体过大",
                ));
            }
        };
        let size_text = String::from_utf8_lossy(&buf[pos..line_end]).to_string();
        let size_str = size_text.trim().split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "分块大小读不了")
        })?;
        pos = line_end + 2;
        if size == 0 {
            break;
        }
        if body.len() + size > MAX_BODY {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "请求体过大",
            ));
        }
        while buf.len() < pos + size {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "分块请求体中途结束",
                ));
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        body.extend_from_slice(&buf[pos..pos + size]);
        pos += size;
        // 跳过数据后面的 CRLF（缓冲不够就再读一点；读不到就当结束）。
        while buf.len() < pos + 2 {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        if buf[pos..].starts_with(b"\r\n") {
            pos += 2;
        } else if buf.get(pos) == Some(&b'\n') {
            pos += 1;
        }
    }
    Ok(body)
}

fn find_sep(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn write_json(stream: &mut TcpStream, status: u16, body: &Value) -> std::io::Result<()> {
    let text = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    write_raw(stream, status, "application/json", text.as_bytes())
}

fn write_raw(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = reason_phrase(status);
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}

fn write_sse_headers(stream: &mut TcpStream) -> std::io::Result<()> {
    stream.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
    )?;
    stream.flush()
}

fn pipe_chunked(stream: &mut TcpStream, mut reader: impl Read) -> std::io::Result<()> {
    write_sse_headers(stream)?;
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        write_chunk(stream, &buf[..n])?;
    }
    write_chunk(stream, b"")
}

fn write_chunk(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    if data.is_empty() {
        stream.write_all(b"0\r\n\r\n")?;
    } else {
        write!(stream, "{:X}\r\n", data.len())?;
        stream.write_all(data)?;
        stream.write_all(b"\r\n")?;
    }
    stream.flush()
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

/// 从 Anthropic 请求体里读出用户设的思考档位原始值。
///
/// 参数：`src` 是翻译前的 Anthropic Messages 请求体。
/// 返回值：档位字符串（如 `low` / `high` / `none`），读不到时返回 `None`。
///
/// 取值顺序：先看 `output_config.effort`（Claude Code 2.1.x 把用户档位
/// 放这里，例如 `--effort low` 或 `/effort` 菜单选的结果，原样发成
/// `{"effort": "low"}`）；没有时看 `thinking` 字段：`disabled` 记为 `none`，
/// `enabled` 带 `budget_tokens` 时按预算分档（≤512 给 `minimal`、
/// ≤2048 给 `low`、≤8192 给 `medium`、≤32768 给 `high`、再高给 `xhigh`，
/// 这是粗分档，只对没有 output_config 的老客户端有意义）；`adaptive`
/// 本身不携带档位，没有 output_config 时返回 `None`（由上游默认）。
fn request_effort(src: &Value) -> Option<String> {
    if let Some(effort) = src
        .pointer("/output_config/effort")
        .and_then(|v| v.as_str())
    {
        let effort = effort.trim().to_ascii_lowercase();
        if !effort.is_empty() {
            return Some(effort);
        }
    }
    let thinking = src.get("thinking")?;
    match thinking.get("type").and_then(|v| v.as_str()) {
        Some("disabled") => Some("none".to_string()),
        Some("enabled") => {
            let budget = thinking
                .get("budget_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let effort = match budget {
                0..=512 => "minimal",
                513..=2048 => "low",
                2049..=8192 => "medium",
                8193..=32768 => "high",
                _ => "xhigh",
            };
            Some(effort.to_string())
        }
        _ => None,
    }
}

/// 把档位原始值翻成 OpenAI Responses 的 `reasoning` 参数。
///
/// 参数：`src` 是翻译前的 Anthropic 请求体。
/// 返回值：`{"effort": ..., "summary": "auto"}` 形式的 JSON；没有可用的
/// 档位（未设、或值不在标准档位里如 `auto` / `ultracode`）时返回 `None`
/// 表示不带该字段、由上游使用自己的默认档位。
///
/// 设计意图：Responses 方向的档位枚举是实测过的标准值
/// （`none` / `minimal` / `low` / `medium` / `high` / `xhigh` / `max`，
/// 传表外的值如 `off` 会被上游以 400 拒绝，所以表外一律不传）；
/// `summary: "auto"` 让严格按标准的上游也愿意发推理摘要增量，
/// 没有它部分上游只给正文不给思考过程。
fn responses_reasoning(src: &Value) -> Option<Value> {
    let effort = request_effort(src)?;
    let mapped = match effort.as_str() {
        "none" | "off" | "disabled" => "none",
        "minimal" => "minimal",
        "low" => "low",
        "medium" => "medium",
        "high" => "high",
        "xhigh" => "xhigh",
        "max" => "max",
        _ => return None,
    };
    if mapped == "none" {
        Some(json!({"effort": mapped}))
    } else {
        Some(json!({"effort": mapped, "summary": "auto"}))
    }
}

/// 把档位原始值翻成 OpenAI Chat 的 `reasoning_effort` 参数值。
///
/// 参数：`src` 是翻译前的 Anthropic 请求体。
/// 返回值：`low` / `medium` / `high` 之一；没有可用档位或用户关掉思考时
/// 返回 `None` 表示不带该字段。
///
/// 设计意图：Chat 方向的标准档位只有低/中/高三档，所以 `xhigh` / `max`
/// 压到 `high`、`minimal` 抬到 `low`。关思考时不传字段而不是传 `none`：
/// 老一些的上游不认 `none` 这个值，带了会整条请求被拒；不传则走上游
/// 默认行为，代价是这种上游关不掉思考，但至少请求能成功。
fn chat_reasoning_effort(src: &Value) -> Option<String> {
    let effort = request_effort(src)?;
    let mapped = match effort.as_str() {
        "minimal" | "low" => "low",
        "medium" => "medium",
        "high" | "xhigh" | "max" => "high",
        _ => return None,
    };
    Some(mapped.to_string())
}

/// Anthropic Messages 请求 → OpenAI Chat Completions 请求。
pub fn to_chat_body(src: &Value) -> Value {
    let mut messages = Vec::new();
    if let Some(system) = src.get("system") {
        let text = flatten_text(system);
        if !text.is_empty() {
            messages.push(json!({"role":"system","content":text}));
        }
    }
    if let Some(arr) = src.get("messages").and_then(|v| v.as_array()) {
        for msg in arr {
            push_chat_message(&mut messages, msg);
        }
    }
    let mut out = Map::new();
    if let Some(model) = src.get("model") {
        out.insert("model".into(), model.clone());
    }
    out.insert("messages".into(), Value::Array(messages));
    if let Some(max) = src.get("max_tokens") {
        out.insert("max_tokens".into(), max.clone());
    }
    for key in ["temperature", "top_p", "stream"] {
        if let Some(v) = src.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(stop) = src.get("stop_sequences") {
        out.insert("stop".into(), stop.clone());
    }
    if let Some(tools) = src.get("tools").and_then(|v| v.as_array()) {
        let converted: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.get("name").cloned().unwrap_or(Value::String(String::new())),
                        "description": t.get("description").cloned().unwrap_or(Value::String(String::new())),
                        "parameters": t.get("input_schema").cloned().unwrap_or(json!({"type":"object","properties":{}}))
                    }
                })
            })
            .collect();
        out.insert("tools".into(), Value::Array(converted));
    }
    if let Some(choice) = src.get("tool_choice") {
        out.insert("tool_choice".into(), chat_tool_choice(choice));
    }
    if let Some(effort) = chat_reasoning_effort(src) {
        out.insert("reasoning_effort".into(), Value::String(effort));
    }
    Value::Object(out)
}

/// 把 Anthropic 的 `image` 块翻成 Chat 形式的 `image_url` 段。
///
/// 参数：`block` 是内容数组里 `type == "image"` 的一项。
/// 返回值：翻好的段；来源不是 base64 内嵌或 url 直链（读不到数据）时返回 `None`。
///
/// 设计意图：Anthropic 图片块是 `{source: {type: "base64", media_type, data}}`，
/// Chat 形式只认 `{"type": "image_url", "image_url": {"url": ...}}`，
/// base64 数据要拼成 `data:` URI。此前图片块在翻译时被直接跳过：
/// 纯图片的一条用户消息甚至会整条消失（既没有文本也没有图片）。
fn chat_image_part(block: &Value) -> Option<Value> {
    let source = block.get("source")?;
    let url = match source.get("type").and_then(|v| v.as_str()) {
        Some("base64") => {
            let media = source
                .get("media_type")
                .and_then(|v| v.as_str())
                .unwrap_or("image/png");
            let data = source.get("data").and_then(|v| v.as_str())?;
            format!("data:{media};base64,{data}")
        }
        Some("url") => source.get("url").and_then(|v| v.as_str())?.to_string(),
        _ => return None,
    };
    Some(json!({"type": "image_url", "image_url": {"url": url}}))
}

/// 把攒下的用户内容段发成一条 user 消息并发射后清空。
///
/// 参数：`out` 是正在组装的 Chat 消息列表，`parts` 是按顺序攒下的
/// 文本段与图片段。
/// 只有一段纯文本时发字符串内容（与原有行为一致、上游都认）；
/// 其余情况（多段、含图片）发 parts 数组。
fn push_user_parts(out: &mut Vec<Value>, parts: &mut Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    if parts.len() == 1 && parts[0].get("type").and_then(|v| v.as_str()) == Some("text") {
        let text = parts[0]
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        parts.clear();
        out.push(json!({"role": "user", "content": text}));
        return;
    }
    out.push(json!({
        "role": "user",
        "content": Value::Array(std::mem::take(parts))
    }));
}

fn push_chat_message(out: &mut Vec<Value>, msg: &Value) {
    let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("user");
    let content = msg.get("content").cloned().unwrap_or(Value::Null);
    if role == "assistant" {
        let text = flatten_text(&content);
        let mut calls = Vec::new();
        if let Some(blocks) = content.as_array() {
            for block in blocks {
                if block.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                    let args = block.get("input").cloned().unwrap_or(json!({}));
                    calls.push(json!({
                        "id": block.get("id").cloned().unwrap_or(Value::String(String::new())),
                        "type": "function",
                        "function": {
                            "name": block.get("name").cloned().unwrap_or(Value::String(String::new())),
                            "arguments": serde_json::to_string(&args).unwrap_or_else(|_| "{}".into())
                        }
                    }));
                }
            }
        }
        let mut assistant = Map::new();
        assistant.insert("role".into(), json!("assistant"));
        if !text.is_empty() {
            assistant.insert("content".into(), Value::String(text));
        } else if calls.is_empty() {
            assistant.insert("content".into(), Value::String(String::new()));
        }
        if !calls.is_empty() {
            assistant.insert("tool_calls".into(), Value::Array(calls));
        }
        out.push(Value::Object(assistant));
        return;
    }
    if let Some(blocks) = content.as_array() {
        let mut user_parts: Vec<Value> = Vec::new();
        for block in blocks {
            let ty = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if ty == "tool_result" {
                // 先把前面攒的用户内容发出去，tool 消息排在它后面，
                // 不调换同一条 Anthropic 消息里内容块的先后顺序。
                push_user_parts(out, &mut user_parts);
                let result_content = block.get("content").unwrap_or(&Value::Null);
                out.push(json!({
                    "role": "tool",
                    "tool_call_id": block.get("tool_use_id").cloned().unwrap_or(Value::String(String::new())),
                    "content": flatten_text(result_content)
                }));
                // 工具结果里可能带图片（如截图工具）：文本归 tool 消息，
                // 图片单独发成紧跟其后的一条 user 消息，模型才看得到。
                if let Some(inner) = result_content.as_array() {
                    let images: Vec<Value> = inner
                        .iter()
                        .filter(|b| b.get("type").and_then(|v| v.as_str()) == Some("image"))
                        .filter_map(chat_image_part)
                        .collect();
                    if !images.is_empty() {
                        out.push(json!({"role": "user", "content": Value::Array(images)}));
                    }
                }
            } else if ty == "text" {
                if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                    user_parts.push(json!({"type": "text", "text": t}));
                }
            } else if ty == "image" {
                if let Some(part) = chat_image_part(block) {
                    user_parts.push(part);
                }
            }
        }
        push_user_parts(out, &mut user_parts);
        if blocks.is_empty() {
            out.push(json!({"role":"user","content":""}));
        }
        return;
    }
    out.push(json!({"role":"user","content":flatten_text(&content)}));
}

fn chat_tool_choice(choice: &Value) -> Value {
    match choice.get("type").and_then(|v| v.as_str()) {
        Some("any") => json!("required"),
        Some("tool") => json!({
            "type": "function",
            "function": {"name": choice.get("name").and_then(|v| v.as_str()).unwrap_or("")}
        }),
        Some("none") => json!("none"),
        _ => json!("auto"),
    }
}

/// 把工具调用参数规整成 JSON 字符串。
///
/// 参数：`value` 是上游给的 arguments 值，大多数上游发字符串，
/// 个别发已解析的对象。
/// 返回值：字符串原样返回；对象/数组序列化成字符串；空值给 `"{}"`。
/// 设计意图：下游（Anthropic 侧组装 tool_use 的 input、或再次转回
/// 工具调用时）都按字符串处理，对象形状直接 `.as_str()` 取值会整段丢失。
fn function_call_arguments(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "{}".to_string(),
        other => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string()),
    }
}

fn flatten_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// OpenAI Chat 完整回复 → Anthropic Messages 回复。
pub fn chat_response_to_anthropic(src: &Value, fallback_model: &str) -> Value {
    let choice = src
        .pointer("/choices/0")
        .cloned()
        .unwrap_or(Value::Null);
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let mut blocks = Vec::new();
    // Chat 格式没有标准的思考字段，DeepSeek 系上游用 `reasoning_content`
    // 携带推理文本。有值时先放一个 thinking 块，Claude Code 才有思考过程
    // 可显示（并用 Ctrl+O 展开看），否则推理全程界面一片空白。
    if let Some(thinking) = message.get("reasoning_content").and_then(|v| v.as_str()) {
        if !thinking.is_empty() {
            blocks.push(json!({
                "type": "thinking",
                "thinking": thinking,
                "signature": ""
            }));
        }
    }
    // content 既可能是纯字符串，也可能是 parts 数组（少数上游按段返回），
    // 两种都用 flatten_text 拼出文本；只认字符串会把数组形态的整段回复丢掉。
    let text = flatten_text(message.get("content").unwrap_or(&Value::Null));
    if !text.is_empty() {
        blocks.push(json!({"type":"text","text":text}));
    }
    if let Some(calls) = message.get("tool_calls").and_then(|v| v.as_array()) {
        for call in calls {
            let args_value = call
                .pointer("/function/arguments")
                .cloned()
                .unwrap_or(json!("{}"));
            let args = function_call_arguments(&args_value);
            let input = serde_json::from_str::<Value>(&args)
                .unwrap_or_else(|_| json!({"raw": args.clone()}));
            blocks.push(json!({
                "type": "tool_use",
                "id": call.get("id").cloned().unwrap_or(json!("call")),
                "name": call.pointer("/function/name").cloned().unwrap_or(json!("")),
                "input": input
            }));
        }
    }
    let finish = choice
        .get("finish_reason")
        .and_then(|v| v.as_str())
        .unwrap_or("stop");
    anthropic_message(
        src.get("id").and_then(|v| v.as_str()).unwrap_or("msg_bridge"),
        src.get("model")
            .and_then(|v| v.as_str())
            .unwrap_or(fallback_model),
        blocks,
        stop_reason(finish),
        src.pointer("/usage/prompt_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        src.pointer("/usage/completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
    )
}

fn anthropic_message(
    id: &str,
    model: &str,
    blocks: Vec<Value>,
    stop_reason: &str,
    input_tokens: u64,
    output_tokens: u64,
) -> Value {
    json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": blocks,
        "stop_reason": stop_reason,
        "stop_sequence": null,
        "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens}
    })
}

fn stop_reason(finish: &str) -> &'static str {
    match finish {
        "length" => "max_tokens",
        "tool_calls" => "tool_use",
        _ => "end_turn",
    }
}

/// Anthropic 的 `tool_choice` → Responses 的 `tool_choice`。
///
/// 参数：`choice` 是 Anthropic 请求体里的 `tool_choice` 对象
/// （`auto` / `any` / `none` / 指定工具名四种）。
/// 返回值：Responses 形式的工具选择：字符串允许自动或强制，
/// 指定工具时是扁平的 `{"type": "function", "name": ...}`。
///
/// 设计意图：Chat 形式（`{"type": "function", "function": {"name"}}`）
/// 与 Responses 形式不同套，直接复用 Chat 的转换会让上游解析失败或
/// 当成未知值忽略，强制调用工具的约束就静默失效了。与
/// [`chat_tool_choice`] 是同一张映射表，只是出口形状不同。
fn responses_tool_choice(choice: &Value) -> Value {
    match choice.get("type").and_then(|v| v.as_str()) {
        Some("any") => json!("required"),
        Some("tool") => json!({
            "type": "function",
            "name": choice.get("name").and_then(|v| v.as_str()).unwrap_or("")
        }),
        Some("none") => json!("none"),
        _ => json!("auto"),
    }
}

/// 把 Chat 形式的消息内容（字符串或 parts 数组）换成 Responses 的内容形式。
///
/// 参数：`content` 是 [`push_chat_message`] 产出的 Chat 消息 content。
/// 返回值：纯文本时原样返回字符串（Responses 接受字符串简写）；
/// parts 数组时逐段翻译：`text` → `input_text`、`image_url` → `input_image`。
///
/// 设计意图：图片块在 Chat 形式里是 `image_url` 段、Responses 形式里是
/// `input_image` 段，形状对不上就直传的话上游会把图片当未知段忽略，
/// 用户发给模型看的图片就这么悄悄丢了。
fn responses_content_parts(content: &Value) -> Value {
    let Some(parts) = content.as_array() else {
        return content.clone();
    };
    let converted: Vec<Value> = parts
        .iter()
        .filter_map(|part| match part.get("type").and_then(|v| v.as_str()) {
            Some("text") => Some(json!({
                "type": "input_text",
                "text": part.get("text").cloned().unwrap_or(Value::String(String::new()))
            })),
            Some("image_url") => Some(json!({
                "type": "input_image",
                "image_url": part
                    .pointer("/image_url/url")
                    .cloned()
                    .unwrap_or(Value::String(String::new()))
            })),
            _ => None,
        })
        .collect();
    Value::Array(converted)
}

/// Anthropic Messages 请求 → OpenAI Responses 请求。
pub fn to_responses_body(src: &Value) -> Value {
    let chat = to_chat_body(src);
    let mut input = Vec::new();
    let mut instructions = None;
    if let Some(msgs) = chat.get("messages").and_then(|v| v.as_array()) {
        for msg in msgs {
            let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("user");
            if role == "system" {
                instructions = msg.get("content").cloned();
                continue;
            }
            if role == "tool" {
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": msg.get("tool_call_id").cloned().unwrap_or(json!("")),
                    "output": msg.get("content").cloned().unwrap_or(json!(""))
                }));
                continue;
            }
            if let Some(calls) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                if let Some(text) = msg.get("content").and_then(|v| v.as_str()) {
                    if !text.is_empty() {
                        input.push(json!({"role":"assistant","content":text}));
                    }
                }
                for call in calls {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": call.get("id").cloned().unwrap_or(json!("")),
                        "name": call.pointer("/function/name").cloned().unwrap_or(json!("")),
                        "arguments": call.pointer("/function/arguments").cloned().unwrap_or(json!("{}"))
                    }));
                }
                continue;
            }
            input.push(json!({
                "role": role,
                "content": responses_content_parts(msg.get("content").unwrap_or(&Value::Null))
            }));
        }
    }
    let mut out = Map::new();
    if let Some(model) = src.get("model") {
        out.insert("model".into(), model.clone());
    }
    out.insert("input".into(), Value::Array(input));
    if let Some(ins) = instructions {
        out.insert("instructions".into(), ins);
    }
    if let Some(max) = src.get("max_tokens") {
        out.insert("max_output_tokens".into(), max.clone());
    }
    if let Some(stream) = src.get("stream") {
        out.insert("stream".into(), stream.clone());
    }
    // 温度类参数与 Chat 方向一致也要带：只在 Chat 方向保留的话，
    // Responses 上游会用自己的默认温度，采样行为与用户设置脱节。
    for key in ["temperature", "top_p"] {
        if let Some(v) = src.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(reasoning) = responses_reasoning(src) {
        out.insert("reasoning".into(), reasoning);
    }
    if let Some(choice) = src.get("tool_choice") {
        out.insert("tool_choice".into(), responses_tool_choice(choice));
    }
    if let Some(tools) = chat.get("tools").and_then(|v| v.as_array()) {
        let converted: Vec<Value> = tools
            .iter()
            .filter_map(|t| t.get("function").cloned())
            .map(|f| {
                json!({
                    "type": "function",
                    "name": f.get("name").cloned().unwrap_or(json!("")),
                    "description": f.get("description").cloned().unwrap_or(json!("")),
                    "parameters": f.get("parameters").cloned().unwrap_or(json!({"type":"object"}))
                })
            })
            .collect();
        out.insert("tools".into(), Value::Array(converted));
    }
    Value::Object(out)
}

/// 取一个 Responses `reasoning` 输出项里的全部思考文本。
///
/// 参数：`item` 是 `output[]` 里 `type == "reasoning"` 的一项。
/// 返回值：摘要段文本（`summary[].text`）与推理段文本（`content[].text`）
/// 按出现顺序拼在一起；两处都没有时为空串。
///
/// 设计意图：上游把推理放在独立的 reasoning 项里（流式时是
/// `reasoning_summary_text.delta` 增量）。一次性返回时要在正文块之前
/// 还原成 Anthropic thinking 块，Claude Code 才能显示思考过程；
/// 丢掉它的话，界面在模型思考期间完全没有输出，看起来像卡死。
fn reasoning_text_from_item(item: &Value) -> String {
    let mut text = String::new();
    for key in ["summary", "content"] {
        if let Some(parts) = item.get(key).and_then(|v| v.as_array()) {
            for part in parts {
                if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                    text.push_str(t);
                }
            }
        }
    }
    text
}

pub fn responses_response_to_anthropic(src: &Value, fallback_model: &str) -> Value {
    let mut blocks = Vec::new();
    let mut text = String::new();
    if let Some(items) = src.get("output").and_then(|v| v.as_array()) {
        for item in items {
            let ty = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if ty == "reasoning" {
                // 思考项排在正文前面，按上游顺序先放 thinking 块。
                // signature 上游没有传（encrypted_content 为空），填空串：
                // 本地显示不需要它，下一轮历史里的 thinking 块在转回
                // 上游时也会被忽略，不会把空签名发给上游校验。
                let thinking = reasoning_text_from_item(item);
                if !thinking.is_empty() {
                    blocks.push(json!({
                        "type": "thinking",
                        "thinking": thinking,
                        "signature": ""
                    }));
                }
            } else if ty == "message" {
                if let Some(parts) = item.get("content").and_then(|v| v.as_array()) {
                    for part in parts {
                        if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                            text.push_str(t);
                        }
                    }
                }
                if !text.is_empty() {
                    blocks.push(json!({"type":"text","text":text.clone()}));
                }
            } else if ty == "function_call" {
                let args_value = item.get("arguments").cloned().unwrap_or(json!("{}"));
                let args = function_call_arguments(&args_value);
                let input = serde_json::from_str::<Value>(&args)
                .unwrap_or_else(|_| json!({"raw": args.clone()}));
                blocks.push(json!({
                    "type": "tool_use",
                    "id": item.get("call_id").cloned().unwrap_or(json!("call")),
                    "name": item.get("name").cloned().unwrap_or(json!("")),
                    "input": input
                }));
            }
        }
    }
    if text.is_empty() {
        // 上游没给 message 项、只给了顶层 output_text 时，补一个正文块；
        // 位置排在开头的 thinking 块之后、其它块之前。
        if let Some(t) = src.get("output_text").and_then(|v| v.as_str()) {
            if !t.is_empty() {
                let pos = blocks
                    .iter()
                    .take_while(|b| b.get("type").and_then(|v| v.as_str()) == Some("thinking"))
                    .count();
                blocks.insert(pos, json!({"type":"text","text":t}));
            }
        }
    }
    // 上游因输出上限截断时（status=incomplete）如实报 max_tokens，
    // 不报 end_turn：客户端靠这个判断要不要续写，报错了会误以为已答完。
    let stop = if blocks.iter().any(|b| b.get("type").and_then(|v| v.as_str()) == Some("tool_use"))
    {
        "tool_use"
    } else if src.get("status").and_then(|v| v.as_str()) == Some("incomplete") {
        "max_tokens"
    } else {
        "end_turn"
    };
    anthropic_message(
        src.get("id").and_then(|v| v.as_str()).unwrap_or("msg_bridge"),
        src.get("model")
            .and_then(|v| v.as_str())
            .unwrap_or(fallback_model),
        blocks,
        stop,
        src.pointer("/usage/input_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        src.pointer("/usage/output_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
    )
}

struct ToolBuf {
    id: String,
    name: String,
    args: String,
}

struct AnthropicStream {
    model: String,
    started: bool,
    text_open: bool,
    /// 正文块的序号。思考块出现后正文不再是 0 号块，写死 0 会让
    /// Claude Code 把思考增量和正文增量对到同一个块上。
    text_index: u32,
    /// 当前有没有开着的思考块（thinking），以及它的序号。
    thinking_open: bool,
    thinking_index: u32,
    /// 下一个可用的块序号，分配时先占号再递增。
    index: u32,
    tools: BTreeMap<u64, ToolBuf>,
    closed: bool,
    /// Chat 流式里已收到、但还没收尾的原因。Chat 上游在 finish_reason
    /// 之后还会多发一个只带 usage 的块，此时先收尾会把用量定格在 0，
    /// 所以等 `[DONE]` 再按这个原因收尾（见 push_chat）。
    pending_stop: Option<&'static str>,
    input_tokens: u64,
    output_tokens: u64,
}

impl AnthropicStream {
    fn new(model: &str) -> Self {
        Self {
            model: model.to_string(),
            started: false,
            text_open: false,
            text_index: 0,
            thinking_open: false,
            thinking_index: 0,
            index: 0,
            tools: BTreeMap::new(),
            closed: false,
            pending_stop: None,
            input_tokens: 0,
            output_tokens: 0,
        }
    }

    fn push_chat(&mut self, data: &str) -> String {
        if data == "[DONE]" {
            return self.finish();
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return String::new();
        };
        if let Some(n) = v.pointer("/usage/prompt_tokens").and_then(|x| x.as_u64()) {
            self.input_tokens = n;
        }
        if let Some(n) = v
            .pointer("/usage/completion_tokens")
            .and_then(|x| x.as_u64())
        {
            self.output_tokens = n;
        }
        let Some(choice) = v.pointer("/choices/0") else {
            return String::new();
        };
        let mut out = String::new();
        if let Some(delta) = choice.get("delta") {
            // DeepSeek 系上游在流式增量里用 `reasoning_content` 携带思考文本，
            // 与普通 Responses 的 reasoning 事件是同一件事：先开思考块再发增量。
            if let Some(thinking) = delta.get("reasoning_content").and_then(|t| t.as_str()) {
                if !thinking.is_empty() {
                    out.push_str(&self.ensure_thinking());
                    out.push_str(&self.thinking_delta(thinking));
                }
            }
            if let Some(text) = delta.get("content").and_then(|t| t.as_str()) {
                if !text.is_empty() {
                    out.push_str(&self.ensure_text());
                    out.push_str(&sse(
                        "content_block_delta",
                        &json!({
                            "type":"content_block_delta",
                            "index": self.text_index,
                            "delta":{"type":"text_delta","text":text}
                        }),
                    ));
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(|c| c.as_array()) {
                for call in calls {
                    let idx = call.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
                    let buf = self.tools.entry(idx).or_insert_with(|| ToolBuf {
                        id: String::new(),
                        name: String::new(),
                        args: String::new(),
                    });
                    if let Some(id) = call.get("id").and_then(|v| v.as_str()) {
                        buf.id = id.to_string();
                    }
                    if let Some(name) = call.pointer("/function/name").and_then(|v| v.as_str()) {
                        buf.name.push_str(name);
                    }
                    if let Some(args) = call
                        .pointer("/function/arguments")
                        .and_then(|v| v.as_str())
                    {
                        buf.args.push_str(args);
                    }
                }
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(|v| v.as_str()) {
            // 先记下原因不收尾：Chat 流式在 finish_reason 后面还会跟一个
            // 只带 usage 的块，过早收尾会把回复的词元数定格在 0。
            // 等 [DONE]（或发送方自己收尾的 finish）时再关。
            self.pending_stop = Some(stop_reason(reason));
        }
        out
    }

    fn push_responses(&mut self, data: &str) -> String {
        if data == "[DONE]" {
            return self.finish();
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return String::new();
        };
        let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if ty == "response.output_text.delta" {
            let text = v.get("delta").and_then(|t| t.as_str()).unwrap_or("");
            if text.is_empty() {
                return String::new();
            }
            let mut out = self.ensure_text();
            out.push_str(&sse(
                "content_block_delta",
                &json!({
                    "type":"content_block_delta",
                    "index": self.text_index,
                    "delta":{"type":"text_delta","text":text}
                }),
            ));
            return out;
        }
        if ty == "response.reasoning_summary_text.delta" || ty == "response.reasoning_text.delta" {
            // 思考增量：先开 thinking 块，再把这段思考文字发过去。
            // 思考期间正文一个字都没有，只有把思考实时传回，Claude Code
            // 界面才不会长时间空白、看起来像卡死。
            let text = v.get("delta").and_then(|t| t.as_str()).unwrap_or("");
            if text.is_empty() {
                return String::new();
            }
            let mut out = self.ensure_thinking();
            out.push_str(&self.thinking_delta(text));
            return out;
        }
        if ty == "response.output_item.added" {
            // reasoning 项开始出现就把思考块开出来，不等第一个增量。
            if v.pointer("/item/type").and_then(|t| t.as_str()) == Some("reasoning") {
                return self.ensure_thinking();
            }
            return String::new();
        }
        if ty == "response.output_item.done" {
            let item = v.pointer("/item").unwrap_or(&Value::Null);
            match item.get("type").and_then(|t| t.as_str()) {
                Some("reasoning") => {
                    if self.thinking_open {
                        return self.close_thinking();
                    }
                    // 全程没有增量、只在完成项里带了摘要文本的上游：整段补发成一个思考块。
                    let text = reasoning_text_from_item(item);
                    if !text.is_empty() {
                        let mut out = self.ensure_thinking();
                        out.push_str(&self.thinking_delta(&text));
                        out.push_str(&self.close_thinking());
                        return out;
                    }
                }
                Some("function_call") => {
                    // 先登记工具调用，completed 没到（中途截断）时也不丢这次调用。
                    let args_value = item.get("arguments").cloned().unwrap_or(json!("{}"));
                    let args = function_call_arguments(&args_value);
                    let call_id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("call");
                    let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    self.add_stream_tool(call_id, name, &args);
                }
                _ => {}
            }
            return String::new();
        }
        if ty == "response.completed" || ty == "response.incomplete" {
            if let Some(resp) = v.get("response") {
                if let Some(n) = resp.pointer("/usage/input_tokens").and_then(|x| x.as_u64()) {
                    self.input_tokens = n;
                }
                if let Some(n) = resp.pointer("/usage/output_tokens").and_then(|x| x.as_u64()) {
                    self.output_tokens = n;
                }
                if let Some(items) = resp.get("output").and_then(|o| o.as_array()) {
                    for item in items {
                        if item.get("type").and_then(|t| t.as_str()) == Some("function_call") {
                            // done 事件已登记过的按 call_id 跳过，避免同一调用出现两次。
                            let args_value =
                                item.get("arguments").cloned().unwrap_or(json!("{}"));
                            let args = function_call_arguments(&args_value);
                            let call_id = item
                                .get("call_id")
                                .or_else(|| item.get("id"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("call");
                            let name =
                                item.get("name").and_then(|v| v.as_str()).unwrap_or("");
                            self.add_stream_tool(call_id, name, &args);
                        }
                    }
                }
            }
            // incomplete 且没有工具调用多半是被输出上限截断，如实报 max_tokens。
            let reason = if !self.tools.is_empty() {
                "tool_use"
            } else if ty == "response.incomplete" {
                "max_tokens"
            } else {
                "end_turn"
            };
            return self.close(reason);
        }
        String::new()
    }

    fn finish(&mut self) -> String {
        if self.closed {
            return String::new();
        }
        let reason = self.pending_stop.unwrap_or_else(|| {
            if self.tools.is_empty() {
                "end_turn"
            } else {
                "tool_use"
            }
        });
        self.pending_stop = None;
        self.close(reason)
    }

    /// 把一次 Responses 的 function_call 项登记进待发工具列表（按 call_id 去重）。
    ///
    /// 参数：
    /// - `call_id`：上游的工具调用 ID；同一调用在 output_item.done 与
    ///   completed 里会各出现一次，靠它认出同一次调用不重复登记。
    /// - `name`：工具名。
    /// - `args`：已规整好的参数 JSON 字符串（见 [`function_call_arguments`]）。
    ///
    /// 设计意图：工具只从 completed 的完整输出里取的话，上游中途
    /// 截断（没等到 completed）时整次工具调用会丢。从 done 事件先登记，
    /// completed 到达时按 call_id 跳过已登记的，两边都全时不重复。
    fn add_stream_tool(&mut self, call_id: &str, name: &str, args: &str) {
        if !call_id.is_empty()
            && self.tools.values().any(|t| t.id == call_id)
        {
            return;
        }
        let idx = self.tools.len() as u64;
        self.tools.insert(
            idx,
            ToolBuf {
                id: call_id.to_string(),
                name: name.to_string(),
                args: args.to_string(),
            },
        );
    }

    /// 确保思考块（Anthropic `thinking` 内容块）已经打开：没开消息先开消息，
    /// 没开思考块就占一个序号并发块开始事件。
    ///
    /// 参数：无（用 `self` 的模型名与序号计数器）。
    /// 返回值：需要发出的 SSE 片段；已开着时为空串。
    /// 设计意图：上游推理开始时就开块，后续每段思考增量都归到这块，
    /// Claude Code 据此在界面上显示正在思考，而不是长时间无任何输出。
    /// `signature` 上游没有给（`encrypted_content` 为空），填空串仅供显示；
    /// 下一轮历史里的 thinking 块转回上游时被直接忽略，不影响请求。
    fn ensure_thinking(&mut self) -> String {
        let mut out = String::new();
        if !self.started {
            out.push_str(&self.message_start());
        }
        if !self.thinking_open {
            self.thinking_index = self.index;
            self.index += 1;
            out.push_str(&sse(
                "content_block_start",
                &json!({
                    "type":"content_block_start",
                    "index": self.thinking_index,
                    "content_block":{"type":"thinking","thinking":"","signature":""}
                }),
            ));
            self.thinking_open = true;
        }
        out
    }

    /// 把一段思考文字发成 thinking 增量事件。
    ///
    /// 参数：`text` 是上游这一段的推理文本。
    /// 返回值：一条 `content_block_delta`（`thinking_delta`）SSE 片段。
    /// 调用前必须已由 [`Self::ensure_thinking`] 打开思考块。
    fn thinking_delta(&self, text: &str) -> String {
        sse(
            "content_block_delta",
            &json!({
                "type":"content_block_delta",
                "index": self.thinking_index,
                "delta":{"type":"thinking_delta","thinking": text}
            }),
        )
    }

    /// 关闭当前打开的思考块。
    ///
    /// 返回值：块结束事件的 SSE 片段；没有开着的思考块时为空串。
    /// 上游 reasoning 项完成时、正文开始前、整条流收尾时都要先关它，
    /// Anthropic 格式要求同一时刻只有一个打开的内容块。
    fn close_thinking(&mut self) -> String {
        if !self.thinking_open {
            return String::new();
        }
        self.thinking_open = false;
        sse(
            "content_block_stop",
            &json!({"type":"content_block_stop","index": self.thinking_index}),
        )
    }

    /// 确保正文块已经打开：没开消息先开消息，思考块还开着先关掉它，
    /// 再占一个序号并发正文块开始事件。
    ///
    /// 返回值：需要发出的 SSE 片段；正文块已开着时（思考已关）为空串。
    fn ensure_text(&mut self) -> String {
        let mut out = String::new();
        if !self.started {
            out.push_str(&self.message_start());
        }
        out.push_str(&self.close_thinking());
        if !self.text_open {
            self.text_index = self.index;
            self.index += 1;
            out.push_str(&sse(
                "content_block_start",
                &json!({
                    "type":"content_block_start",
                    "index": self.text_index,
                    "content_block":{"type":"text","text":""}
                }),
            ));
            self.text_open = true;
        }
        out
    }

    fn message_start(&mut self) -> String {
        self.started = true;
        sse(
            "message_start",
            &json!({
                "type":"message_start",
                "message":{
                    "id":"msg_bridge",
                    "type":"message",
                    "role":"assistant",
                    "content":[],
                    "model": self.model,
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage":{"input_tokens": self.input_tokens, "output_tokens": 0}
                }
            }),
        )
    }

    fn close(&mut self, stop: &str) -> String {
        if self.closed {
            return String::new();
        }
        let mut out = String::new();
        if !self.started {
            out.push_str(&self.message_start());
        }
        // 收尾前先把可能还开着的思考块关掉，再关正文块。
        out.push_str(&self.close_thinking());
        if self.text_open {
            out.push_str(&sse(
                "content_block_stop",
                &json!({"type":"content_block_stop","index": self.text_index}),
            ));
            self.text_open = false;
        }
        let tools: Vec<ToolBuf> = std::mem::take(&mut self.tools).into_values().collect();
        for tool in tools {
            let idx = self.index;
            self.index += 1;
            out.push_str(&sse(
                "content_block_start",
                &json!({
                    "type":"content_block_start",
                    "index": idx,
                    "content_block":{
                        "type":"tool_use",
                        "id": tool.id,
                        "name": tool.name,
                        "input": {}
                    }
                }),
            ));
            out.push_str(&sse(
                "content_block_delta",
                &json!({
                    "type":"content_block_delta",
                    "index": idx,
                    "delta":{"type":"input_json_delta","partial_json": tool.args}
                }),
            ));
            out.push_str(&sse(
                "content_block_stop",
                &json!({"type":"content_block_stop","index": idx}),
            ));
        }
        out.push_str(&sse(
            "message_delta",
            &json!({
                "type":"message_delta",
                "delta":{"stop_reason": stop, "stop_sequence": null},
                "usage":{"output_tokens": self.output_tokens}
            }),
        ));
        out.push_str(&sse(
            "message_stop",
            &json!({"type":"message_stop"}),
        ));
        self.closed = true;
        out
    }
}

fn sse(event: &str, data: &Value) -> String {
    format!(
        "event: {event}\ndata: {}\n\n",
        serde_json::to_string(data).unwrap_or_else(|_| "{}".into())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_style_ids() {
        assert!(model_speaks_messages("claude-sonnet-5-5"));
        assert!(model_speaks_messages("claude-haiku-4-5-20251001"));
        assert!(!model_speaks_messages("deepseek/deepseek-v4.1-flash"));
        assert!(!model_speaks_messages("gpt-5.5"));
        assert!(!model_speaks_messages("deepseek/deepseek-v4-flash-fast"));
        assert!(model_speaks_messages("anthropic/claude-opus-5"));
    }

    /// Anthropic 协议永远直连，与模型名无关。
    ///
    /// 早期这里断言「Anthropic + 非 claude 模型 → 要转换」。那个推断是
    /// 错的：MiniMax 这类 Anthropic 兼容端点的模型名本来就不是 claude-，
    /// 直连 `/v1/messages` 完全正常。按模型名判断会把它们错误地翻成
    /// `/chat/completions`，直接 404。
    #[test]
    fn bridge_only_when_the_protocol_is_not_anthropic() {
        assert!(!needs_bridge(
            ProviderKind::Anthropic,
            &["claude-sonnet-5-5".into()]
        ));
        assert!(!needs_bridge(
            ProviderKind::Anthropic,
            &["deepseek/deepseek-v4.1-flash".into()]
        ));
        assert!(needs_bridge(ProviderKind::OpenaiChat, &[]));
        assert!(needs_bridge(ProviderKind::OpenaiResponses, &[]));
    }

    /// 档位别名要按母版映射换成真实模型名，否则别名原样发去上游，
    /// 上游会拿它当真实的 Claude 模型查套餐，报 MODEL_NOT_IN_PLAN。
    #[test]
    fn tier_aliases_translate_to_mapped_models() {
        let map = ClaudeModelMap {
            opus: Some("deepseek/deepseek-v4.1-flash".into()),
            sonnet: Some("xiaomi/mimo-v2.5".into()),
            haiku: Some("meta/muse-spark-1.3-contributor".into()),
            default_model: Some("deepseek/deepseek-v4.1-flash".into()),
        };
        assert_eq!(
            translate_model("claude-opus-5", &map),
            "deepseek/deepseek-v4.1-flash"
        );
        assert_eq!(translate_model("claude-sonnet-5", &map), "xiaomi/mimo-v2.5");
        assert_eq!(
            translate_model("claude-haiku-5-5", &map),
            "meta/muse-spark-1.3-contributor"
        );
        // 带厂商前缀的别名同样进对应档位。
        assert_eq!(
            translate_model("anthropic/claude-opus-5", &map),
            "deepseek/deepseek-v4.1-flash"
        );
        // 三档之外的 claude-* 回退到默认档。
        assert_eq!(
            translate_model("claude-fable-5", &map),
            "deepseek/deepseek-v4.1-flash"
        );
        // 非 claude- 的真实模型名原样放行。
        assert_eq!(
            translate_model("deepseek/deepseek-v4.1-flash", &map),
            "deepseek/deepseek-v4.1-flash"
        );
        // 空映射（旧桥接文件）时别名原样返回，保持旧行为。
        assert_eq!(
            translate_model("claude-opus-5", &ClaudeModelMap::default()),
            "claude-opus-5"
        );
    }

    /// 路由必须按翻译后的真实模型名决定，别名本身长着 claude- 的样子，
    /// 直接拿别名路由会误走 Messages 原样转发。
    #[test]
    fn route_uses_translated_model() {
        let map = ClaudeModelMap {
            opus: Some("deepseek/deepseek-v4.1-flash".into()),
            sonnet: None,
            haiku: None,
            default_model: Some("deepseek/deepseek-v4.1-flash".into()),
        };
        let translated = translate_model("claude-opus-5", &map);
        assert_eq!(route_for(&translated, "openai-responses"), Route::Responses);
        // 映射值本身就是真实 Claude 模型（网关托管原生模型）时仍走 Messages。
        let native_map = ClaudeModelMap {
            opus: Some("anthropic/claude-opus-5".into()),
            sonnet: None,
            haiku: None,
            default_model: None,
        };
        let native = translate_model("claude-opus-5", &native_map);
        assert_eq!(route_for(&native, "openai-responses"), Route::Messages);
    }

    /// 桥接文件要把映射带过去：转换层在独立进程里只能看这个文件。
    /// 映射全空时不写 model_map 键，与旧版形状一致。
    #[test]
    fn bridge_file_carries_model_map() {
        let map = ClaudeModelMap {
            opus: Some("deepseek/deepseek-v4.1-flash".into()),
            sonnet: None,
            haiku: None,
            default_model: Some("deepseek/deepseek-v4.1-flash".into()),
        };
        let text = bridge_file_content(
            "https://api.commandcode.ai/provider/v1",
            ProviderKind::OpenaiResponses,
            &map,
        );
        let parsed: BridgeFile = serde_json::from_str(&text).unwrap();
        assert_eq!(
            parsed.model_map.opus.as_deref(),
            Some("deepseek/deepseek-v4.1-flash")
        );
        assert_eq!(
            parsed.model_map.default_model.as_deref(),
            Some("deepseek/deepseek-v4.1-flash")
        );

        let empty = bridge_file_content(
            "https://api.example.com",
            ProviderKind::OpenaiChat,
            &ClaudeModelMap::default(),
        );
        assert!(!empty.contains("model_map"));
        let parsed_empty: BridgeFile = serde_json::from_str(&empty).unwrap();
        assert!(parsed_empty.model_map.is_empty());
    }

    #[test]
    fn command_base_does_not_double_v1() {
        assert_eq!(
            upstream_url("https://api.commandcode.ai/provider/v1", "messages"),
            "https://api.commandcode.ai/provider/v1/messages"
        );
        assert_eq!(
            upstream_url("https://api.commandcode.ai/provider/v1/", "chat/completions"),
            "https://api.commandcode.ai/provider/v1/chat/completions"
        );
        assert_eq!(
            upstream_url("https://api.example.com", "messages"),
            "https://api.example.com/v1/messages"
        );
    }

    #[test]
    fn chat_request_carries_system_and_tools() {
        let src = json!({
            "model": "deepseek/deepseek-v4.1-flash",
            "max_tokens": 32,
            "system": "be brief",
            "messages": [{"role":"user","content":"hi"}],
            "tools": [{
                "name": "echo",
                "description": "Echo",
                "input_schema": {"type":"object","properties":{"text":{"type":"string"}}}
            }]
        });
        let out = to_chat_body(&src);
        assert_eq!(out["messages"][0]["role"], "system");
        assert_eq!(out["messages"][0]["content"], "be brief");
        assert_eq!(out["messages"][1]["content"], "hi");
        assert_eq!(out["tools"][0]["function"]["name"], "echo");
        assert_eq!(out["max_tokens"], 32);
    }

    #[test]
    fn chat_response_becomes_anthropic_message() {
        let src = json!({
            "id": "chatcmpl_1",
            "model": "m",
            "choices": [{"finish_reason":"stop","message":{"role":"assistant","content":"pong"}}],
            "usage": {"prompt_tokens": 3, "completion_tokens": 1}
        });
        let out = chat_response_to_anthropic(&src, "m");
        assert_eq!(out["content"][0]["text"], "pong");
        assert_eq!(out["stop_reason"], "end_turn");
        assert_eq!(out["usage"]["input_tokens"], 3);
    }

    /// Responses 流式的推理增量要变成 thinking 块先发出去，正文再排在其后。
    /// 这是界面在模型思考期间不空白的关键：早期实现直接丢弃推理事件，
    /// Claude Code 要等正文出来才有任何输出。
    #[test]
    fn responses_stream_reasoning_becomes_thinking_block() {
        let mut s = AnthropicStream::new("m");
        let added = s.push_responses(
            r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","summary":[]}}"#,
        );
        assert!(added.contains("message_start"), "推理开始就应先开消息: {added}");
        assert!(added.contains("\"type\":\"thinking\""), "应开 thinking 块: {added}");
        assert!(added.contains("\"index\":0"), "思考块应占 0 号: {added}");

        let delta = s.push_responses(
            r#"{"type":"response.reasoning_summary_text.delta","delta":"We "}"#,
        );
        assert!(delta.contains("thinking_delta"), "思考增量应转成 thinking_delta: {delta}");
        assert!(delta.contains("We "), "思考文字应原样带出: {delta}");

        let done = s.push_responses(
            r#"{"type":"response.output_item.done","item":{"type":"reasoning","summary":[{"type":"summary_text","text":"We need"}]}}"#,
        );
        assert!(
            done.contains("content_block_stop") && done.contains("\"index\":0"),
            "推理项结束应关掉 0 号思考块: {done}"
        );

        let text = s.push_responses(r#"{"type":"response.output_text.delta","delta":"408"}"#);
        assert!(
            text.contains("\"index\":1"),
            "正文块应排在思考块之后(1 号): {text}"
        );
        assert!(text.contains("text_delta"), "正文增量应是 text_delta: {text}");

        let end = s.push_responses(r#"{"type":"response.completed","response":{"output":[]}}"#);
        assert!(end.contains("message_stop"), "收尾应发 message_stop: {end}");
    }

    /// 全程没有推理增量、只有完成项里带了摘要文本的上游，整段补发成一个思考块。
    #[test]
    fn responses_reasoning_only_in_done_item_is_emitted_whole() {
        let mut s = AnthropicStream::new("m");
        let piece = s.push_responses(
            r#"{"type":"response.output_item.done","item":{"type":"reasoning","summary":[{"type":"summary_text","text":"whole thought"}]}}"#,
        );
        assert!(piece.contains("thinking_delta"));
        assert!(piece.contains("whole thought"));
        assert!(piece.contains("content_block_stop"));
    }

    /// 一次性 Responses 回复里的 reasoning 项要排在正文块前面。
    #[test]
    fn responses_response_puts_thinking_block_first() {
        let src = json!({
            "id": "resp_1",
            "model": "m",
            "output": [
                {"type":"reasoning","summary":[{"type":"summary_text","text":"need 408"}]},
                {"type":"message","content":[{"type":"output_text","text":"408"}]}
            ],
            "usage": {"input_tokens": 3, "output_tokens": 5}
        });
        let out = responses_response_to_anthropic(&src, "m");
        assert_eq!(out["content"][0]["type"], "thinking");
        assert_eq!(out["content"][0]["thinking"], "need 408");
        assert_eq!(out["content"][1]["type"], "text");
        assert_eq!(out["content"][1]["text"], "408");
    }

    /// Chat 格式的 reasoning_content（流式增量与一次性回复）同样翻成 thinking 块。
    #[test]
    fn chat_reasoning_content_becomes_thinking_block() {
        let mut s = AnthropicStream::new("m");
        let piece = s.push_chat(
            r#"{"choices":[{"delta":{"reasoning_content":"hmm "},"finish_reason":null}]}"#,
        );
        assert!(piece.contains("thinking_delta"), "流式 reasoning_content 应转成 thinking_delta: {piece}");
        assert!(piece.contains("hmm "));
        let text_piece = s.push_chat(
            r#"{"choices":[{"delta":{"content":"pong"},"finish_reason":null}]}"#,
        );
        assert!(
            text_piece.contains("\"index\":1"),
            "正文块应排在思考块之后(1 号): {text_piece}"
        );

        let src = json!({
            "id": "chatcmpl_1",
            "model": "m",
            "choices": [{
                "finish_reason": "stop",
                "message": {"role": "assistant", "content": "pong", "reasoning_content": "hmm"}
            }],
            "usage": {"prompt_tokens": 3, "completion_tokens": 1}
        });
        let out = chat_response_to_anthropic(&src, "m");
        assert_eq!(out["content"][0]["type"], "thinking");
        assert_eq!(out["content"][0]["thinking"], "hmm");
        assert_eq!(out["content"][1]["type"], "text");
    }

    #[test]
    fn chat_sse_text_is_anthropic_events() {
        let mut s = AnthropicStream::new("m");
        let piece = s.push_chat(r#"{"choices":[{"delta":{"content":"hi"},"finish_reason":null}]}"#);
        assert!(piece.contains("text_delta"));
        assert!(piece.contains("hi"));
        // finish_reason 之后上游还会多发一个只带 usage 的块，等 [DONE] 再收尾，
        // 收尾时的 output_tokens 应带上后面那个块给出的 7 而不是 0。
        let finish = s.push_chat(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#);
        assert!(!finish.contains("message_stop"), "没等到流结束不该先收尾: {finish}");
        let _usage = s.push_chat(
            r#"{"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":7}}"#,
        );
        let end = s.push_chat("[DONE]");
        assert!(end.contains("message_stop"));
        assert!(end.contains("end_turn"));
        assert!(end.contains("\"output_tokens\":7"), "用量应包含收尾后块的值: {end}");
    }

    /// 档位翻译：Claude 的 effort 档位要落到上游参数上（Responses 原样标准档位、
    /// 关思考翻成 none、Chat 压到低/中/高），没设或值表外时不带字段走上游默认。
    #[test]
    fn effort_translates_to_upstream_reasoning_params() {
        let low = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "output_config": {"effort": "low"},
            "thinking": {"type": "adaptive"}
        });
        let responses = to_responses_body(&low);
        assert_eq!(responses["reasoning"]["effort"], "low");
        assert_eq!(responses["reasoning"]["summary"], "auto");
        let chat = to_chat_body(&low);
        assert_eq!(chat["reasoning_effort"], "low");

        let maxed = json!({
            "model": "m",
            "messages": [],
            "output_config": {"effort": "max"},
            "thinking": {"type": "adaptive"}
        });
        assert_eq!(to_responses_body(&maxed)["reasoning"]["effort"], "max");
        // Chat 只认低/中/高，max 压到 high。
        assert_eq!(to_chat_body(&maxed)["reasoning_effort"], "high");

        let disabled = json!({
            "model": "m",
            "messages": [],
            "thinking": {"type": "disabled"}
        });
        assert_eq!(
            to_responses_body(&disabled)["reasoning"]["effort"],
            "none",
            "关思考在 Responses 方向翻成 none"
        );
        assert!(
            to_chat_body(&disabled).get("reasoning_effort").is_none(),
            "关思考在 Chat 方向不带字段"
        );

        let unknown = json!({
            "model": "m",
            "messages": [],
            "output_config": {"effort": "banana"}
        });
        assert!(
            to_responses_body(&unknown).get("reasoning").is_none(),
            "表外档位不传，免得整条请求被上游拒绝"
        );
    }

    /// Responses 方向此前丢了 tool_choice 与温度参数：强制调用工具的约束
    /// 要按 Responses 的扁平形状带过去，温度照原值带。
    #[test]
    fn responses_body_carries_tool_choice_and_sampling() {
        let src = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "temperature": 0.5,
            "top_p": 0.9,
            "tool_choice": {"type": "tool", "name": "echo"},
            "tools": [{
                "name": "echo",
                "description": "Echo",
                "input_schema": {"type": "object", "properties": {}}
            }]
        });
        let out = to_responses_body(&src);
        assert_eq!(out["temperature"], 0.5);
        assert_eq!(out["top_p"], 0.9);
        assert_eq!(out["tool_choice"]["type"], "function");
        assert_eq!(out["tool_choice"]["name"], "echo");

        let any_src = json!({
            "model": "m",
            "messages": [],
            "tool_choice": {"type": "any"}
        });
        assert_eq!(to_responses_body(&any_src)["tool_choice"], "required");
    }

    /// 用户图片在翻译时不能被丢掉：Chat 方向拼成 data URI 的 image_url 段，
    /// Responses 方向再翻成 input_image 段；纯图片的一条消息也不能整条消失。
    #[test]
    fn image_blocks_survive_translation() {
        let src = json!({
            "model": "m",
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "text", "text": "看这张图"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}}
                ]
            }]
        });
        let chat = to_chat_body(&src);
        let content = chat["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[1]["type"], "image_url");
        assert_eq!(content[1]["image_url"]["url"], "data:image/png;base64,QUJD");

        let responses = to_responses_body(&src);
        let parts = responses["input"][0]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "input_text");
        assert_eq!(parts[1]["type"], "input_image");
        assert_eq!(parts[1]["image_url"], "data:image/png;base64,QUJD");

        // 工具结果里的截图单独发成一条 user 图片消息，工具消息本身只带文字。
        let with_shot = json!({
            "model": "m",
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "t1",
                    "content": [
                        {"type": "text", "text": "done"},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "REVG"}}
                    ]
                }]
            }]
        });
        let chat2 = to_chat_body(&with_shot);
        assert_eq!(chat2["messages"][0]["role"], "tool");
        assert_eq!(chat2["messages"][0]["content"], "done");
        assert_eq!(chat2["messages"][1]["role"], "user");
        assert_eq!(
            chat2["messages"][1]["content"][0]["image_url"]["url"],
            "data:image/jpeg;base64,REVG"
        );
    }

    /// count_tokens 本地估算：ASCII 按 4 字符 1 词元，并计入工具定义。
    #[test]
    fn count_tokens_estimate_is_reasonable() {
        let payload = json!({
            "system": "abcd",
            "messages": [{"role": "user", "content": "abcdefgh"}]
        });
        // 收集到的字符串共 16 个 ASCII 字符（system 4 + role 4 + 正文 8）→ 4 个词元
        assert_eq!(estimate_input_tokens(&payload), 4);
        // 空请求不返回 0（客户端拿 0 会当成没用量而乱了上下文判断）
        assert_eq!(estimate_input_tokens(&json!({})), 1);
    }
}
