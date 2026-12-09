use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use tauri::ipc::{InvokeBody, Request};
use tauri::State;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

const STAGE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const FILE_HEADER: &str = "x-termix-drop-file";

struct StageEntry {
    root: PathBuf,
}

struct FileEntry {
    stage_id: String,
    path: PathBuf,
}

#[derive(Default)]
pub struct DropStage {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    stages: HashMap<String, StageEntry>,
    files: HashMap<String, FileEntry>,
}

impl DropStage {
    pub fn new() -> Self {
        let state = Self::default();
        state.sweep_stale();
        state
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn staging_root() -> PathBuf {
        std::env::temp_dir().join("termix-drop-staging")
    }

    fn begin(&self) -> Result<String, String> {
        let id = Uuid::new_v4().to_string();
        let root = Self::staging_root().join(&id);
        fs::create_dir_all(&root).map_err(|e| format!("create staging dir failed: {e}"))?;
        self.lock().stages.insert(id.clone(), StageEntry { root });
        Ok(id)
    }

    fn stage_root(&self, stage_id: &str) -> Result<PathBuf, String> {
        self.lock()
            .stages
            .get(stage_id)
            .map(|stage| stage.root.clone())
            .ok_or_else(|| "drop stage not found".to_string())
    }

    fn ensure_dir(&self, stage_id: &str, relative: &str) -> Result<(), String> {
        let root = self.stage_root(stage_id)?;
        let dir = root.join(sanitize_relative(relative)?);
        fs::create_dir_all(&dir).map_err(|e| format!("create staging dir failed: {e}"))
    }

    fn begin_file(&self, stage_id: &str, relative: &str) -> Result<String, String> {
        let root = self.stage_root(stage_id)?;
        let path = root.join(sanitize_relative(relative)?);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create staging dir failed: {e}"))?;
        }
        fs::write(&path, b"").map_err(|e| format!("create staging file failed: {e}"))?;
        let id = Uuid::new_v4().to_string();
        self.lock().files.insert(
            id.clone(),
            FileEntry {
                stage_id: stage_id.to_string(),
                path,
            },
        );
        Ok(id)
    }

    async fn write_chunk(&self, file_id: &str, bytes: &[u8]) -> Result<(), String> {
        let path = self
            .lock()
            .files
            .get(file_id)
            .map(|file| file.path.clone())
            .ok_or_else(|| "drop staging file not found".to_string())?;
        let mut file = tokio::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .await
            .map_err(|e| format!("open staging file failed: {e}"))?;
        file.write_all(bytes)
            .await
            .map_err(|e| format!("write staging file failed: {e}"))?;
        // tokio 的 File 把写入交给后台阻塞线程，flush 会等待进行中的写完成；
        // 否则 finish_file 后立即读取可能拿到截断内容。
        file.flush()
            .await
            .map_err(|e| format!("flush staging file failed: {e}"))
    }

    fn finish_file(&self, file_id: &str) -> Result<String, String> {
        let entry = self
            .lock()
            .files
            .remove(file_id)
            .ok_or_else(|| "drop staging file not found".to_string())?;
        Ok(entry.path.to_string_lossy().into_owned())
    }

    fn end(&self, stage_id: &str) -> Result<String, String> {
        self.stage_root(stage_id)
            .map(|root| root.to_string_lossy().into_owned())
    }

    fn cleanup(&self, stage_id: &str) -> Result<(), String> {
        let root = {
            let mut inner = self.lock();
            inner.files.retain(|_, file| file.stage_id != stage_id);
            inner.stages.remove(stage_id).map(|stage| stage.root)
        };
        let Some(root) = root else {
            return Ok(());
        };
        match fs::remove_dir_all(&root) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("remove staging dir failed: {e}")),
        }
    }

    fn sweep_stale(&self) {
        let Ok(entries) = fs::read_dir(Self::staging_root()) else {
            return;
        };
        let now = SystemTime::now();
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_dir() {
                continue;
            }
            let expired = meta
                .modified()
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age > STAGE_TTL);
            if expired {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

fn sanitize_relative(relative: &str) -> Result<PathBuf, String> {
    if relative.is_empty() {
        return Err("empty staging path".to_string());
    }
    let mut cleaned = PathBuf::new();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(part) => cleaned.push(part),
            _ => return Err(format!("invalid staging path: {relative}")),
        }
    }
    if cleaned.as_os_str().is_empty() {
        return Err("empty staging path".to_string());
    }
    Ok(cleaned)
}

