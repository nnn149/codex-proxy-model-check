//! RPC test peer adapted from zyycn/codex-proxy-plugins Workbench (Apache-2.0).

use std::{collections::BTreeMap, time::Duration};

use super::{MANIFEST, PLUGIN_ID, call_budgets, plugin};
use gateway_plugin_sdk::Manifest;
use gateway_plugin_sdk::{
    CallContext, Frame, Handshake, Message, PROTOCOL_VERSION, PluginFault, ResolvedCallBudgets,
    Stage,
    client::{PluginSession, SessionConfig, read_frame, write_frame},
};
use serde_json::{Value, json};
use tokio::{
    io::{DuplexStream, ReadHalf, WriteHalf},
    task::JoinHandle,
};

const PIPE_BUFFER_BYTES: usize = 1024 * 1024;
pub type CallbackReply = Result<(Value, Vec<u8>), PluginFault>;

// 只替换宿主资源，不复制生产模块或扩大可见性
pub struct Peer {
    reader: ReadHalf<DuplexStream>,
    writer: WriteHalf<DuplexStream>,
    task: JoinHandle<()>,
    next_id: u64,
    budgets: ResolvedCallBudgets,
    suspended: BTreeMap<u64, u64>,
    callbacks: BTreeMap<u64, u64>,
}

impl Peer {
    pub async fn start() -> Self {
        let (host, transport) = tokio::io::duplex(PIPE_BUFFER_BYTES * 2);
        let (reader, writer) = tokio::io::split(transport);
        let task = tokio::spawn(async move {
            let mut session = PluginSession::accept(reader, writer, SessionConfig::default())
                .await
                .unwrap();
            session.set_call_budgets(call_budgets()).unwrap();
            let fixture_cache = tempfile::tempdir().unwrap();
            session
                .run(plugin(fixture_cache.path().join("test-cache")).unwrap())
                .await
                .unwrap();
        });
        let (reader, writer) = tokio::io::split(host);
        let mut peer = Self {
            reader,
            writer,
            task,
            next_id: 0,
            budgets: ResolvedCallBudgets::resolve(&Default::default()).unwrap(),
            suspended: BTreeMap::new(),
            callbacks: BTreeMap::new(),
        };
        let manifest = Manifest::from_author_slice(MANIFEST).unwrap();
        peer.send(Frame::control(Message::Hello {
            handshake: Handshake {
                protocol_version: PROTOCOL_VERSION,
                artifact_sha256: "a".repeat(64),
                plugin_id: PLUGIN_ID.to_owned(),
                instance_id: "test-instance".to_owned(),
                generation: 1,
                incarnation: "test-session".to_owned(),
                configuration: json!({}),
                contributes: manifest.contributes,
            },
        }))
        .await;
        let Message::Ready { protocol_version, call_budgets, .. } = peer.receive().await.message else {
            panic!("预期插件握手完成");
        };
        assert_eq!(protocol_version, 9, "v0.1.7 must negotiate RPC v9");
        peer.budgets = ResolvedCallBudgets::resolve(&call_budgets).unwrap();
        peer
    }

    async fn begin_call(
        &mut self,
        method: &str,
        stage: Stage,
        params: Value,
        payload: Vec<u8>,
    ) -> u64 {
        self.next_id += 1;
        let id = self.next_id * 2 - 1;
        self.send(Frame {
            message: Message::Call {
                id,
                method: method.to_owned(),
                context: CallContext {
                    request: None,
                    call_id: id,
                    instance_id: "test-instance".to_owned(),
                    generation: 1,
                    incarnation: "test-session".to_owned(),
                    stage,
                    timeout_ms: u64::try_from(self.budgets.budget(stage).as_millis()).unwrap(),
                    resource_stream: false,
                    resource_scope_id: "test-scope".to_owned(),
                    request_id: Some("test-request".to_owned()),
                    attempt_id: None,
                    account_id: None,
                    credential_revision: None,
                },
                params,
            },
            payload,
        })
        .await;
        if method == "middleware.handle" {
            self.send(Frame::control(Message::Credit {
                id,
                bytes: 1024 * 1024,
                frames: 128,
            }))
            .await;
        }
        id
    }

