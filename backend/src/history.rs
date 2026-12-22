//! Durable administrator-only history. The host extracts each artifact into a
//! disposable plugin-* directory; keep records beside, never inside, that directory.
use super::{ApiResult, RunInput, api_error};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
const PAGE_SIZE: usize = 50;
const MAX_RECORDS: usize = 10_000;
const MAX_RECORD_BYTES: usize = 512 * 1024;
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub fn new_id() -> String {
    format!(
        "{:016x}{:08x}{:08x}",
        now(),
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed) as u32
    )
}
pub fn valid_id(id: &str) -> ApiResult<()> {
    if id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(api_error(400, "评测任务标识无效，请刷新插件页面"))
    }
}
fn storage_error() -> (u16, String) {
    api_error(
        507,
        "评测历史存储不可用，请检查 Docker 数据目录的权限/空间；不要直接重试模型请求",
    )
}
fn name(value: &Option<String>, id: &str) -> String {
    value
        .as_ref()
        .filter(|s| !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
        .cloned()
        .unwrap_or_else(|| id.to_owned())
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub created_at: u64,
    account_id: String,
    account_name: String,
    key_id: String,
    key_name: String,
    model: String,
    kind: String,
    pub state: String,
    prompt: Option<String>,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub status: Option<u16>,
    owner: String,
}

impl Record {
    fn active(&self) -> bool {
        matches!(self.state.as_str(), "queued" | "running")
    }
    pub fn job_view(&self) -> Value {
        json!({"state":self.state,"result":self.result,"error":self.error,"status":self.status})
    }
    fn public(&self, detail: bool) -> Value {
        let mut value = serde_json::to_value(self).expect("serializable history");
        let object = value.as_object_mut().unwrap();
        object.remove("owner");
        if !detail {
            object.remove("prompt");
            if let Some(result) = object.get_mut("result").and_then(Value::as_object_mut) {
                result.remove("html");
                result.remove("sample_errors");
            }
        }
        value
    }
}

pub struct History {
    directory: PathBuf,
    owner: String,
    lock: Mutex<()>,
}
impl History {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            owner: new_id(),
            lock: Mutex::new(()),
        }
    }
    fn path(&self, id: &str) -> ApiResult<PathBuf> {
        valid_id(id)?;
        Ok(self.directory.join(format!("{id}.json")))
    }
    fn prepare(&self) -> ApiResult<()> {
        if !self.directory.exists() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(&self.directory)
                .map_err(|_| storage_error())?;
        }
        Ok(())
    }
    fn read(&self, path: &Path) -> ApiResult<Option<Record>> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(storage_error()),
        };
        if !metadata.is_file() || metadata.len() > MAX_RECORD_BYTES as u64 {
            return Err(storage_error());
        }
        let bytes = fs::read(path).map_err(|_| storage_error())?;
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| storage_error())
    }
    fn write(&self, record: &Record) -> ApiResult<()> {
        let bytes = serde_json::to_vec(record).map_err(|_| storage_error())?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(storage_error());
        }
        let mut temp =
            tempfile::NamedTempFile::new_in(&self.directory).map_err(|_| storage_error())?;
        temp.write_all(&bytes)
            .and_then(|_| temp.as_file().sync_all())
            .map_err(|_| storage_error())?;
        temp.persist(self.path(&record.id)?)
            .map_err(|_| storage_error())?;
        // Make the rename durable as well as the file data.
        #[cfg(unix)]
        fs::File::open(&self.directory)
            .and_then(|f| f.sync_all())
            .map_err(|_| storage_error())?;
        Ok(())
    }
    fn entries(&self) -> ApiResult<Vec<(PathBuf, SystemTime)>> {
        self.prepare()?;
        fs::read_dir(&self.directory)
            .map_err(|_| storage_error())?
            .filter_map(|e| {
                let e = match e {
                    Ok(e) => e,
                    Err(_) => return Some(Err(storage_error())),
                };
                let path = e.path();
                let valid = path.extension().and_then(|s| s.to_str()) == Some("json")
                    && path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|id| valid_id(id).is_ok());
                if !valid {
                    return None;
                }
                Some(
                    e.metadata()
                        .and_then(|m| m.modified())
                        .map(|time| (path, time))
                        .map_err(|_| storage_error()),
                )
            })
            .collect()
    }
    fn normalize(&self, mut record: Record) -> Record {
        // A previous process may have been terminated after dispatch. Never
        // replay unknown jobs automatically, but keep their identity visible.
        if record.active()
            && (record.owner != self.owner || now().saturating_sub(record.created_at) >= 720_000)
        {
            record.state = "failed".into();
            record.error = Some("插件曾重启，评测结果未知；请先查询模型调用记录".into());
            record.status = Some(499);
        }
        record
    }
    pub fn get(&self, id: &str) -> ApiResult<Option<Record>> {
        let _lock = self.lock.lock().map_err(|_| storage_error())?;
        Ok(self.read(&self.path(id)?)?.map(|r| self.normalize(r)))
    }
    pub fn begin(&self, id: &str, kind: &str, input: &RunInput, state: &str) -> ApiResult<()> {
        let _lock = self.lock.lock().map_err(|_| storage_error())?;
        self.prepare()?;
        if self.read(&self.path(id)?)?.is_some() {
            return Err(api_error(409, "该评测已存在，请查看历史记录"));
        }
        if self.entries()?.len() >= MAX_RECORDS {
            return Err(api_error(507, "评测历史已达 10000 条，请手动删除后再测试"));
        }
        self.write(&Record {
            id: id.into(),
            created_at: now(),
            account_id: input.account_id.clone(),
            account_name: name(&input.account_name, &input.account_id),
            key_id: input.key_id.clone(),
            key_name: name(&input.key_name, &input.key_id),
            model: input.model.clone(),
            kind: kind.into(),
            state: state.into(),
            prompt: input.prompt.clone(),
            result: None,
            error: None,
            status: None,
            owner: self.owner.clone(),
        })
    }
    pub fn running(&self, id: &str) -> ApiResult<()> {
        let _lock = self.lock.lock().map_err(|_| storage_error())?;
        let mut r = self.read(&self.path(id)?)?.ok_or_else(storage_error)?;
        r.state = "running".into();
        self.write(&r)
    }
    pub fn finish(&self, id: &str, result: &ApiResult<Value>) -> ApiResult<()> {
        let _lock = self.lock.lock().map_err(|_| storage_error())?;
        let Some(mut r) = self.read(&self.path(id)?)? else {
            return Ok(());
        };
        if !r.active() || r.owner != self.owner {
            return Ok(());
        }
        match result {
            Ok(value) => {
                r.state = if r.kind == "fingerprint"
                    && (value["valid_samples"].as_u64().unwrap_or(0) < 3
                        || value["sample_errors"]
                            .as_array()
                            .is_some_and(|e| !e.is_empty()))
                {
                    "partial"
                } else {
                    "completed"
                }
                .into();
                r.result = Some(value.clone());
            }
            Err((status, message)) => {
                r.state = "failed".into();
                r.status = Some(*status);
                r.error = Some(message.clone());
            }
        }
        self.write(&r)
    }
    pub fn list(&self, offset: usize) -> ApiResult<Value> {
        let _lock = self.lock.lock().map_err(|_| storage_error())?;
        let mut entries = self.entries()?;
        entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        let total = entries.len();
        let mut records = Vec::new();
        for (path, _) in entries.into_iter().skip(offset).take(PAGE_SIZE) {
            if let Some(r) = self.read(&path)? {
                records.push(self.normalize(r).public(false));
            }
        }
        Ok(json!({"records":records,"total":total,"offset":offset,"limit":PAGE_SIZE}))
    }
    pub fn detail(&self, id: &str) -> ApiResult<Value> {
        self.get(id)?
            .map(|r| json!({"record":r.public(true)}))
            .ok_or_else(|| api_error(404, "评测记录不存在或已删除"))
    }
    pub fn delete(&self, id: &str) -> ApiResult<Value> {
        let _lock = self.lock.lock().map_err(|_| storage_error())?;
        let path = self.path(id)?;
        let Some(r) = self.read(&path)? else {
            return Ok(json!({"deleted":true}));
        };
        if r.active() && now().saturating_sub(r.created_at) < 720_000 {
            return Err(api_error(409, "评测仍可能在执行，请稍后再删除"));
        }
        fs::remove_file(path).map_err(|_| storage_error())?;
        #[cfg(unix)]
        fs::File::open(&self.directory)
            .and_then(|f| f.sync_all())
            .map_err(|_| storage_error())?;
        Ok(json!({"deleted":true}))
    }
}

