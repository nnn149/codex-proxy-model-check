mod fingerprint;
mod gateway;
mod history;
mod html;
mod pelican;
#[cfg(test)]
mod rpc_test;

use gateway_plugin_sdk::{
    CallBudgets, ErrorCode, Manifest, PluginFault, Stage,
    call::management::{
        ManagementPage, ManagementRegistration, ManagementRequest, ManagementResource,
        ManagementResponse, ManagementRoute,
    },
    client::{Empty, PluginBuilder, PluginSession, SessionConfig, TypedCall, TypedReply, methods},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::Semaphore;

const MANIFEST: &[u8] = include_bytes!("../../plugin.json");
const PLUGIN_ID: &str = "nnn149.model-check";
const JSON: &str = "application/json";

struct App {
    bank: Arc<fingerprint::Bank>,
    runs: Arc<Semaphore>,
    pelican: Mutex<Option<pelican::Job>>,
    history: history::History,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyInput {
    key_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunInput {
    key_id: String,
    account_id: String,
    model: String,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    job_id: Option<String>,
    #[serde(default)]
    account_name: Option<String>,
    #[serde(default)]
    key_name: Option<String>,
}

type ApiResult<T> = Result<T, (u16, String)>;

fn api_error(status: u16, message: impl Into<String>) -> (u16, String) {
    (status, message.into())
}

fn decode<T: DeserializeOwned>(call: &TypedCall<ManagementRequest>) -> ApiResult<T> {
    if call.payload.len() > 32_000 {
        return Err(api_error(413, "请求内容太长"));
    }
    serde_json::from_slice(&call.payload).map_err(|_| api_error(400, "无效的 JSON 请求"))
}

fn identifier(value: &str) -> ApiResult<()> {
    if value.is_empty()
        || value.len() > 256
        || value.trim() != value
        || value.chars().any(char::is_control)
    {
        return Err(api_error(400, "账号、Key 或模型标识无效"));
    }
    Ok(())
}

fn registration() -> ManagementRegistration {
    ManagementRegistration {
        routes: [
            ("GET", "accounts"),
            ("POST", "models"),
            ("POST", "pelican"),
            ("POST", "pelican-status"),
            ("POST", "fingerprint"),
            ("GET", "history"),
            ("POST", "history-page"),
            ("POST", "history-detail"),
            ("POST", "history-delete"),
        ]
        .into_iter()
        .map(|(method, path)| ManagementRoute {
            method: method.into(),
            path: format!("api/{path}"),
            request_content_types: if method == "POST" {
                vec![JSON.into()]
            } else {
                Vec::new()
            },
            response_content_types: vec![JSON.into()],
        })
        .chain(html::routes())
        .collect(),
        resources: [
            "web/index.html",
            "web/app.js",
            "web/app.css",
            "web/full-preview.js",
        ]
        .into_iter()
        .map(|path| ManagementResource {
            path: path.into(),
            public: false,
        })
        .collect(),
        pages: vec![ManagementPage {
            id: "model-check".into(),
            title: "模型评测".into(),
            description: Some("鹈鹕动画与模型指纹".into()),
            entry: "web/index.html".into(),
            icon: None,
        }],
        callbacks: Vec::new(),
    }
}

async fn handle(
    app: Arc<App>,
    call: TypedCall<ManagementRequest>,
) -> Result<TypedReply<ManagementResponse>, PluginFault> {
    let resolved = if call.request.method == "GET"
        && matches!(
            call.request.path.as_str(),
            "api/html-preview" | "api/html-download"
        ) {
        match html::response(&app, &call) {
            Ok(response) => return Ok(response),
            Err(error) => Err(error),
        }
    } else {
        route(&app, &call).await
    };
    let (status, body) = match resolved {
        Ok(value) => (200, value),
        Err((status, message)) => (status, json!({"error": message})),
    };
    let payload = serde_json::to_vec(&body)
        .map_err(|_| PluginFault::new(ErrorCode::Fault, "响应编码失败"))?;
    Ok(TypedReply::new(ManagementResponse {
        headers: Vec::new(),
        status,
        content_type: JSON.into(),
    })
    .with_payload(payload))
}

async fn route(app: &App, call: &TypedCall<ManagementRequest>) -> ApiResult<Value> {
    if !call.request.query.is_empty() {
        return Err(api_error(400, "此接口不接受查询参数"));
    }
    match (call.request.method.as_str(), call.request.path.as_str()) {
        ("GET", "api/accounts") => gateway::directory(&call.host).await,
        ("POST", "api/models") => {
            let body: KeyInput = decode(call)?;
            identifier(&body.key_id)?;
            gateway::models(&call.host, body.key_id).await
        }
        ("POST", "api/pelican") => pelican::enqueue(&app, decode(call)?),
        ("POST", "api/pelican-status") => pelican::status(&app, decode(call)?),
        ("GET", "api/history") => app.history.list(0),
        ("POST", "api/history-page") => {
            app.history.list(decode::<history::PageInput>(call)?.offset)
        }
        ("POST", "api/history-detail") => {
            let input: history::IdInput = decode(call)?;
            let mut detail = app.history.detail(&input.id)?;
            if detail["record"]["kind"] == "pelican" && detail["record"]["state"] == "completed" {
                detail["links"] = html::links(call, &input.id).unwrap_or(Value::Null);
            }
            Ok(detail)
        }
        ("POST", "api/history-delete") => {
            let input: history::IdInput = decode(call)?;
            let result = app.history.delete(&input.id)?;
            pelican::forget(app, &input.id);
            Ok(result)
        }
        ("POST", "api/fingerprint") => {
            let body: RunInput = decode(call)?;
            identifier(&body.key_id)?;
            identifier(&body.account_id)?;
            identifier(&body.model)?;
            let _slot = app
                .runs
                .try_acquire()
                .map_err(|_| api_error(409, "已有一轮评测进行中，请稍候"))?;
            if body.prompt.is_some() {
                return Err(api_error(400, "指纹采样使用标准挑战，不能自定义提示词"));
            }
            let id = body.job_id.clone().unwrap_or_else(history::new_id);
            history::valid_id(&id)?;
            app.history.begin(&id, "fingerprint", &body, "running")?;
            let mut guard = HistoryGuard {
                history: &app.history,
                id,
                completed: false,
            };
            let result = fingerprint_run(app, call, body).await;
            guard.finish(&result)?;
            result
        }
        _ => Err(api_error(404, "未找到此评测接口")),
    }
}

struct HistoryGuard<'a> {
    history: &'a history::History,
    id: String,
    completed: bool,
}
impl HistoryGuard<'_> {
    fn finish(&mut self, result: &ApiResult<Value>) -> ApiResult<()> {
        let outcome = self.history.finish(&self.id, result);
        self.completed = true;
        outcome
    }
}
impl Drop for HistoryGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            let _ = self.history.finish(
                &self.id,
                &Err(api_error(499, "评测中断，结果未知；请先查询模型调用记录")),
            );
        }
    }
}