#[tauri::command]
pub fn drop_stage_begin(state: State<'_, DropStage>) -> Result<String, String> {
    state.begin()
}

#[tauri::command]
pub fn drop_stage_ensure_dir(
    stage_id: String,
    relative_path: String,
    state: State<'_, DropStage>,
) -> Result<(), String> {
    state.ensure_dir(&stage_id, &relative_path)
}

#[tauri::command]
pub fn drop_stage_file_begin(
    stage_id: String,
    relative_path: String,
    state: State<'_, DropStage>,
) -> Result<String, String> {
    state.begin_file(&stage_id, &relative_path)
}

#[tauri::command]
pub async fn drop_stage_file_write(
    request: Request<'_>,
    state: State<'_, DropStage>,
) -> Result<(), String> {
    let file_id = request
        .headers()
        .get(FILE_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| "missing drop staging file id".to_string())?
        .to_string();
    let bytes = match request.body() {
        InvokeBody::Raw(bytes) => bytes.clone(),
        _ => return Err("expected raw drop data".to_string()),
    };
    state.write_chunk(&file_id, &bytes).await
}

#[tauri::command]
pub fn drop_stage_file_finish(
    file_id: String,
    state: State<'_, DropStage>,
) -> Result<String, String> {
    state.finish_file(&file_id)
}

#[tauri::command]
pub fn drop_stage_end(stage_id: String, state: State<'_, DropStage>) -> Result<String, String> {
    state.end(&stage_id)
}

#[tauri::command]
pub fn drop_stage_cleanup(stage_id: String, state: State<'_, DropStage>) -> Result<(), String> {
    state.cleanup(&stage_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage() -> (DropStage, String) {
        let state = DropStage::default();
        let id = state.begin().expect("begin stage");
        (state, id)
    }

    #[test]
    fn rejects_paths_that_escape_the_stage() {
        assert!(sanitize_relative("../outside").is_err());
        assert!(sanitize_relative("/absolute").is_err());
        assert!(sanitize_relative("").is_err());
        assert_eq!(
            sanitize_relative("dir/file.txt").unwrap(),
            PathBuf::from("dir").join("file.txt")
        );
    }

    #[test]
    fn writes_and_cleans_up_staged_files() {
        let (state, stage_id) = stage();
        let root = state.end(&stage_id).unwrap();
        let file_id = state.begin_file(&stage_id, "dir/readme.txt").unwrap();
        state.ensure_dir(&stage_id, "empty").unwrap();
        tauri::async_runtime::block_on(state.write_chunk(&file_id, b"hello")).unwrap();
        tauri::async_runtime::block_on(state.write_chunk(&file_id, b" world")).unwrap();
        let path = state.finish_file(&file_id).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"hello world");
        assert!(Path::new(&root).join("empty").is_dir());
        state.cleanup(&stage_id).unwrap();
        assert!(!Path::new(&root).exists());
    }

    #[test]
    fn write_chunk_is_visible_before_returning() {
        let (state, stage_id) = stage();
        let root = state.end(&stage_id).unwrap();
        let file_id = state.begin_file(&stage_id, "chunks.bin").unwrap();
        let path = Path::new(&root).join("chunks.bin");
        let mut expected = 0usize;
        for index in 0..500u32 {
            let chunk = format!("chunk-{index:04}\n").into_bytes();
            tauri::async_runtime::block_on(state.write_chunk(&file_id, &chunk)).unwrap();
            expected += chunk.len();
            assert_eq!(
                fs::metadata(&path).unwrap().len() as usize,
                expected,
                "chunk {index} not visible immediately after write_chunk returned"
            );
        }
        state.finish_file(&file_id).unwrap();
        state.cleanup(&stage_id).unwrap();
    }
}
