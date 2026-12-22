//! User-initiated long model jobs. The host's supervised maintenance call owns
//! the model callback, so short management requests can poll without cancelling it.
//! At most one job in memory; terminal and pending metadata are durable.
use super::{ApiResult, App, RunInput, api_error, gateway, history, identifier};
use gateway_plugin_sdk::client::HostClient;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::OwnedSemaphorePermit;

const JOB_TIMEOUT: Duration = Duration::from_secs(600);
const QUEUE_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StatusInput {
    job_id: String,
}

pub(super) struct Job {
    id: String,
    state: State,
}
enum State {
    Queued {
        input: RunInput,
        queued_at: Instant,
        permit: OwnedSemaphorePermit,
    },
    Running,
    Finished(ApiResult<Value>),
}
impl Job {
    fn expire_queue(&mut self, history: &history::History) {
        if matches!(&self.state, State::Queued{queued_at,..} if queued_at.elapsed() >= QUEUE_TIMEOUT)
        {
            let result = Err(api_error(504, "后台工作未及时启动，未发送模型请求"));
            let stored = history.finish(&self.id, &result);
            self.state = State::Finished(stored.and(result));
        }
    }
    fn view(&self) -> Value {
        match &self.state {
            State::Queued { .. } => json!({"state":"queued"}),
            State::Running => json!({"state":"running"}),
            State::Finished(Ok(result)) => json!({"state":"completed","result":result}),
            State::Finished(Err((status, error))) => {
                json!({"state":"failed","status":status,"error":error})
            }
        }
    }
}
pub(super) fn enqueue(app: &App, input: RunInput) -> ApiResult<Value> {
    identifier(&input.key_id)?;
    identifier(&input.account_id)?;
    identifier(&input.model)?;
    let id = input
        .job_id
        .as_deref()
        .ok_or_else(|| api_error(400, "请刷新插件页面后再开始评测"))?
        .to_owned();
    history::valid_id(&id)?;
    input
        .prompt
        .as_deref()
        .filter(|s| !s.trim().is_empty() && s.len() <= 16_000)
        .ok_or_else(|| api_error(400, "请输入不超过 16 KB 的提示词"))?;
    let mut slot = app
        .pelican
        .lock()
        .map_err(|_| api_error(503, "任务状态不可用"))?;
    if let Some(job) = slot.as_mut() {
        job.expire_queue(&app.history);
    }
    if let Some(job) = slot.as_ref().filter(|j| j.id == id) {
        return Ok(job.view()); // same click is never executed again
    }
    if let Some(record) = app.history.get(&id)? {
        return Ok(record.job_view());
    }
    let permit = Arc::clone(&app.runs)
        .try_acquire_owned()
        .map_err(|_| api_error(409, "已有一轮评测进行中，请稍候"))?;
    app.history.begin(&id, "pelican", &input, "queued")?;
    *slot = Some(Job {
        id,
        state: State::Queued {
            input,
            queued_at: Instant::now(),
            permit,
        },
    });
    Ok(json!({"state":"queued"}))
}
pub(super) fn status(app: &App, input: StatusInput) -> ApiResult<Value> {
    history::valid_id(&input.job_id)?;
    let mut slot = app
        .pelican
        .lock()
        .map_err(|_| api_error(503, "任务状态不可用"))?;
    if let Some(job) = slot.as_mut() {
        job.expire_queue(&app.history);
    }
    if let Some(job) = slot.as_ref().filter(|j| j.id == input.job_id) {
        return Ok(job.view());
    }
    app.history
        .get(&input.job_id)?
        .map(|r| r.job_view())
        .ok_or_else(|| {
            api_error(
                404,
                "找不到该评测任务；若插件曾重启，请先查询模型调用记录，不要直接重试",
            )
        })
}
pub(super) fn forget(app: &App, id: &str) {
    if let Ok(mut slot) = app.pelican.lock() {
        if slot
            .as_ref()
            .is_some_and(|job| job.id == id && matches!(job.state, State::Finished(_)))
        {
            *slot = None;
        }
    }
}
struct RunningGuard {
    app: Arc<App>,
    id: String,
    _permit: OwnedSemaphorePermit,
}
impl RunningGuard {
    fn finish(&self, result: ApiResult<Value>) {
        if let Ok(mut slot) = self.app.pelican.lock() {
            if let Some(job) = slot
                .as_mut()
                .filter(|j| j.id == self.id && matches!(j.state, State::Running))
            {
                let stored = self.app.history.finish(&self.id, &result);
                job.state = State::Finished(stored.and(result));
            }
        }
    }
}
impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.finish(Err(api_error(
            499,
            "后台调用中断，结果未知；请先查询模型调用记录再决定是否重试",
        )));
    }
}
fn take_job(app: &Arc<App>) -> Option<(RunInput, RunningGuard)> {
    let mut slot = app.pelican.lock().ok()?;
    let job = slot.as_mut()?;
    if !matches!(job.state, State::Queued { .. }) {
        return None;
    }
    let State::Queued {
        input,
        queued_at,
        permit,
    } = std::mem::replace(&mut job.state, State::Running)
    else {
        unreachable!()
    };
    if queued_at.elapsed() >= QUEUE_TIMEOUT {
        let result = Err(api_error(504, "后台工作未及时启动，未发送模型请求"));
        job.state = State::Finished(app.history.finish(&job.id, &result).and(result));
        return None;
    }
    if let Err(error) = app.history.running(&job.id) {
        let result = Err(error);
        let _ = app.history.finish(&job.id, &result);
        job.state = State::Finished(result);
        return None;
    }
    Some((
        input,
        RunningGuard {
            app: Arc::clone(app),
            id: job.id.clone(),
            _permit: permit,
        },
    ))
}
pub(super) async fn reconcile(app: Arc<App>, host: &HostClient) {
    let Some((input, guard)) = take_job(&app) else {
        return;
    };
    let start = Instant::now();
    let result = tokio::time::timeout(JOB_TIMEOUT, async {
        let provider = gateway::authorize_target(host, &input).await?;
        let prompt = input.prompt.as_deref().ok_or_else(|| api_error(400, "提示词缺失"))?;
        let response = gateway::generate_pelican(host, &input, &provider, prompt, 8192).await?;
        Ok(json!({"html":response.text,"model":input.model,"reported_model":response.model,
            "request_id":response.request_id,"usage":response.usage,"elapsed_ms":start.elapsed().as_millis()}))
    }).await.unwrap_or_else(|_| Err(api_error(504,"鹈鹕测试超过 10 分钟，已结束等待；请先查询模型调用记录再决定是否重试")));
    guard.finish(result);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app() -> (tempfile::TempDir, Arc<App>) {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("unused-pelican-test");
        let app = Arc::new(App {
            history: history::History::new(cache.with_file_name("history")),
            bank: Arc::new(crate::fingerprint::Bank::new(cache)),
            runs: Arc::new(tokio::sync::Semaphore::new(1)),
            pelican: std::sync::Mutex::new(None),
        });
        (directory, app)
    }
    fn input(id: &str) -> RunInput {
        RunInput {
            key_id: "key".into(),
            account_id: "a".into(),
            model: "m".into(),
            prompt: Some("pelican".into()),
            job_id: Some(id.into()),
            account_name: None,
            key_name: None,
        }
    }
    #[test]
    fn interrupted_worker_records_unknown_and_never_replays() {
        let (_directory, app) = app();
        let id = "a".repeat(32);
        enqueue(&app, input(&id)).unwrap();
        let (_, guard) = take_job(&app).unwrap();
        assert_eq!(
            status(&app, StatusInput { job_id: id.clone() }).unwrap()["state"],
            "running"
        );
        assert!(take_job(&app).is_none());
        assert_eq!(enqueue(&app, input(&"b".repeat(32))).unwrap_err().0, 409);
        drop(guard);
        let state = status(&app, StatusInput { job_id: id }).unwrap();
        assert_eq!(state["state"], "failed");
        assert_eq!(state["status"], 499);
        assert!(take_job(&app).is_none());
        assert_eq!(app.runs.available_permits(), 1);
    }
    #[test]
    fn expired_queue_never_dispatches_and_releases_permit() {
        let (_directory, app) = app();
        let id = "a".repeat(32);
        enqueue(&app, input(&id)).unwrap();
        {
            let mut slot = app.pelican.lock().unwrap();
            let State::Queued { queued_at, .. } = &mut slot.as_mut().unwrap().state else {
                panic!()
            };
            *queued_at = Instant::now() - QUEUE_TIMEOUT - Duration::from_secs(1);
        }
        assert!(take_job(&app).is_none());
        let state = status(&app, StatusInput { job_id: id }).unwrap();
        assert_eq!(state["state"], "failed");
        assert!(state["error"].as_str().unwrap().contains("未发送模型请求"));
        assert_eq!(app.runs.available_permits(), 1);
    }
}
