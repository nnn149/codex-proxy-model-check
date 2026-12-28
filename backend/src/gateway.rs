use super::{ApiResult, RunInput, api_error};
use gateway_plugin_sdk::{
    ErrorCode, PluginFault,
    call::{
        data::{AccessQuery, AccountFacts, AccountFactsQuery},
        host::{
            KeyListRequest, KeyListResult, MODEL_EXECUTE, MODEL_EXECUTE_STREAM, MODEL_STREAM_CLOSE,
            MODEL_STREAM_READ, ModelEventBatch, ModelExecuteRequest, ModelExecuteResult,
            ModelListRequest, ModelListResult, ModelOperation, ModelStreamCloseRequest,
            ModelStreamReadRequest, ModelStreamReadResult, ModelStreamResult,
        },
        model::{CanonicalEvent, FinishReason, Usage, WirePayload},
    },
    client::{HostClient, SessionError},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

const PROTOCOL: &str = "openai";
const MAX_OUTPUT: usize = 256 * 1024;
// Keep read batches bounded to 1 MiB (RPC v9 allows larger execution payloads).
const STREAM_READ_LIMIT: u32 = 1024 * 1024;

fn map_error(error: PluginFault) -> (u16, String) {
    let details = error.details.as_ref();
    if error.http_status == Some(429)
        || (error.http_status.is_none() && error.code == ErrorCode::Capacity)
    {
        let kind = details.and_then(|d| d["kind"].as_str());
        let (status, reason) = if error.http_status == Some(429) {
            (429, "上游返回 HTTP 429（限流或额度不足）")
        } else {
            match kind {
                Some("key_rate_limited") => (429, "所选 Key 已达到速率限制"),
                Some("key_concurrency_limited") => (429, "所选 Key 的并发已满"),
                Some("budget_exhausted") => (429, "所选 Key 或分组的预算已用完"),
                Some("quota_exhausted" | "account_pool_quota_exhausted") => {
                    (429, "所选账号或分组的额度已用完")
                }
                Some("rate_limited") => (429, "模型请求被网关或上游限流"),
                Some("concurrency_queue_full" | "concurrency_queue_timeout") => {
                    (429, "网关的并发队列已满或已超时")
                }
                Some("account_capacity_unavailable" | "no_available_provider") => {
                    (503, "所选账号当前没有可用的模型路由或执行容量")
                }
                Some("middleware_capacity_unavailable") => (503, "网关中间件当前繁忙"),
                _ if matches!(
                    error.message.as_str(),
                    "model response requires streaming"
                        | "model event batch is too large"
                        | "model event exceeds the requested read size"
                        | "model event exceeds the stream payload limit"
                ) =>
                {
                    (502, "模型响应超过宿主的事件传输上限")
                }
                _ => (503, "插件宿主暂时无法处理该请求（并非上游 HTTP 429）"),
            }
        };
        // Never expose raw gateway diagnostics (which can include upstream data).
        let retry_ms = details.and_then(|d| {
            d["retry_after_ms"]
                .as_u64()
                .or_else(|| d["provider"]["retry_after_ms"].as_u64())
        });
        let advice = if let Some(ms) = retry_ms.filter(|ms| *ms > 0) {
            format!("；建议至少等待 {} 秒后手动重试", ms.div_ceil(1000))
        } else if status == 429 {
            "；请检查此 Key 或账号的额度与并发，等待恢复后手动重试".to_owned()
        } else {
            String::new()
        };
        return api_error(status, format!("{reason}{advice}"));
    }
    let status = match error.http_status {
        Some(status) if (400..600).contains(&status) => status,
        _ => match error.code {
            ErrorCode::PermissionDenied => 403,
            ErrorCode::InvalidInput => 400,
            ErrorCode::Timeout => 504,
            ErrorCode::Cancelled => 499,
            _ => 502,
        },
    };
    api_error(status, format!("网关未完成所选账号的请求（HTTP {status}）"))
}

async fn rpc<I: Serialize, O: DeserializeOwned>(
    host: &HostClient,
    method: &str,
    input: &I,
    payload: Vec<u8>,
) -> ApiResult<(O, Vec<u8>)> {
    let args = serde_json::to_value(input).map_err(|_| api_error(500, "无法序列化宿主请求"))?;
    let reply = host
        .call(method, args, payload)
        .await
        .map_err(SessionError::into_plugin_fault)
        .map_err(map_error)?;
    let data = serde_json::from_value(reply.result)
        .map_err(|_| api_error(502, "宿主返回了不兼容的数据"))?;
    Ok((data, reply.payload))
}

async fn account_rows(host: &HostClient, target: Option<&str>) -> ApiResult<Vec<AccountFacts>> {
    let (mut cursor, mut seen, mut rows) = (None, HashSet::new(), Vec::new());
    for _ in 0..50 {
        let page = host
            .account_facts(AccountFactsQuery {
                provider_id: None,
                cursor,
                limit: 200,
            })
            .await
            .map_err(map_error)?;
        if let Some(target) = target {
            if let Some(row) = page.accounts.into_iter().find(|r| r.account_id == target) {
                return Ok(vec![row]);
            }
        } else {
            rows.extend(page.accounts);
        }
        match page.next_cursor {
            None => return Ok(rows),
            Some(value) if seen.insert(value.clone()) => cursor = Some(value),
            Some(_) => break,
        }
    }
    Err(api_error(502, "宿主账号目录无法完整分页"))
}

pub async fn directory(host: &HostClient) -> ApiResult<Value> {
    let accounts = account_rows(host,None).await?.into_iter()
        .map(|r| json!({"id":r.account_id,"name":r.name,"provider":r.provider_id,"enabled":r.enabled}))
        .collect::<Vec<_>>();
    let (mut keys, mut seen, mut cursor) = (Vec::new(), HashSet::new(), None);
    for _ in 0..50 {
        let (page, _): (KeyListResult, _) = rpc(
            host,
            "host.keys.list",
            &KeyListRequest { cursor, limit: 100 },
            Vec::new(),
        )
        .await?;
        keys.extend(
            page.keys
                .into_iter()
                .filter(|key| key.enabled)
                .map(|key| json!({"id":key.id,"name":key.name})),
        );
        match page.next_cursor {
            None => return Ok(json!({"accounts":accounts,"keys":keys})),
            Some(value) if seen.insert(value.clone()) => cursor = Some(value),
            Some(_) => break,
        }
    }
    Err(api_error(502, "宿主 Key 目录无法完整分页"))
}

pub async fn models(host: &HostClient, key_id: String) -> ApiResult<Value> {
    let (page, _): (ModelListResult, _) = rpc(
        host,
        "host.models.list",
        &ModelListRequest {
            client_key_id: key_id,
            protocol: PROTOCOL.into(),
            client_version: "codex-proxy-model-check/0.1".into(),
        },
        Vec::new(),
    )
    .await?;
    Ok(json!({"models":page.models.into_iter().map(|id|json!({"id":id})).collect::<Vec<_>>()}))
}

pub async fn authorize_target(host: &HostClient, input: &RunInput) -> ApiResult<String> {
    let account = account_rows(host, Some(&input.account_id))
        .await?
        .pop()
        .ok_or_else(|| api_error(404, "所选账号不存在"))?;
    if !account.enabled {
        return Err(api_error(403, "所选账号已停用，本轮不会切换其他账号"));
    }
    let access = host
        .check_access(AccessQuery {
            client_key_id: input.key_id.clone(),
            account_ids: vec![input.account_id.clone()],
            upstream_model: None,
        })
        .await
        .map_err(map_error)?;
    if access.client_key_id != input.key_id
        || !access
            .accounts
            .iter()
            .any(|a| a.account_id == input.account_id && a.allowed)
    {
        return Err(api_error(403, "所选 Client Key 未授权访问此账号"));
    }
    Ok(account.provider_id)
}

pub struct Generation {
    pub text: String,
    pub request_id: String,
    pub model: Option<String>,
    pub usage: Option<Usage>,
}

pub async fn generate(
    host: &HostClient,
    input: &RunInput,
    provider: &str,
    prompt: &str,
    token_cap: u32,
) -> ApiResult<Generation> {
    let request = target_request(input, provider);
    let body = serde_json::to_vec(&json!({"model":input.model, "input":prompt,"stream":false,
        "store":false, "max_output_tokens":token_cap}))
    .map_err(|_| api_error(500, "无法编码模型请求"))?;
    let (meta, bytes): (ModelExecuteResult, _) = rpc(host, MODEL_EXECUTE, &request, body).await?;
    let batch =
        ModelEventBatch::decode(&bytes).map_err(|_| api_error(502, "网关响应格式不兼容"))?;
    if usize::try_from(meta.events).ok() != Some(batch.events.len()) {
        return Err(api_error(502, "网关响应事件数不一致"));
    }
    extract(batch, meta.request_id)
}

/// Stream from the start to avoid the host's whole-response buffer cap. No
/// buffered fallback: it could submit and bill the same job twice.
pub async fn generate_pelican(
    host: &HostClient,
    input: &RunInput,
    provider: &str,
    prompt: &str,
    token_cap: u32,
) -> ApiResult<Generation> {
    let request = target_request(input, provider);
    let body = serde_json::to_vec(&json!({"model":input.model, "input":prompt,"stream":true,
        "store":false, "max_output_tokens":token_cap}))
    .map_err(|_| api_error(500, "无法编码模型请求"))?;
    let (meta, _): (ModelStreamResult, _) = rpc(host, MODEL_EXECUTE_STREAM, &request, body).await?;
    let read = ModelStreamReadRequest {
        stream: meta.stream,
        maximum_bytes: STREAM_READ_LIMIT,
    };
    let mut ended = false;
    let result = async {
        let mut output = Output::default();
        loop {
            let (page, bytes): (ModelStreamReadResult, _) =
                rpc(host, MODEL_STREAM_READ, &read, Vec::new()).await?;
            ended = page.end;
            if page.events != 0 || !bytes.is_empty() {
                let batch = ModelEventBatch::decode(&bytes)
                    .map_err(|_| api_error(502, "网关响应格式不兼容"))?;
                if usize::try_from(page.events).ok() != Some(batch.events.len()) {
                    return Err(api_error(502, "网关响应事件数不一致"));
                }
                output.push(batch)?;
            } else if !ended {
                return Err(api_error(502, "网关返回了空的非终态流事件"));
            }
            if ended {
                break;
            }
        }
        output.finish(meta.request_id)
    }
    .await;
    if !ended {
        // Best-effort close on read failure. Host cancels on parent timeout.
        let close = ModelStreamCloseRequest {
            stream: read.stream,
        };
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            rpc::<_, Value>(host, MODEL_STREAM_CLOSE, &close, Vec::new()),
        )
        .await;
    }
    result
}

