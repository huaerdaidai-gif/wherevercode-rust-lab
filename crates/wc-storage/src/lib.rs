//! wc-storage: 本地存储抽象层骨架。
//!
//! 提供 `Store` trait 及两个零依赖实现：`MemoryStore` 与 `FileStore`。
//! 键会被安全编码（hex）以防止路径穿越；文件写入使用临时文件 + rename 原子替换。

use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 存储层错误类型。
#[derive(Debug)]
pub enum StorageError {
    /// 键不合法（空键、含控制字符或过长）。
    KeyInvalid(String),
    /// 底层 IO 错误。
    Io(io::Error),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::KeyInvalid(k) => write!(f, "invalid key: {:?}", k),
            StorageError::Io(e) => write!(f, "io error: {}", e),
        }
    }
}

impl Error for StorageError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            StorageError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for StorageError {
    fn from(e: io::Error) -> Self {
        StorageError::Io(e)
    }
}

/// 校验并编码键名：hex 编码，防止路径穿越等安全问题。
fn encode_key(key: &str) -> Result<String, StorageError> {
    if key.is_empty() {
        return Err(StorageError::KeyInvalid(key.to_string()));
    }
    if key.len() > 255 {
        return Err(StorageError::KeyInvalid(key.to_string()));
    }
    if key.chars().any(|c| c.is_control()) {
        return Err(StorageError::KeyInvalid(key.to_string()));
    }
    Ok(key.bytes().map(|b| format!("{:02x}", b)).collect())
}