// Host v3.67.0: cwd is <runtime_data>/plugins/plugin-XXXXXX, env cleared.
// This sibling survives package cleanup, plugin version changes and Docker recreation.
pub fn data_directory() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd
        .file_name()
        .and_then(|v| v.to_str())
        .is_some_and(|v| v.starts_with("plugin-"))
        && cwd
            .parent()
            .and_then(Path::file_name)
            .and_then(|v| v.to_str())
            == Some("plugins")
    {
        return cwd
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("nnn149-model-check");
    }
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
        .unwrap_or(cwd)
        .join("nnn149-model-check")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdInput {
    pub id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageInput {
    pub offset: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_and_interrupted_jobs_are_visible_and_never_replayed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history");
        let history = History::new(path.clone());
        let a = "a".repeat(32);
        let b = "b".repeat(32);
        let input = RunInput {
            key_id: "key-id".into(),
            account_id: "acc-id".into(),
            model: "model".into(),
            prompt: None,
            job_id: Some(a.clone()),
            account_name: None,
            key_name: None,
        };
        history.begin(&a, "fingerprint", &input, "running").unwrap();
        history
            .finish(&a, &Err(api_error(429, "账号限流")))
            .unwrap();
        history.begin(&b, "fingerprint", &input, "running").unwrap();
        drop(history);
        let reopened = History::new(path);
        assert_eq!(reopened.get(&a).unwrap().unwrap().status, Some(429));
        let interrupted = reopened.get(&b).unwrap().unwrap();
        assert_eq!(interrupted.state, "failed");
        assert_eq!(interrupted.status, Some(499));
        assert_eq!(
            reopened
                .begin(&b, "fingerprint", &input, "running")
                .unwrap_err()
                .0,
            409
        );
    }

    #[test]
    fn persists_results_and_metadata_across_reopen_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::new(dir.path().join("history"));
        let id = "a".repeat(32);
        let input = RunInput {
            key_id: "key-id".into(),
            account_id: "acc-id".into(),
            model: "model".into(),
            prompt: Some("prompt".into()),
            job_id: Some(id.clone()),
            account_name: Some("账号 A".into()),
            key_name: Some("测试 Key".into()),
        };
        history.begin(&id, "pelican", &input, "queued").unwrap();
        assert_eq!(history.delete(&id).unwrap_err().0, 409);
        history.running(&id).unwrap();
        history
            .finish(&id, &Ok(json!({"html":"<svg/>","elapsed_ms":20})))
            .unwrap();
        drop(history);
        let history = History::new(dir.path().join("history"));
        let page = history.list(0).unwrap();
        assert_eq!(page["total"], 1);
        assert_eq!(page["records"][0]["account_name"], "账号 A");
        assert_eq!(page["records"][0]["key_name"], "测试 Key");
        assert!(page["records"][0]["result"].get("html").is_none());
        let detail = history.detail(&id).unwrap();
        assert_eq!(detail["record"]["result"]["html"], "<svg/>");
        assert_eq!(detail["record"]["prompt"], "prompt");
        assert!(history.detail("../secret").is_err());
        history.delete(&id).unwrap();
        assert_eq!(
            History::new(dir.path().join("history")).list(0).unwrap()["total"],
            0
        );
    }
}
