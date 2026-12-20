//! Explicit local simulation, not a connection to Codemao's cloud service.
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{Arc, Condvar, Mutex, MutexGuard},
};

/// KN uses `cvId`, K4 uses `cvid`. An empty field must never collapse
/// unrelated offline resources onto one backend key.
pub(crate) fn remote_id(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Number(n) if n.as_u64().is_some_and(|id| id > 0) => Some(n.to_string()),
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloudKey {
    pub project: String,
    pub variable: String,
    /// Only private variables use an identity. This is a local profile, not login.
    pub user: Option<String>,
}

/// A missing value keeps the offline default (KN project value, K4 0 / []).
/// An optional HTTP adapter can implement this boundary; no HTTP client, credentials,
/// invented rankings or implicit network access are supplied by NekoC.
pub trait CloudBackend: Send + Sync {
    fn load(&self, key: &CloudKey) -> Result<Option<Value>>;
    fn store(&self, key: &CloudKey, value: &Value) -> Result<()>;
    /// One entry per key in input order. Backends may batch a whole frame.
    fn load_many(&self, keys: &[CloudKey]) -> Result<Vec<Option<Value>>> {
        keys.iter().map(|key| self.load(key)).collect()
    }
    fn store_many(&self, changes: &[(CloudKey, Value)]) -> Result<()> {
        for (key, value) in changes {
            self.store(key, value)?;
        }
        Ok(())
    }
    /// Optional frame-scoped exclusive view. Hosts hold it from refresh through
    /// commit, so read/modify/write blocks cannot lose concurrent process writes.
    /// Adapters without this facility use last-commit-wins frame snapshots.
    fn lock_frame(&self) -> Result<Option<std::sync::Arc<dyn CloudBackend>>> {
        Ok(None)
    }
}

#[derive(Default)]
pub struct MemoryCloudBackend {
    state: Arc<MemoryState>,
    frame: bool,
}
#[derive(Default)]
struct MemoryState {
    data: Mutex<MemoryData>,
    released: Condvar,
}
#[derive(Default)]
struct MemoryData {
    values: BTreeMap<String, Value>,
    busy: bool,
}
impl MemoryCloudBackend {
    // The view is Send + Sync, so a borrowed std::sync::MutexGuard cannot be
    // held for the whole frame. Reserve it until the last view is dropped.
    fn data(&self) -> MutexGuard<'_, MemoryData> {
        self.state
            .released
            .wait_while(self.state.data.lock().unwrap(), |data| {
                data.busy && !self.frame
            })
            .unwrap()
    }
}
impl Drop for MemoryCloudBackend {
    fn drop(&mut self) {
        if self.frame {
            self.state.data.lock().unwrap().busy = false;
            self.state.released.notify_all();
        }
    }
}
impl CloudBackend for MemoryCloudBackend {
    fn load(&self, key: &CloudKey) -> Result<Option<Value>> {
        Ok(self
            .data()
            .values
            .get(&serde_json::to_string(key)?)
            .cloned())
    }
    fn store(&self, key: &CloudKey, value: &Value) -> Result<()> {
        self.data()
            .values
            .insert(serde_json::to_string(key)?, value.clone());
        Ok(())
    }
    fn load_many(&self, keys: &[CloudKey]) -> Result<Vec<Option<Value>>> {
        let data = self.data();
        keys.iter()
            .map(|key| Ok(data.values.get(&serde_json::to_string(key)?).cloned()))
            .collect()
    }
    fn store_many(&self, changes: &[(CloudKey, Value)]) -> Result<()> {
        let mut data = self.data();
        for (key, value) in changes {
            data.values
                .insert(serde_json::to_string(key)?, value.clone());
        }
        Ok(())
    }
    fn lock_frame(&self) -> Result<Option<Arc<dyn CloudBackend>>> {
        if self.frame {
            return Ok(None);
        }
        self.data().busy = true;
        Ok(Some(Arc::new(Self {
            state: self.state.clone(),
            frame: true,
        })))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{CloudOptions, FileCloudBackend};

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use anyhow::{Context, ensure};
    use std::path::PathBuf;

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct FileData {
        version: u32,
        values: BTreeMap<String, Value>,
    }

    /// Local-machine shared state. An OS lock on a stable sidecar file serializes
    /// readers/writers across processes, including replacement of the data file.
    /// The sidecar must not be removed while any player uses this profile.
    pub struct FileCloudBackend {
        path: PathBuf,
    }
    impl FileCloudBackend {
        pub fn new(path: PathBuf) -> Self {
            Self { path }
        }
        fn read(&self) -> Result<FileData> {
            match std::fs::read(&self.path) {
                Ok(bytes) => {
                    let data: FileData =
                        serde_json::from_slice(&bytes).context("invalid local cloud file")?;
                    ensure!(data.version == 1, "unsupported local cloud file version");
                    Ok(data)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(FileData {
                    version: 1,
                    values: BTreeMap::new(),
                }),
                Err(e) => Err(e).context("reading local cloud file"),
            }
        }
        fn write(&self, changes: &[(CloudKey, Value)]) -> Result<()> {
            use std::io::Write;
            let mut data = self.read()?;
            for (key, value) in changes {
                data.values
                    .insert(serde_json::to_string(key)?, value.clone());
            }
            let parent = self
                .path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."));
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer_pretty(&mut file, &data)?;
            file.flush()?;
            file.as_file().sync_all()?;
            file.persist(&self.path)
                .context("persisting local cloud file")?;
            Ok(())
        }
    }

    struct LockedFileCloudBackend {
        backend: FileCloudBackend,
        // Closing the handle releases the lock, including on early VM errors.
        _lock: std::fs::File,
    }
    impl CloudBackend for LockedFileCloudBackend {
        fn load(&self, key: &CloudKey) -> Result<Option<Value>> {
            Ok(self
                .backend
                .read()?
                .values
                .remove(&serde_json::to_string(key)?))
        }
        fn store(&self, key: &CloudKey, value: &Value) -> Result<()> {
            self.backend.write(&[(key.clone(), value.clone())])
        }
        fn load_many(&self, keys: &[CloudKey]) -> Result<Vec<Option<Value>>> {
            let data = self.backend.read()?;
            keys.iter()
                .map(|key| Ok(data.values.get(&serde_json::to_string(key)?).cloned()))
                .collect()
        }
        fn store_many(&self, changes: &[(CloudKey, Value)]) -> Result<()> {
            self.backend.write(changes)
        }
    }
    impl CloudBackend for FileCloudBackend {
        fn load(&self, key: &CloudKey) -> Result<Option<Value>> {
            self.lock_frame()?.unwrap().load(key)
        }
        fn store(&self, key: &CloudKey, value: &Value) -> Result<()> {
            self.lock_frame()?.unwrap().store(key, value)
        }
        fn load_many(&self, keys: &[CloudKey]) -> Result<Vec<Option<Value>>> {
            self.lock_frame()?.unwrap().load_many(keys)
        }
        fn store_many(&self, changes: &[(CloudKey, Value)]) -> Result<()> {
            self.lock_frame()?.unwrap().store_many(changes)
        }
        fn lock_frame(&self) -> Result<Option<std::sync::Arc<dyn CloudBackend>>> {
            let mut path = self.path.as_os_str().to_os_string();
            path.push(".lock");
            let lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(PathBuf::from(path))
                .context("opening local cloud lock")?;
            lock.lock().context("locking local cloud profile")?;
            Ok(Some(std::sync::Arc::new(LockedFileCloudBackend {
                backend: Self::new(self.path.clone()),
                _lock: lock,
            })))
        }
    }

    /// Shared by the trace CLI and web host. File paths come only from host flags,
    /// never from a project or a browser request.
    #[derive(Clone, Debug, Default, clap::Args)]
    pub struct CloudOptions {
        /// KN/K4 本地云变量及列表存储文件（不连接官方云服务；需指定命名空间）
        #[arg(long, requires = "cloud_namespace", conflicts_with = "cloud_memory")]
        pub cloud_file: Option<PathBuf>,
        /// 在宿主内存中共享 KN/K4 云变量及列表（需指定命名空间）
        #[arg(long, requires = "cloud_namespace")]
        pub cloud_memory: bool,
        /// 隔离本地云变量的作品命名空间
        #[arg(long)]
        pub cloud_namespace: Option<String>,
        /// 本地私有云变量用户标识（不是官方账号登录）
        #[arg(long, default_value = "anonymous")]
        pub cloud_user: String,
    }
    impl CloudOptions {
        pub fn backend(&self) -> Option<std::sync::Arc<dyn CloudBackend>> {
            if let Some(path) = &self.cloud_file {
                Some(std::sync::Arc::new(FileCloudBackend::new(path.clone())))
            } else if self.cloud_memory {
                Some(std::sync::Arc::new(MemoryCloudBackend::default()))
            } else {
                None
            }
        }
    }
}