    pub async fn call_with(
        &mut self,
        method: &str,
        stage: Stage,
        params: Value,
        payload: Vec<u8>,
        mut callback: impl FnMut(&str, &Value, &[u8]) -> CallbackReply,
    ) -> Frame {
        let id = self.begin_call(method, stage, params, payload).await;
        loop {
            let frame = self.receive().await;
            match frame.message {
                Message::Callback {
                    id: callback_id,
                    parent_id,
                    method,
                    params,
                } => {
                    assert_eq!(parent_id, id);
                    let response = match callback(&method, &params, &frame.payload) {
                        Ok((result, payload)) => Frame {
                            message: Message::Result {
                                id: callback_id,
                                result,
                            },
                            payload,
                        },
                        Err(error) => Frame::control(Message::Error {
                            id: callback_id,
                            error,
                        }),
                    };
                    self.send(response).await;
                }
                Message::Result { id: reply_id, .. } | Message::Error { id: reply_id, .. } => {
                    assert_eq!(reply_id, id);
                    assert!(!self.callbacks.values().any(|parent| *parent == id));
                    assert!(!self.suspended.contains_key(&id));
                    return frame;
                }
                _ => panic!("出现未预期的插件消息：{frame:?}"),
            }
        }
    }

    pub async fn api(
        &mut self,
        method: &str,
        path: &str,
        data: Option<Value>,
        callback: impl FnMut(&str, &Value, &[u8]) -> CallbackReply,
    ) -> (u64, Value) {
        let params = json!({
            "method": method, "path": path, "query": "",
            "content_type": data.as_ref().map(|_| "application/json"),
        });
        let payload = data.map_or_else(Vec::new, |value| serde_json::to_vec(&value).unwrap());
        let frame = self
            .call_with(
                "management.handle",
                Stage::Management,
                params,
                payload,
                callback,
            )
            .await;
        let result = result(&frame);
        (
            result["status"].as_u64().unwrap(),
            serde_json::from_slice(&frame.payload).unwrap(),
        )
    }

    pub async fn send(&mut self, frame: Frame) {
        write_frame(&mut self.writer, &frame).await.unwrap();
    }

