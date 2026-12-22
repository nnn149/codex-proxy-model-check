use super::{ApiResult, RunInput, api_error};
use gateway_plugin_sdk::{
    ErrorCode, PluginFault,
    call::{
        data::{AccessQuery, AccountFacts, AccountFactsQuery},
        host::{
            KeyListRequest, KeyListResult, MODEL_EXECUTE, ModelEventBatch, ModelExecuteRequest,
            ModelExecuteResult, ModelListRequest, ModelListResult, ModelOperation,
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

fn map_error(error: PluginFault) -> (u16, String) {
    let status = match error.http_status {
        Some(status) if (400..600).contains(&status) => status,
        _ => match error.code {
            ErrorCode::PermissionDenied => 403,
            ErrorCode::InvalidInput => 400,
            ErrorCode::Timeout => 504,
            ErrorCode::Capacity => 429,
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
    let (mut text, mut response_wire, mut usage, mut model, mut terminal) =
        (BTreeMap::<u32, String>::new(), None, None, None, None);
    let mut bytes = 0;
    for event in batch.events {
        for item in event.facts {
            match item {
                CanonicalEvent::TextDelta { index, text: delta } => {
                    bytes += delta.len();
                    if bytes > MAX_OUTPUT {
                        return Err(api_error(502, "模型文本输出超过预览上限"));
                    }
                    text.entry(index).or_default().push_str(&delta);
                }
                CanonicalEvent::Completed {
                    model: m, reason, ..
                } => {
                    terminal = Some(reason);
                    if m.is_some() {
                        model = m;
                    }
                }
                CanonicalEvent::Started { model: m, .. } => {
                    if model.is_none() {
                        model = m;
                    }
                }
                CanonicalEvent::Usage { usage: u } => usage = Some(u),
                _ => {}
            }
        }
        if let Some(wire) = event.wire {
            response_wire = match wire.payload {
                WirePayload::RawJson { body } => serde_json::from_slice::<Value>(&body)
                    .ok()
                    .or(response_wire),
                WirePayload::Json { data, .. }
                    if data.get("output").is_some() || data.get("status").is_some() =>
                {
                    Some(data)
                }
                _ => response_wire,
            };
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use gateway_plugin_sdk::call::model::ExecutionEvent;

    #[test]
    fn model_call_carries_only_selected_account_and_provider() {
        let a = RunInput {
            key_id: "scope".into(),
            account_id: "a".into(),
            model: "m".into(),
            prompt: None,
            job_id: None,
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