/// hex 解码（内部使用，输入来自我们自己编码的文件名）。
fn decode_key(encoded: &str) -> Option<String> {
    if !encoded.len().is_multiple_of(2) {
        return None;
    }
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(encoded.len() / 2);
    for i in (0..bytes.len()).step_by(2) {
        let hi = (bytes[i] as char).to_digit(16)?;
        let lo = (bytes[i + 1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
    }
    String::from_utf8(out).ok()
}

/// 存储抽象：命名空间隔离的键值存储。
pub trait Store {
    /// 读取键对应的值，不存在时返回 `Ok(None)`。
    fn get(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>, StorageError>;
    /// 写入键值（覆盖旧值）。
    fn put(&self, namespace: &str, key: &str, value: Vec<u8>) -> Result<(), StorageError>;
    /// 删除键，键不存在时静默成功。
    fn delete(&self, namespace: &str, key: &str) -> Result<(), StorageError>;
    /// 列出命名空间下的所有键。
    fn list_keys(&self, namespace: &str) -> Result<Vec<String>, StorageError>;
}

/// 内存实现：`HashMap` + `Mutex`。
#[derive(Default)]
pub struct MemoryStore {
    map: Mutex<HashMap<String, HashMap<String, Vec<u8>>>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Store for MemoryStore {
    fn get(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        encode_key(namespace)?;
        encode_key(key)?;
        let map = self.map.lock().unwrap();
        Ok(map
            .get(namespace)
            .and_then(|ns| ns.get(key))
            .cloned())
    }

    fn put(&self, namespace: &str, key: &str, value: Vec<u8>) -> Result<(), StorageError> {
        encode_key(namespace)?;
        encode_key(key)?;
        let mut map = self.map.lock().unwrap();
        map.entry(namespace.to_string())
            .or_default()
            .insert(key.to_string(), value);
        Ok(())
    }

    fn delete(&self, namespace: &str, key: &str) -> Result<(), StorageError> {
        encode_key(namespace)?;
        encode_key(key)?;
        let mut map = self.map.lock().unwrap();
        if let Some(ns) = map.get_mut(namespace) {
            ns.remove(key);
        }
        Ok(())
    }

    fn list_keys(&self, namespace: &str) -> Result<Vec<String>, StorageError> {
        encode_key(namespace)?;
        let map = self.map.lock().unwrap();
        Ok(map
            .get(namespace)
            .map(|ns| ns.keys().cloned().collect())
            .unwrap_or_default())
    }
}

/// 文件实现：每个键对应一个文件，键 hex 编码作为文件名。
pub struct FileStore {
    base: PathBuf,
    lock: Mutex<()>,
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
        let encoded = encode_key(namespace)?;
        let dir = self.base.join(encoded);
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    fn key_path(&self, namespace: &str, key: &str) -> Result<PathBuf, StorageError> {
        let encoded = encode_key(key)?;
        Ok(self.ns_dir(namespace)?.join(encoded))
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
        let tmp = path.with_extension("tmp");
        {
            let _guard = self.lock.lock().unwrap();
            fs::write(&tmp, &value)?;
            // 原子替换：rename 覆盖目标文件。
            fs::rename(&tmp, &path)?;
        }
        Ok(())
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
        let encoded_ns = encode_key(namespace)?;
        let dir = self.base.join(encoded_ns);
        let mut keys = Vec::new();
        match fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if let Some(key) = decode_key(&name) {
                        keys.push(key);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        keys.sort();
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_basic<S: Store>(store: &S) {
        // 初始为空
        assert_eq!(store.get("ns1", "a").unwrap(), None);
        assert!(store.list_keys("ns1").unwrap().is_empty());

        // 写入并读取
        store.put("ns1", "a", b"hello".to_vec()).unwrap();
        assert_eq!(store.get("ns1", "a").unwrap(), Some(b"hello".to_vec()));
        store.put("ns1", "b", b"world".to_vec()).unwrap();
        let mut keys = store.list_keys("ns1").unwrap();
        keys.sort();
        assert_eq!(keys, vec!["a".to_string(), "b".to_string()]);

        // 覆盖更新
        store.put("ns1", "a", b"updated".to_vec()).unwrap();
        assert_eq!(store.get("ns1", "a").unwrap(), Some(b"updated".to_vec()));

        // 删除
        store.delete("ns1", "a").unwrap();
        assert_eq!(store.get("ns1", "a").unwrap(), None);
        // 删除不存在的键也成功
        store.delete("ns1", "nope").unwrap();
        assert_eq!(store.list_keys("ns1").unwrap(), vec!["b".to_string()]);
    }

    #[test]
    fn memory_store_basic() {
        check_basic(&MemoryStore::new());
    }

    #[test]
    fn file_store_basic() {
        let dir = std::env::temp_dir().join(format!(
            "wc-storage-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = fs::remove_dir_all(&dir);
        let store = FileStore::new(&dir).unwrap();
        check_basic(&store);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn namespace_isolation_memory() {
        let store = MemoryStore::new();
        store.put("ns1", "k", b"v1".to_vec()).unwrap();
        assert_eq!(store.get("ns2", "k").unwrap(), None);
        store.put("ns2", "k", b"v2".to_vec()).unwrap();
        assert_eq!(store.get("ns1", "k").unwrap(), Some(b"v1".to_vec()));
        assert_eq!(store.get("ns2", "k").unwrap(), Some(b"v2".to_vec()));
        store.delete("ns1", "k").unwrap();
        assert_eq!(store.get("ns2", "k").unwrap(), Some(b"v2".to_vec()));
        assert_eq!(store.list_keys("ns2").unwrap(), vec!["k".to_string()]);
    }

    #[test]
    fn namespace_isolation_file() {
        let dir = std::env::temp_dir().join(format!(
            "wc-storage-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = fs::remove_dir_all(&dir);
        let store = FileStore::new(&dir).unwrap();
        store.put("ns1", "k", b"v1".to_vec()).unwrap();
        store.put("ns2", "k", b"v2".to_vec()).unwrap();
        assert_eq!(store.get("ns1", "k").unwrap(), Some(b"v1".to_vec()));
        assert_eq!(store.get("ns2", "k").unwrap(), Some(b"v2".to_vec()));
        assert_eq!(store.list_keys("ns1").unwrap(), vec!["k".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_store_persistence() {
        let dir = std::env::temp_dir().join(format!(
            "wc-storage-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = fs::remove_dir_all(&dir);
        {
            let store = FileStore::new(&dir).unwrap();
            store.put("ns1", "persist", b"data-42".to_vec()).unwrap();
        }
        // 重新打开，数据仍在
        {
            let store = FileStore::new(&dir).unwrap();
            assert_eq!(
                store.get("ns1", "persist").unwrap(),
                Some(b"data-42".to_vec())
            );
            assert_eq!(store.list_keys("ns1").unwrap(), vec!["persist".to_string()]);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_key_rejected() {
        // 空键
        let mem = MemoryStore::new();
        assert!(mem.put("ns", "", b"x".to_vec()).is_err());

        let dir = std::env::temp_dir().join(format!(
            "wc-storage-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = fs::remove_dir_all(&dir);
        let file = FileStore::new(&dir).unwrap();
        // 空键
        assert!(file.put("ns", "", b"x".to_vec()).is_err());
        assert!(file.get("ns", "").is_err());
        assert!(file.delete("ns", "").is_err());
        // 过长键
        let long_key = "k".repeat(256);
        assert!(file.put("ns", &long_key, b"x".to_vec()).is_err());
        // 含控制字符
        assert!(file.put("ns", "bad\u{0}key", b"x".to_vec()).is_err());
        // 非法键不会落到磁盘：列出键为空
        assert!(file.list_keys("ns").unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
