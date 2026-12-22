//! Returns behavioral similarity to the published reference bank, not model identity.
//! Only challenge prompts go to the caller. This module sends no model replies or credentials.
use lmfpd::{Challenge, Decision, Detector, LoadOptions, Output};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

const DATA_URL: &str = "https://lm.ikale.io/data/";
const MANIFEST_LIMIT: usize = 256 * 1024;
const COMPRESSED_LIMIT: usize = 32 * 1024 * 1024;
const DETECTOR_LIMIT: usize = 64 * 1024 * 1024;
const MAX_PARTS: usize = 8;
const MAX_REPLY: usize = 128 * 1024;
const DETECTOR: &str = "shared_detector.bin";
const SDK_VERSION: &str = "0.4.0";

static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .proxy(ureq::Proxy::try_from_env())
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
});

#[derive(Debug)]
struct Bundle {
    sha256: String,
    parts: Vec<String>,
    bytes: usize,
}

#[derive(Debug)]
enum UpdateError {
    Offline,
    Incompatible,
    Invalid,
}

impl UpdateError {
    fn label(&self) -> &'static str {
        match self {
            Self::Offline => "reference_source_unavailable",
            Self::Incompatible => "reference_incompatible_with_sdk",
            Self::Invalid => "reference_update_failed_validation",
        }
    }
}