async fn fingerprint_run(
    app: &App,
    call: &TypedCall<ManagementRequest>,
    body: RunInput,
) -> ApiResult<Value> {
    let start = Instant::now();
    let provider = gateway::authorize_target(&call.host, &body).await?;
    let bank = Arc::clone(&app.bank);
    let pinned = tokio::task::spawn_blocking(move || bank.load())
        .await
        .map_err(|_| api_error(502, "指纹库加载中断"))?
        .map_err(|e| api_error(503, e))?;
    let challenges = fingerprint::challenges().map_err(|e| api_error(502, e))?;
    let mut outputs = Vec::with_capacity(3);
    let mut ids = Vec::with_capacity(3);
    let mut sample_errors = Vec::new();
    for challenge in challenges.into_iter().take(3) {
        match gateway::generate(&call.host, &body, &provider, &challenge.prompt, 4096).await {
            Ok(sample) => {
                ids.push(sample.request_id);
                outputs.push(lmfpd::Output {
                    text: sample.text,
                    expected_count: challenge.expected_count,
                });
            }
            Err((status, message)) => {
                sample_errors.push(message);
                if matches!(status, 401 | 403 | 404 | 429 | 499 | 504) {
                    break;
                }
            }
        }
    }
    let mut result = tokio::task::spawn_blocking(move || pinned.score(&outputs))
        .await
        .map_err(|_| api_error(502, "指纹评分中断"))?
        .map_err(|e| api_error(502, e))?;
    result["elapsed_ms"] = json!(start.elapsed().as_millis());
    result["request_ids"] = json!(ids);
    result["sample_errors"] = json!(sample_errors);
    result["requested_model"] = json!(body.model);
    Ok(result)
}

fn cache_file() -> PathBuf {
    history::data_directory().join("dubias.cache")
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut session = PluginSession::accept(
        tokio::io::stdin(),
        tokio::io::stdout(),
        SessionConfig::default(),
    )
    .await?;
    let manifest = Manifest::from_author_slice(MANIFEST)?;
    if session.handshake().plugin_id != PLUGIN_ID
        || session.handshake().contributes != manifest.contributes
    {
        return Err("插件握手不匹配".into());
    }
    session.set_call_budgets(call_budgets())?;
    session.run(plugin(cache_file())?).await?;
    Ok(())
}

fn call_budgets() -> CallBudgets {
    CallBudgets::from([(Stage::Maintenance, 620_000)])
}

fn plugin(
    cache: PathBuf,
) -> Result<gateway_plugin_sdk::client::ComposedPlugin, gateway_plugin_sdk::client::AuthorError> {
    let app = Arc::new(App {
        history: history::History::new(cache.with_file_name("history")),
        bank: Arc::new(fingerprint::Bank::new(cache)),
        runs: Arc::new(Semaphore::new(1)),
        pelican: Mutex::new(None),
    });
    let worker = Arc::clone(&app);
    PluginBuilder::from_json(MANIFEST)?
        .management(registration(), move |call| handle(Arc::clone(&app), call))?
        .on(methods::RECONCILE, move |call: TypedCall<Empty>| {
            let app = Arc::clone(&worker);
            async move {
                pelican::reconcile(app, &call.host).await;
                Ok(TypedReply::new(Empty {}))
            }
        })?
        .build()
}