    pub async fn receive(&mut self) -> Frame {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(10), read_frame(&mut self.reader))
                .await
                .expect("插件响应超时")
                .unwrap();
            match frame.message {
                Message::Suspend { id, epoch } => {
                    assert!(epoch > 0 && self.suspended.insert(id, epoch).is_none());
                }
                Message::Resume { id, epoch } => {
                    assert_eq!(self.suspended.remove(&id), Some(epoch));
                    self.send(Frame::control(Message::Resumed { id, epoch }))
                        .await;
                }
                Message::CallbackConsumed { id, parent_id } => {
                    assert_eq!(self.callbacks.remove(&id), Some(parent_id));
                }
                Message::Callback { id, parent_id, .. } => {
                    assert!(self.callbacks.insert(id, parent_id).is_none());
                    return frame;
                }
                _ => return frame,
            }
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub fn result(frame: &Frame) -> &Value {
    let Message::Result { result, .. } = &frame.message else {
        panic!("预期成功响应，实际收到：{frame:?}");
    };
    result
}

#[tokio::test]
async fn management_uses_only_selected_account_and_does_not_fallback() {
    use gateway_plugin_sdk::{
        ErrorCode,
        call::{
            host::ModelEventBatch,
            model::{CanonicalEvent, ExecutionEvent, FinishReason},
        },
    };
    let mut peer = Peer::start().await;
    let rows = json!({"schema_version":1,"accounts":[
        {"account_id":"account-a","provider_id":"openai","name":"A","email":null,
         "group_ids":[],"enabled":true,"updated_at_ms":0},
        {"account_id":"account-b","provider_id":"openai","name":"B","email":null,
         "group_ids":[],"enabled":true,"updated_at_ms":0}
    ],"next_cursor":null});
    assert_eq!(
        peer.budgets.budget(Stage::Maintenance),
        Duration::from_secs(620)
    );
    for (expected_error, job_id) in [
        (None, "a".repeat(32)),
        (Some(502), "b".repeat(32)),
        (Some(429), "d".repeat(32)),
    ] {
        let mut requests = 0;
        let mut reads = 0;
        let body = json!({"account_id":"account-a","key_id":"test-key","model":"test-model","prompt":"生成鹈鹕动画","job_id":job_id});
        for _ in 0..2 {
            let (status, result) = peer
                .api("POST", "api/pelican", Some(body.clone()), |_, _, _| {
                    panic!("enqueue must not spend tokens")
                })
                .await;
            assert_eq!(status, 200);
            assert_eq!(result["state"], "queued");
        }
        let (status, result) = peer
            .api(
                "POST",
                "api/pelican-status",
                Some(json!({"job_id":job_id})),
                |_, _, _| panic!("status is read-only"),
            )
            .await;
        assert_eq!(status, 200);
        assert_eq!(result["state"], "queued");
        let (status, _) = peer
            .api(
                "POST",
                "api/fingerprint",
                Some(json!({"account_id":"account-b","key_id":"test-key","model":"test-model","job_id":"f".repeat(32)})),
                |_, _, _| panic!("concurrent run must be rejected"),
            )
            .await;
        assert_eq!(status, 409);

        let reconcile=peer.call_with("plugin.reconcile", Stage::Maintenance, json!({}), Vec::new(),
            |method,params,input| {
                match method {
                    "host.data.accounts.list" => Ok((json!({}),serde_json::to_vec(&rows).unwrap())),
                    "host.data.access.check" => {
                        let access: Value=serde_json::from_slice(input).unwrap();
                        assert_eq!(access["account_ids"],json!(["account-a"]));
                        let response=json!({"schema_version":1,"client_key_id":"test-key","accounts":[{"account_id":"account-a","allowed":true}]});
                        Ok((json!({}),serde_json::to_vec(&response).unwrap()))
                    }
                    "host.model.execute_stream" => {
                        requests+=1;
                        assert_eq!(params["account_id"],"account-a");
                        assert_eq!(params["provider"],"openai");
                        assert_eq!(params["client_key_id"],"test-key");
                        let sent: Value=serde_json::from_slice(input).unwrap();
                        assert_eq!(sent["input"],"生成鹈鹕动画");
                        assert_eq!(sent["stream"],true);
                        if expected_error == Some(502) {
                            return Err(PluginFault::new(ErrorCode::Upstream,"mock A unavailable"));
                        }
                        Ok((json!({"request_id":"gateway-test-1","stream":"stream-a"}),Vec::new()))
                    }
                    "host.model.stream_read" => {
                        reads+=1;
                        assert_eq!(params["stream"],"stream-a");
                        assert_eq!(params["maximum_bytes"],1024*1024);
                        if expected_error == Some(429) {
                            let mut fault=PluginFault::new(ErrorCode::Upstream,"secret upstream");
                            fault.http_status=Some(429);
                            fault.details=Some(json!({"provider":{"retry_after_ms":2500}}));
                            return Err(fault);
                        }
                        if reads == 3 {
                            return Ok((json!({"events":0,"end":true}),Vec::new()));
                        }
                        // Two batches together exceed the host's 1 MiB buffered limit.
                        // Only public text deltas, never reasoning content, are retained.
                        let mut events=vec![
                            ExecutionEvent::canonical(CanonicalEvent::ReasoningDelta{index:0,text:"r".repeat(550_000)}),
                            ExecutionEvent::canonical(CanonicalEvent::TextDelta{index:0,text:if reads==1 {"<svg".into()} else {"/>".into()}}),
                        ];
                        if reads == 2 {
                            events.push(ExecutionEvent::canonical(CanonicalEvent::Completed{id:"resp".into(),model:None,reason:FinishReason::Stop}));
                        }
                        Ok((json!({"events":events.len(),"end":false}),ModelEventBatch{events}.encode().unwrap()))
                    }
                    "host.model.stream_close" => {
                        assert_eq!(expected_error,Some(429));
                        assert_eq!(params["stream"],"stream-a");
                        Ok((json!({}),Vec::new()))
                    }
                    _ => panic!("unexpected callback: {method}"),
                }
            }).await;
        let _ = self::result(&reconcile);
        let again = peer
            .call_with(
                "plugin.reconcile",
                Stage::Maintenance,
                json!({}),
                Vec::new(),
                |_, _, _| panic!("maintenance must not replay jobs"),
            )
            .await;
        let _ = self::result(&again);
        assert_eq!(requests, 1);
        let (status, result) = peer
            .api(
                "POST",
                "api/pelican-status",
                Some(json!({"job_id":job_id})),
                |_, _, _| panic!("status must not spend tokens"),
            )
            .await;
        assert_eq!(status, 200);
        if let Some(expected_error) = expected_error {
            assert_eq!(result["state"], "failed");
            assert_eq!(result["status"], expected_error);
            assert!(result.get("result").is_none());
            if expected_error == 429 {
                let error = result["error"].as_str().unwrap();
                assert!(error.contains("上游返回 HTTP 429"));
                assert!(error.contains("3 秒"));
                assert!(!error.contains("secret upstream"));
            }
        } else {
            assert_eq!(reads, 3);
            assert_eq!(result["state"], "completed");
            assert_eq!(result["result"]["html"], "<svg/>");
        }
    }
}

#[tokio::test]
async fn management_status_is_available_while_model_callback_is_pending() {
    use gateway_plugin_sdk::call::{
        host::ModelEventBatch,
        model::{CanonicalEvent, ExecutionEvent, FinishReason},
    };
    let mut peer = Peer::start().await;
    let id = "c".repeat(32);
    let (_, queued)=peer.api("POST", "api/pelican",Some(json!({"job_id":id,"account_id":"account-a","key_id":"test-key","model":"test-model","prompt":"pelican"})),|_,_,_|panic!("enqueue has no callbacks")).await;
    assert_eq!(queued["state"], "queued");
    let parent = peer
        .begin_call(
            "plugin.reconcile",
            Stage::Maintenance,
            json!({}),
            Vec::new(),
        )
        .await;
    let mut pending = None;
    for _ in 0..3 {
        let frame = peer.receive().await;
        let Message::Callback {
            id: cb,
            parent_id,
            method,
            ..
        } = frame.message
        else {
            panic!("expected callback")
        };
        assert_eq!(parent_id, parent);
        let data = match method.as_str() {
            "host.data.accounts.list" => {
                json!({"schema_version":1,"accounts":[{"account_id":"account-a","provider_id":"openai","name":"A","email":null,"group_ids":[],"enabled":true,"updated_at_ms":0}],"next_cursor":null})
            }
            "host.data.access.check" => {
                json!({"schema_version":1,"client_key_id":"test-key","accounts":[{"account_id":"account-a","allowed":true}]})
            }
            "host.model.execute_stream" => {
                pending = Some(cb);
                break;
            }
            _ => panic!("unexpected callback"),
        };
        peer.send(Frame {
            message: Message::Result {
                id: cb,
                result: json!({}),
            },
            payload: serde_json::to_vec(&data).unwrap(),
        })
        .await;
    }
    // Management polling must finish while the long callback has not completed.
    let (_, running) = peer
        .api(
            "POST",
            "api/pelican-status",
            Some(json!({"job_id":id})),
            |_, _, _| panic!("status has no side effects"),
        )
        .await;
    assert_eq!(running["state"], "running");
    let events = vec![
        ExecutionEvent::canonical(CanonicalEvent::TextDelta {
            index: 0,
            text: "<svg/>".into(),
        }),
        ExecutionEvent::canonical(CanonicalEvent::Completed {
            id: "resp".into(),
            model: None,
            reason: FinishReason::Stop,
        }),
    ];
    peer.send(Frame {
        message: Message::Result {
            id: pending.expect("model callback"),
            result: json!({"request_id":"test-long","stream":"test-long-stream"}),
        },
        payload: Vec::new(),
    })
    .await;
    for page in 0..2 {
        let frame = peer.receive().await;
        let Message::Callback {
            id: cb,
            parent_id,
            method,
            params,
        } = frame.message
        else {
            panic!("expected stream reader");
        };
        assert_eq!(parent_id, parent);
        assert_eq!(method, "host.model.stream_read");
        assert_eq!(params["stream"], "test-long-stream");
        let (events_count, payload) = if page == 0 {
            (
                2,
                ModelEventBatch {
                    events: events.clone(),
                }
                .encode()
                .unwrap(),
            )
        } else {
            (0, Vec::new())
        };
        peer.send(Frame {
            message: Message::Result {
                id: cb,
                result: json!({"events":events_count, "end":page == 1}),
            },
            payload,
        })
        .await;
    }
    let frame = peer.receive().await;
    assert!(matches!(frame.message,Message::Result{id,..} if id==parent));
    let (_, complete) = peer
        .api(
            "POST",
            "api/pelican-status",
            Some(json!({"job_id":id})),
            |_, _, _| panic!("status has no side effects"),
        )
        .await;
    assert_eq!(complete["state"], "completed");
    assert_eq!(complete["result"]["request_id"], "test-long");
    let (_, history) = peer
        .api("GET", "api/history", None, |_, _, _| {
            panic!("history cannot spend tokens")
        })
        .await;
    assert_eq!(history["total"], 1);
    assert_eq!(history["records"][0]["model"], "test-model");
    assert_eq!(history["records"][0]["account_id"], "account-a");
    assert_eq!(history["records"][0]["key_id"], "test-key");
    assert!(history["records"][0]["result"].get("html").is_none());
    let (_, detail) = peer
        .api(
            "POST",
            "api/history-detail",
            Some(json!({"id":id})),
            |_, _, _| panic!("history cannot spend tokens"),
        )
        .await;
    assert_eq!(detail["record"]["result"]["html"], "<svg/>");
    for (path, disposition) in [
        ("api/html-preview", "inline"),
        ("api/html-download", "attachment"),
    ] {
        let reply = peer
            .call_with(
                "management.handle",
                Stage::Management,
                json!({"method":"GET","path":path,"query":format!("id={id}"),"content_type":null}),
                Vec::new(),
                |_, _, _| panic!("preview cannot spend tokens"),
            )
            .await;
        let meta = result(&reply);
        assert_eq!(meta["status"], 200);
        assert_eq!(meta["content_type"], "text/html; charset=utf-8");
        assert_eq!(reply.payload, b"<svg/>");
        let response: gateway_plugin_sdk::call::management::ManagementResponse =
            serde_json::from_value(meta.clone()).unwrap();
        let headers: std::collections::BTreeMap<_, _> = response
            .headers
            .into_iter()
            .map(|h| (h.name, String::from_utf8(h.value).unwrap()))
            .collect();
        assert!(headers["content-disposition"].starts_with(disposition));
        assert!(headers["content-security-policy"].contains("sandbox allow-scripts"));
        assert!(!headers["content-security-policy"].contains("allow-same-origin"));
    }
    let (_, deleted) = peer
        .api(
            "POST",
            "api/history-delete",
            Some(json!({"id":id})),
            |_, _, _| panic!("delete cannot spend tokens"),
        )
        .await;
    assert_eq!(deleted["deleted"], true);
    let (_, history) = peer
        .api("GET", "api/history", None, |_, _, _| {
            panic!("history cannot spend tokens")
        })
        .await;
    assert_eq!(history["total"], 0);
}