fn manifest(raw: &[u8]) -> Result<Bundle, UpdateError> {
    let value: Value = serde_json::from_slice(raw).map_err(|_| UpdateError::Invalid)?;
    if value["schema"] != "lmfpd-data-v1" || value["detector_schema"] != "shared-detector-v2" {
        return Err(UpdateError::Incompatible);
    }

    let file = &value["files"][DETECTOR];
    let sha256 = file["sha256"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(UpdateError::Invalid)?
        .to_ascii_lowercase();
    let bytes = file["bytes"]
        .as_u64()
        .filter(|&n| n > 0 && n <= COMPRESSED_LIMIT as u64)
        .ok_or(UpdateError::Invalid)? as usize;
    let set = file["parts"]
        .as_array()
        .filter(|list| !list.is_empty() && list.len() <= MAX_PARTS)
        .ok_or(UpdateError::Invalid)?;
    let mut parts = Vec::with_capacity(set.len());
    for (index, item) in set.iter().enumerate() {
        let name = item.as_str().ok_or(UpdateError::Invalid)?;
        let suffix = format!(".{index}.zst");
        let marker = name
            .strip_prefix("shared_detector.bin.")
            .and_then(|s| s.strip_suffix(&suffix))
            .filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or(UpdateError::Invalid)?;
        if parts.first().is_some_and(|item: &String| {
            !item.starts_with(&format!("shared_detector.bin.{marker}."))
        }) {
            return Err(UpdateError::Invalid);
        }
        parts.push(name.to_owned());
    }
    Ok(Bundle {
        sha256,
        parts,
        bytes,
    })
}

fn download(url_suffix: &str, max: usize, timeout: Duration) -> Result<Vec<u8>, UpdateError> {
    let mut response = AGENT
        .get(&format!("{DATA_URL}{url_suffix}"))
        .config()
        .timeout_global(Some(timeout))
        .build()
        .call()
        .map_err(|_| UpdateError::Offline)?;
    if !response.status().is_success() {
        return Err(UpdateError::Offline);
    }
    response
        .body_mut()
        .with_config()
        .limit(max as u64)
        .read_to_vec()
        .map_err(|_| UpdateError::Invalid)
}

fn valid_digest(bytes: &[u8], digest: &str) -> bool {
    format!("{:x}", Sha256::digest(bytes)) == digest
}

struct Snapshot {
    detector: Detector,
    sha256: String,
}

fn decode_snapshot(raw: &[u8], detector: &[u8], parsed: &Bundle) -> Result<Snapshot, UpdateError> {
    if detector.len() > DETECTOR_LIMIT || !valid_digest(detector, &parsed.sha256) {
        return Err(UpdateError::Invalid);
    }
    // The official compact manifest contains the bank metadata needed by lmfpd.
    // Load via the public offline directory interface so no SDK network fallback occurs.
    let scratch = tempfile::tempdir().map_err(|_| UpdateError::Invalid)?;
    fs::write(scratch.path().join("unified_bank.json"), raw).map_err(|_| UpdateError::Invalid)?;
    fs::write(scratch.path().join(DETECTOR), detector).map_err(|_| UpdateError::Invalid)?;
    let options = LoadOptions {
        sources: vec![scratch.path().to_string_lossy().into_owned()],
        cache: scratch.path().join("unused"),
        ttl: 0.0,
    };
    Ok(Snapshot {
        detector: Detector::load(&options).map_err(|_| UpdateError::Incompatible)?,
        sha256: parsed.sha256.clone(),
    })
}

fn cache_load(path: &Path) -> Result<Snapshot, UpdateError> {
    let limit = 4 + MANIFEST_LIMIT + DETECTOR_LIMIT;
    let mut data = Vec::new();
    File::open(path)
        .map_err(|_| UpdateError::Invalid)?
        .take((limit + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|_| UpdateError::Invalid)?;
    if data.len() > limit {
        return Err(UpdateError::Invalid);
    }
    let length = u32::from_le_bytes(
        data.get(..4)
            .and_then(|s| s.try_into().ok())
            .ok_or(UpdateError::Invalid)?,
    ) as usize;
    if length == 0 || length > MANIFEST_LIMIT {
        return Err(UpdateError::Invalid);
    }
    let raw = data.get(4..4 + length).ok_or(UpdateError::Invalid)?;
    let detector = data.get(4 + length..).ok_or(UpdateError::Invalid)?;
    decode_snapshot(raw, detector, &manifest(raw)?)
}

fn cache_store(path: &Path, raw: &[u8], detector: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&(raw.len() as u32).to_le_bytes())?;
    file.write_all(raw)?;
    file.write_all(detector)?;
    file.as_file_mut().sync_all()?;
    file.persist(path).map_err(|err| err.error)?;
    Ok(())
}

fn download_snapshot(raw: &[u8], parsed: &Bundle) -> Result<(Snapshot, Vec<u8>), UpdateError> {
    let mut compressed = Vec::with_capacity(parsed.bytes);
    for part in &parsed.parts {
        let remaining = parsed.bytes.saturating_sub(compressed.len());
        if remaining == 0 {
            return Err(UpdateError::Invalid);
        }
        compressed.extend(download(
            &format!("chunks/{part}"),
            remaining,
            Duration::from_secs(8),
        )?);
    }
    if compressed.len() != parsed.bytes {
        return Err(UpdateError::Invalid);
    }
    let mut detector = Vec::new();
    ruzstd::decoding::StreamingDecoder::new_with_max_window_size(
        compressed.as_slice(),
        DETECTOR_LIMIT as u64,
    )
    .map_err(|_| UpdateError::Invalid)?
    .take((DETECTOR_LIMIT + 1) as u64)
    .read_to_end(&mut detector)
    .map_err(|_| UpdateError::Invalid)?;
    let snapshot = decode_snapshot(raw, &detector, parsed)?;
    Ok((snapshot, detector))
}

/// Blocking bank loader. Use from a blocking worker in an async plugin.
pub struct Bank {
    cache: PathBuf,
    snapshot: Mutex<Option<Arc<Snapshot>>>,
}

impl Bank {
    pub fn new(cache: PathBuf) -> Self {
        Self {
            cache,
            snapshot: Mutex::new(None),
        }
    }

    pub fn load(&self) -> Result<Round, String> {
        // Serializes refreshes only; the returned Arc pins a bank for that one round
        // without holding any lock through the actual model calls or scoring.
        let mut current = self
            .snapshot
            .lock()
            .map_err(|_| "指纹库状态不可用".to_string())?;
        if current.is_none() {
            *current = cache_load(&self.cache).ok().map(Arc::new);
        }
        let update = (|| {
            let raw = download("bundle.json", MANIFEST_LIMIT, Duration::from_secs(5))?;
            let parsed = manifest(&raw)?;
            if let Some(saved) = current.as_ref().filter(|s| s.sha256 == parsed.sha256) {
                return Ok::<_, UpdateError>((Arc::clone(saved), None));
            }
            let (next, detector) = download_snapshot(&raw, &parsed)?;
            let persist_warning = cache_store(&self.cache, &raw, &detector)
                .err()
                .map(|_| "reference_cache_write_failed");
            let next = Arc::new(next);
            *current = Some(Arc::clone(&next));
            Ok((next, persist_warning))
        })();
        match update {
            Ok((snapshot, warning)) => Ok(Round {
                snapshot,
                data_status: "current",
                warning,
            }),
            Err(error) => current
                .as_ref()
                .map(|snapshot| Round {
                    snapshot: Arc::clone(snapshot),
                    data_status: "cached",
                    warning: Some(error.label()),
                })
                .ok_or_else(|| format!("指纹库暂不可用，没有通过校验的缓存（{}）", error.label())),
        }
    }
}

pub struct Round {
    snapshot: Arc<Snapshot>,
    data_status: &'static str,
    warning: Option<&'static str>,
}

pub fn challenges() -> Result<Vec<Challenge>, String> {
    lmfpd::generate_challenges(3).map_err(|error| error.to_string())
}

impl Round {
    pub fn score(&self, outputs: &[Output]) -> Result<Value, String> {
        if outputs.iter().any(|out| out.text.len() > MAX_REPLY) {
            return Err("指纹采样回答超过大小限制".into());
        }
        let result = (!outputs.is_empty())
            .then(|| self.snapshot.detector.analyze(outputs, true))
            .transpose()
            .map_err(|error| error.to_string())?;
        // Conservative UI cut-off; even a confidence above this cut-off is relative
        // to known references, not evidence establishing the real model's identity.
        let confidence = result.as_ref().and_then(|r| r.probability);
        let credible_ranking = result.as_ref().is_some_and(|r| {
            r.decision == Decision::Scored && confidence.is_some_and(|p| p >= 0.5)
        });
        let prediction = result
            .as_ref()
            .filter(|_| credible_ranking)
            .map(|r| r.prediction.as_str());
        let candidates: Vec<_> = result
            .iter()
            .flat_map(|r| r.results.iter().take(3))
            .map(|entry| {
                json!({
                    "model": entry.model, "score": entry.score, "probability": entry.probability,
                })
            })
            .collect();
        let valid_samples = result.as_ref().map_or(0, |r| r.used_outputs);
        let decision = if credible_ranking {
            "scored"
        } else {
            "inconclusive"
        };
        let reason = if valid_samples < 3 {
            Some("需要三条有效样本")
        } else if result
            .as_ref()
            .is_some_and(|r| r.decision == Decision::NotModel)
        {
            Some("回答分布与参考库中的模型回答差异过大")
        } else if !credible_ranking {
            Some("参考库匹配证据不足")
        } else {
            None
        };
        Ok(json!({
            "prediction": prediction,
            "candidates": candidates,
            "valid_samples": valid_samples,
            "decision": decision,
            "reason": reason,
            "probability": confidence,
            "probability_scope": "reference-closed-set",
            "data_version": self.snapshot.sha256,
            "data_built_at": self.snapshot.detector.built_at(),
            "data_status": self.data_status,
            "data_warning": self.warning,
            "sdk_version": SDK_VERSION,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo(part: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema":"lmfpd-data-v1","detector_schema":"shared-detector-v2",
            "files": { "shared_detector.bin": {
                "parts":[part], "bytes":18, "sha256":"0".repeat(64),
            }},
        }))
        .unwrap()
    }

    #[test]
    fn valid_manifest_and_wrong_schema() {
        let raw = demo("shared_detector.bin.85cf3d85c3dd38b5.0.zst");
        assert_eq!(manifest(&raw).unwrap().bytes, 18);
        let newer = String::from_utf8(raw)
            .unwrap()
            .replace("shared-detector-v2", "shared-detector-v3");
        assert!(matches!(
            manifest(newer.as_bytes()),
            Err(UpdateError::Incompatible)
        ));
    }

    #[test]
    fn part_paths_cannot_escape_the_chunks_prefix() {
        for part in [
            "../bundle.json",
            "https://bad.example/z.zst",
            "shared_detector.bin.85cf3d85c3dd38b5.2.zst",
        ] {
            assert!(matches!(manifest(&demo(part)), Err(UpdateError::Invalid)));
        }
    }

    #[test]
    fn digest_rejects_changed_detector_bytes() {
        let declared = format!("{:x}", Sha256::digest(b"detector"));
        assert!(valid_digest(b"detector", &declared));
        assert!(!valid_digest(b"changed", &declared));
    }

    #[test]
    fn malformed_disk_cache_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bank.bin");
        fs::write(&path, u32::MAX.to_le_bytes()).unwrap();
        assert!(matches!(cache_load(&path), Err(UpdateError::Invalid)));
    }

    #[test]
    fn three_challenges_keep_their_expected_counts() {
        let round = challenges().unwrap();
        assert_eq!(round.len(), 3);
        assert!(
            round
                .iter()
                .all(|challenge| (292..=332).contains(&challenge.expected_count))
        );
    }
}
