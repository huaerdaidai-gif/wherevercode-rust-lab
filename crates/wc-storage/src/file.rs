use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::name::{decode_name, encode_name, validate_name};
use crate::{StorageError, Store};

/// 文件实现：每个键对应一个文件，键 hex 编码作为文件名。
pub struct FileStore {
    base: PathBuf,
    lock: Mutex<()>,
}

impl std::fmt::Debug for FileStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileStore")
            .field("base", &self.base)
            .finish()
    }
}

impl FileStore {
    pub fn new<P: AsRef<Path>>(base: P) -> Result<Self, StorageError> {
        let base = base.as_ref().to_path_buf();
        fs::create_dir_all(&base)?;
        Ok(FileStore {
            base,
            lock: Mutex::new(()),
        })
    }

    fn ns_dir(&self, namespace: &str) -> Result<PathBuf, StorageError> {
        let encoded = encode_name(namespace)?;
        let dir = self.base.join(encoded);
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    fn key_path(&self, namespace: &str, key: &str) -> Result<PathBuf, StorageError> {
        let encoded = encode_name(key)?;
        Ok(self.ns_dir(namespace)?.join(encoded))
    }

    /// 原子写：写临时文件 -> fsync -> rename 覆盖目标。
    fn atomic_write(&self, path: &Path, value: &[u8]) -> Result<(), StorageError> {
        let tmp = path.with_extension("tmp");
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(value)?;
            f.sync_all()?;
        }
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

impl Store for FileStore {
    fn get(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        let path = self.key_path(namespace, key)?;
        match fs::read(&path) {
            Ok(data) => Ok(Some(data)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn put(&self, namespace: &str, key: &str, value: Vec<u8>) -> Result<(), StorageError> {
        let path = self.key_path(namespace, key)?;
        let _guard = self.lock.lock().unwrap();
        self.atomic_write(&path, &value)
    }

    fn delete(&self, namespace: &str, key: &str) -> Result<(), StorageError> {
        let path = self.key_path(namespace, key)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn list_keys(&self, namespace: &str) -> Result<Vec<String>, StorageError> {
        let encoded_ns = encode_name(namespace)?;
        let dir = self.base.join(encoded_ns);
        let mut keys = Vec::new();
        match fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    // 只把成功解码且合法的名字当作键；跳过残留 .tmp 文件。
                    if let Some(key) = decode_name(&name) {
                        if validate_name(&key).is_ok() {
                            keys.push(key);
                        }
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        // 与 MemoryStore 一致排序返回，不依赖 read_dir 遍历顺序。
        keys.sort();
        Ok(keys)
    }
}