fn target_request(input: &RunInput, provider: &str) -> ModelExecuteRequest {
    ModelExecuteRequest {
        client_key_id: Some(input.key_id.clone()),
        model: input.model.clone(),
        protocol: PROTOCOL.into(),
        operation: ModelOperation::Generate,
        provider: Some(provider.into()),
        account_id: Some(input.account_id.clone()),
        previous_response_id: None,
    }
}

fn extract(batch: ModelEventBatch, request_id: String) -> ApiResult<Generation> {
    let mut output = Output::default();
    output.push(batch)?;
    output.finish(request_id)
}

#[derive(Default)]
struct Output {
    text: BTreeMap<u32, String>,
    response_wire: Option<Value>,
    usage: Option<Usage>,
    model: Option<String>,
    terminal: Option<FinishReason>,
    bytes: usize,
}

impl Output {
    fn push(&mut self, batch: ModelEventBatch) -> ApiResult<()> {
        let Self {
            text,
            response_wire,
            usage,
            model,
            terminal,
            bytes,
        } = self;
        for event in batch.events {
            for item in event.facts {
                match item {
                    CanonicalEvent::TextDelta { index, text: delta } => {
                        if delta.is_empty() {
                            continue;
                        }
                        *bytes += delta.len();
                        if *bytes > MAX_OUTPUT {
                            return Err(api_error(502, "模型文本输出超过预览上限"));
                        }
                        text.entry(index).or_default().push_str(&delta);
                    }
                    CanonicalEvent::Completed {
                        model: m, reason, ..
                    } => {
                        *terminal = Some(reason);
                        if m.is_some() {
                            *model = m;
                        }
                    }
                    CanonicalEvent::Started { model: m, .. } => {
                        if model.is_none() {
                            *model = m;
                        }
                    }
                    CanonicalEvent::Usage { usage: u } => *usage = Some(u),
                    _ => {}
                }
            }
            if let Some(wire) = event.wire {
                *response_wire = match wire.payload {
                    WirePayload::RawJson { body } => serde_json::from_slice::<Value>(&body)
                        .ok()
                        .or_else(|| response_wire.take()),
                    WirePayload::Json { data, .. }
                        if data.get("output").is_some() || data.get("status").is_some() =>
                    {
                        Some(data)
                    }
                    _ => response_wire.take(),
                };
            }
        }
        Ok(())
    }
    fn finish(self, request_id: String) -> ApiResult<Generation> {
        let Self {
            text,
            response_wire,
            usage,
            mut model,
            terminal,
            ..
        } = self;
        if terminal.is_some_and(|x| x != FinishReason::Stop) {
            return Err(api_error(502, "模型未完整返回正文"));
        }
        let text = if text.is_empty() {
            let value = response_wire
                .as_ref()
                .ok_or_else(|| api_error(502, "模型未返回文本"))?;
            if value.get("status").and_then(Value::as_str) != Some("completed") {
                return Err(api_error(502, "模型未完成生成"));
            }
            if model.is_none() {
                model = value
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            value
                .get("output")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|item| {
                    item.get("type").and_then(Value::as_str) == Some("message")
                        && item.get("role").and_then(Value::as_str) == Some("assistant")
                })
                .flat_map(|item| {
                    item.get("content")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                })
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("output_text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("")
        } else {
            if terminal.is_none()
                && response_wire
                    .as_ref()
                    .and_then(|v| v.get("status"))
                    .and_then(Value::as_str)
                    != Some("completed")
            {
                return Err(api_error(502, "模型返回缺少完成状态"));
            }
            text.into_values().collect::<Vec<_>>().join("")
        };
        if text.trim().is_empty() || text.len() > MAX_OUTPUT {
            return Err(api_error(502, "模型文本为空或超过预览上限"));
        }
        Ok(Generation {
            text,
            request_id,
            model,
            usage,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gateway_plugin_sdk::call::model::ExecutionEvent;

    #[test]
    fn distinguishes_rate_limits_from_plugin_capacity_without_disclosing_details() {
        let internal = PluginFault::new(ErrorCode::Capacity, "model response requires streaming");
        let (status, message) = map_error(internal);
        assert_eq!(status, 502);
        assert!(message.contains("传输上限"));

        let mut limited = PluginFault::new(ErrorCode::Capacity, "not rendered");
        limited.details = Some(
            json!({"kind":"key_concurrency_limited","retry_after_ms":1501,
            "diagnostic":{"message":"not rendered"}}),
        );
        let (status, message) = map_error(limited);
        assert_eq!(status, 429);
        assert!(message.contains("Key 的并发已满"));
        assert!(message.contains("2 秒"));
        assert!(!message.contains("not rendered"));

        let mut upstream = PluginFault::new(ErrorCode::Upstream, "private error");
        upstream.http_status = Some(429);
        let (status, message) = map_error(upstream);
        assert_eq!(status, 429);
        assert!(message.contains("上游返回 HTTP 429"));
        assert!(!message.contains("private error"));
    }

    #[test]
    fn model_call_carries_only_selected_account_and_provider() {
        let a = RunInput {
            key_id: "scope".into(),
            account_id: "a".into(),
            model: "m".into(),
            prompt: None,
            job_id: None,
            account_name: None,
            key_name: None,
        };
        let b = RunInput {
            account_id: "b".into(),
            ..a
        };
        let target = target_request(&b, "openai");
        assert_eq!(target.account_id.as_deref(), Some("b"));
        assert_eq!(target.provider.as_deref(), Some("openai"));
        assert_eq!(target.client_key_id.as_deref(), Some("scope"));
        assert!(target.previous_response_id.is_none());
    }

    #[test]
    fn extracts_completed_text_but_not_reasoning() {
        let events = vec![
            ExecutionEvent::canonical(CanonicalEvent::ReasoningDelta {
                index: 0,
                text: "private reasoning".into(),
            }),
            ExecutionEvent::canonical(CanonicalEvent::TextDelta {
                index: 1,
                text: "<svg/>".into(),
            }),
            ExecutionEvent::canonical(CanonicalEvent::Completed {
                id: "resp".into(),
                model: None,
                reason: FinishReason::Stop,
            }),
        ];
        assert_eq!(
            extract(ModelEventBatch { events }, "request".into())
                .unwrap()
                .text,
            "<svg/>"
        );
    }

    #[test]
    fn rejects_incomplete_text() {
        let events = vec![
            ExecutionEvent::canonical(CanonicalEvent::TextDelta {
                index: 0,
                text: "partial".into(),
            }),
            ExecutionEvent::canonical(CanonicalEvent::Completed {
                id: "resp".into(),
                model: None,
                reason: FinishReason::Length,
            }),
        ];
        assert!(extract(ModelEventBatch { events }, "request".into()).is_err());
    }

    #[test]
    fn reads_complete_responses_wire_if_core_did_not_emit_deltas() {
        use gateway_plugin_sdk::call::model::WireEvent;
        let data = json!({"status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"<svg/>"}]}]});
        let events = vec![ExecutionEvent::wire(WireEvent {
            protocol: "openai".into(),
            payload: WirePayload::RawJson {
                body: serde_json::to_vec(&data).unwrap(),
            },
        })];
        assert_eq!(
            extract(ModelEventBatch { events }, "id".into())
                .unwrap()
                .text,
            "<svg/>"
        );
    }
}
