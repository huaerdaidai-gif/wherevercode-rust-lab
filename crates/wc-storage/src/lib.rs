//! wc-storage: 本地存储抽象层。
//!
//! 提供 `Store` trait 及两个零依赖实现：`MemoryStore` 与 `FileStore`。
//! 键与命名空间均经过校验并 hex 编码以防止路径穿越；文件写入使用临时文件 + fsync + rename 原子替换。

use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 存储层错误类型。
#[derive(Debug)]
pub enum StorageError {
    /// 键或命名空间不合法（空、含控制字符、含路径分隔符或过长）。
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

/// 单段名称（命名空间或键）最大字节数。
///
/// 名称以 hex 编码落盘，编码后长度为原字节数的 2 倍；键文件写入时
/// 还要加 `.tmp` 后缀（4 字节）。为保证编码后组件（含临时文件后缀）
/// 不超过常见文件系统 `NAME_MAX = 255`，原名称上限取 125 字节：
/// 125 * 2 + 4 = 254 <= 255。命名空间与键统一此上限，保证
/// `MemoryStore` 与 `FileStore` 接受的名称集合一致。
const MAX_NAME_LEN: usize = 125;

/// 校验并编码命名空间/键名：hex 编码，防止路径穿越等安全问题。
fn encode_name(name: &str) -> Result<String, StorageError> {
    validate_name(name)?;
    Ok(name.bytes().map(|b| format!("{:02x}", b)).collect())
}

/// 校验单段名称：非空、长度受限、无控制字符、无路径分隔符与点号特例。
fn validate_name(name: &str) -> Result<(), StorageError> {
    if name.is_empty() {
        return Err(StorageError::KeyInvalid(name.to_string()));
    }
    if name.len() > MAX_NAME_LEN {
        return Err(StorageError::KeyInvalid(name.to_string()));
    }
    if name.chars().any(|c| c.is_control()) {
        return Err(StorageError::KeyInvalid(name.to_string()));
    }
    // 显式拒绝路径相关字符，双保险（hex 编码本身已消除穿越风险）。
    if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err(StorageError::KeyInvalid(name.to_string()));
    }
    Ok(())
}

/// hex 解码（内部使用，输入来自我们自己编码的文件名）。
fn decode_name(encoded: &str) -> Option<String> {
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
    /// 写入键值（覆盖旧值），写入原子可见。
    fn put(&self, namespace: &str, key: &str, value: Vec<u8>) -> Result<(), StorageError>;
    /// 删除键，键不存在时静默成功。
    fn delete(&self, namespace: &str, key: &str) -> Result<(), StorageError>;
    /// 列出命名空间下的所有键（排序返回）。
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
        validate_name(namespace)?;
        validate_name(key)?;
        let map = self.map.lock().unwrap();
        Ok(map.get(namespace).and_then(|ns| ns.get(key)).cloned())
    }

    fn put(&self, namespace: &str, key: &str, value: Vec<u8>) -> Result<(), StorageError> {
        validate_name(namespace)?;
        validate_name(key)?;
        let mut map = self.map.lock().unwrap();
        map.entry(namespace.to_string())
            .or_default()
            .insert(key.to_string(), value);
        Ok(())
    }

    fn delete(&self, namespace: &str, key: &str) -> Result<(), StorageError> {
        validate_name(namespace)?;
        validate_name(key)?;
        let mut map = self.map.lock().unwrap();
        if let Some(ns) = map.get_mut(namespace) {
            ns.remove(key);
        }
        Ok(())
    }

    fn list_keys(&self, namespace: &str) -> Result<Vec<String>, StorageError> {
        validate_name(namespace)?;
        let map = self.map.lock().unwrap();
        let mut keys: Vec<String> = map
            .get(namespace)
            .map(|ns| ns.keys().cloned().collect())
            .unwrap_or_default();
        keys.sort();
        Ok(keys)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: u32) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wc-storage-test-{}-{}",
            std::process::id(),
            tag
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn check_basic<S: Store>(store: &S) {
        assert_eq!(store.get("ns1", "a").unwrap(), None);
        assert!(store.list_keys("ns1").unwrap().is_empty());

        store.put("ns1", "a", b"hello".to_vec()).unwrap();
        assert_eq!(store.get("ns1", "a").unwrap(), Some(b"hello".to_vec()));
        store.put("ns1", "b", b"world".to_vec()).unwrap();
        assert_eq!(
            store.list_keys("ns1").unwrap(),
            vec!["a".to_string(), "b".to_string()]
        );

        store.put("ns1", "a", b"updated".to_vec()).unwrap();
        assert_eq!(store.get("ns1", "a").unwrap(), Some(b"updated".to_vec()));

        store.delete("ns1", "a").unwrap();
        assert_eq!(store.get("ns1", "a").unwrap(), None);
        store.delete("ns1", "nope").unwrap();
        assert_eq!(store.list_keys("ns1").unwrap(), vec!["b".to_string()]);
    }

    #[test]
    fn memory_store_basic() {
        check_basic(&MemoryStore::new());
    }

    #[test]
    fn file_store_basic() {
        let dir = temp_dir(1);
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
        let dir = temp_dir(2);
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
        let dir = temp_dir(3);
        {
            let store = FileStore::new(&dir).unwrap();
            store.put("ns1", "persist", b"data-42".to_vec()).unwrap();
        }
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
    fn invalid_name_rejected() {
        let mem = MemoryStore::new();
        // 空键/空命名空间
        assert!(mem.put("ns", "", b"x".to_vec()).is_err());
        assert!(mem.put("", "k", b"x".to_vec()).is_err());
        assert!(mem.get("", "k").is_err());
        assert!(mem.list_keys("").is_err());

        let dir = temp_dir(4);
        let file = FileStore::new(&dir).unwrap();
        assert!(file.put("ns", "", b"x".to_vec()).is_err());
        assert!(file.get("ns", "").is_err());
        assert!(file.delete("ns", "").is_err());
        assert!(file.put("", "k", b"x".to_vec()).is_err());
        assert!(file.list_keys("").is_err());
        // 过长
        let long = "k".repeat(256);
        assert!(file.put("ns", &long, b"x".to_vec()).is_err());
        assert!(file.put(&long, "k", b"x".to_vec()).is_err());
        // 控制字符
        assert!(file.put("ns", "bad\u{0}key", b"x".to_vec()).is_err());
        // 路径分隔符/点号特例
        assert!(file.put("ns", "a/b", b"x".to_vec()).is_err());
        assert!(file.put("ns", "a\\b", b"x".to_vec()).is_err());
        assert!(file.put("ns", ".", b"x".to_vec()).is_err());
        assert!(file.put("ns", "..", b"x".to_vec()).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    // ===== 深化：负例测试（非法键拒绝） =====

    /// MemoryStore 与 FileStore 对非法名称的接受集合必须一致。
    fn assert_invalid_names_rejected<S: Store>(store: &S) {
        let bad = [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "../escape",
            "bad\u{0}key",
            "bad\nkey",
            "bad\rkey",
            "\u{7f}del",
            "k\u{1}",
        ];
        for k in bad {
            let key_err = store.put("ns", k, b"x".to_vec()).unwrap_err();
            assert!(
                matches!(key_err, StorageError::KeyInvalid(_)),
                "key {:?} should be KeyInvalid, got {:?}",
                k,
                key_err
            );
            assert!(store.get("ns", k).is_err(), "get should reject {:?}", k);
            assert!(
                store.delete("ns", k).is_err(),
                "delete should reject {:?}",
                k
            );
            let ns_err = store.put(k, "key", b"x".to_vec()).unwrap_err();
            assert!(
                matches!(ns_err, StorageError::KeyInvalid(_)),
                "namespace {:?} should be KeyInvalid",
                k
            );
            assert!(store.list_keys(k).is_err(), "list_keys should reject {:?}", k);
        }
        // 超长键（> MAX_NAME_LEN = 125）
        let too_long = "k".repeat(126);
        assert!(matches!(
            store.put("ns", &too_long, b"x".to_vec()).unwrap_err(),
            StorageError::KeyInvalid(_)
        ));
        assert!(matches!(
            store.put(&too_long, "key", b"x".to_vec()).unwrap_err(),
            StorageError::KeyInvalid(_)
        ));
        // 边界：恰好 125 字节应合法
        store.put("ns", &"k".repeat(125), b"ok".to_vec()).unwrap();
        assert_eq!(
            store.get("ns", &"k".repeat(125)).unwrap(),
            Some(b"ok".to_vec())
        );
    }

    #[test]
    fn invalid_names_rejected_consistently_memory() {
        assert_invalid_names_rejected(&MemoryStore::new());
    }

    #[test]
    fn invalid_names_rejected_consistently_file() {
        let dir = temp_dir(5);
        let store = FileStore::new(&dir).unwrap();
        assert_invalid_names_rejected(&store);
        // 非法键被拒绝后不得留下任何文件/目录。
        let base_entries = fs::read_dir(&dir).unwrap().count();
        assert_eq!(base_entries, 1, "only the hex-encoded ns dir should exist");
        let _ = fs::remove_dir_all(&dir);
    }

    // ===== 深化：原子写 =====

    #[test]
    fn atomic_write_leaves_no_tmp_file() {
        let dir = temp_dir(6);
        let store = FileStore::new(&dir).unwrap();
        store.put("ns", "k", b"v1".to_vec()).unwrap();
        // 写入后目标文件存在，且不留 .tmp 残留。
        let ns_dir = dir.join("6e73"); // hex("ns")
        assert!(ns_dir.join("6b").is_file(), "hex(\"k\") file must exist");
        assert!(!ns_dir.join("6b.tmp").exists(), "no .tmp residue");
        // 覆盖写同样不留 .tmp。
        store.put("ns", "k", b"v2-longer-value".to_vec()).unwrap();
        assert_eq!(store.get("ns", "k").unwrap(), Some(b"v2-longer-value".to_vec()));
        assert!(!ns_dir.join("6b.tmp").exists());
        // list_keys 不把 .tmp 当键。
        assert_eq!(store.list_keys("ns").unwrap(), vec!["k".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_empty_and_binary_values() {
        let dir = temp_dir(7);
        let store = FileStore::new(&dir).unwrap();
        // 空值
        store.put("ns", "empty", Vec::new()).unwrap();
        assert_eq!(store.get("ns", "empty").unwrap(), Some(Vec::new()));
        // 含 0 字节与非法 UTF-8 序列的二进制值
        let bin = vec![0u8, 1, 0xff, 0xfe, b'x'];
        store.put("ns", "bin", bin.clone()).unwrap();
        assert_eq!(store.get("ns", "bin").unwrap(), Some(bin));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_overwrite_is_visible_immediately() {
        let dir = temp_dir(8);
        let store = FileStore::new(&dir).unwrap();
        for i in 0..50u32 {
            let v = i.to_be_bytes().to_vec();
            store.put("ns", "counter", v.clone()).unwrap();
            // rename 原子替换后读到的必须是最新完整值。
            assert_eq!(store.get("ns", "counter").unwrap(), Some(v));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    // ===== 深化：删除语义 =====

    #[test]
    fn delete_semantics_idempotent_and_scoped_memory() {
        let store = MemoryStore::new();
        // 删除不存在的键：静默成功。
        store.delete("ns", "ghost").unwrap();
        // 删除不存在的命名空间：静默成功。
        store.delete("ghost-ns", "k").unwrap();
        store.put("ns1", "k", b"v".to_vec()).unwrap();
        // 重复删除同一键：第二次仍是成功。
        store.delete("ns1", "k").unwrap();
        store.delete("ns1", "k").unwrap();
        assert_eq!(store.get("ns1", "k").unwrap(), None);
        assert!(store.list_keys("ns1").unwrap().is_empty());
        // 删除不影响其他命名空间。
        store.put("ns1", "k", b"v1".to_vec()).unwrap();
        store.put("ns2", "k", b"v2".to_vec()).unwrap();
        store.delete("ns1", "k").unwrap();
        assert_eq!(store.get("ns2", "k").unwrap(), Some(b"v2".to_vec()));
    }

    #[test]
    fn delete_semantics_idempotent_and_scoped_file() {
        let dir = temp_dir(9);
        let store = FileStore::new(&dir).unwrap();
        // 删除不存在的键/命名空间：静默成功。
        store.delete("ns", "ghost").unwrap();
        store.delete("ghost-ns", "k").unwrap();
        store.put("ns1", "k", b"v".to_vec()).unwrap();
        store.put("ns2", "k", b"v2".to_vec()).unwrap();
        store.delete("ns1", "k").unwrap();
        // 文件确实被移除。
        assert!(!dir.join("6e7331").join("6b").exists(), "hex(\"ns1\"); hex(\"k\")");
        store.delete("ns1", "k").unwrap(); // 幂等
        assert_eq!(store.get("ns1", "k").unwrap(), None);
        assert!(store.list_keys("ns1").unwrap().is_empty());
        // 其他命名空间不受影响。
        assert_eq!(store.get("ns2", "k").unwrap(), Some(b"v2".to_vec()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_then_recreate_file() {
        let dir = temp_dir(10);
        let store = FileStore::new(&dir).unwrap();
        store.put("ns", "k", b"v1".to_vec()).unwrap();
        store.delete("ns", "k").unwrap();
        store.put("ns", "k", b"v2".to_vec()).unwrap();
        assert_eq!(store.get("ns", "k").unwrap(), Some(b"v2".to_vec()));
        assert_eq!(store.list_keys("ns").unwrap(), vec!["k".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_keys_ignores_tmp_and_invalid_entries() {
        let dir = temp_dir(11);
        let store = FileStore::new(&dir).unwrap();
        store.put("ns", "real", b"v".to_vec()).unwrap();
        // 手工放一个残留 .tmp 与一个无法解码的垃圾文件名。
        let ns_dir = dir.join("6e73");
        fs::write(ns_dir.join("7265616c.tmp"), b"partial").unwrap();
        fs::write(ns_dir.join("zz!"), b"junk").unwrap();
        assert_eq!(store.list_keys("ns").unwrap(), vec!["real".to_string()]);
        // get 指向 .tmp 文件名不可能由合法键构造，不受影响。
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_byte_utf8_names_roundtrip() {
        let dir = temp_dir(12);
        let store = FileStore::new(&dir).unwrap();
        let key = "键名-キー-🔑";
        let ns = "命名空间";
        store.put(ns, key, b"utf8".to_vec()).unwrap();
        assert_eq!(store.get(ns, key).unwrap(), Some(b"utf8".to_vec()));
        assert_eq!(store.list_keys(ns).unwrap(), vec![key.to_string()]);
        store.delete(ns, key).unwrap();
        assert_eq!(store.get(ns, key).unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    // ===== 覆盖补齐：125 字节命名空间成功用例 =====

    /// 恰好 125 字节的命名空间与键同时使用必须成功（此前只有 125 字节
    /// 键的成功用例，命名空间只有 126 字节拒绝用例）。上限按字节计，
    /// 不是按字符计：多字节字符拼到恰好 125 字节同样合法，126 字节拒绝。
    fn check_max_length_namespace_and_key<S: Store>(store: &S) {
        let ns = "n".repeat(125);
        let key = "k".repeat(125);
        assert_eq!(ns.len(), 125);
        assert_eq!(key.len(), 125);
        store.put(&ns, &key, b"max".to_vec()).unwrap();
        assert_eq!(store.get(&ns, &key).unwrap(), Some(b"max".to_vec()));
        assert_eq!(store.list_keys(&ns).unwrap(), vec![key.clone()]);

        // 仅末字节不同的另一个 125 字节命名空间与之隔离。
        let other_ns = format!("{}m", "n".repeat(124));
        assert_eq!(other_ns.len(), 125);
        assert_eq!(store.get(&other_ns, &key).unwrap(), None);
        store.put(&other_ns, &key, b"other".to_vec()).unwrap();
        assert_eq!(store.get(&ns, &key).unwrap(), Some(b"max".to_vec()));
        assert_eq!(store.get(&other_ns, &key).unwrap(), Some(b"other".to_vec()));

        // 多字节边界：62 个 2 字节字符 + 1 个 ASCII = 125 字节，合法。
        let ns_mb = format!("{}a", "\u{e9}".repeat(62));
        let key_mb = format!("{}b", "\u{e9}".repeat(62));
        assert_eq!(ns_mb.len(), 125);
        assert_eq!(key_mb.len(), 125);
        store.put(&ns_mb, &key_mb, b"mb".to_vec()).unwrap();
        assert_eq!(store.get(&ns_mb, &key_mb).unwrap(), Some(b"mb".to_vec()));
        assert_eq!(store.list_keys(&ns_mb).unwrap(), vec![key_mb.clone()]);

        // 63 个 2 字节字符 = 126 字节，命名空间与键都必须拒绝。
        let too_long_mb = "\u{e9}".repeat(63);
        assert_eq!(too_long_mb.len(), 126);
        assert!(matches!(
            store.put(&too_long_mb, "key", b"x".to_vec()).unwrap_err(),
            StorageError::KeyInvalid(_)
        ));
        assert!(matches!(
            store.put("ns", &too_long_mb, b"x".to_vec()).unwrap_err(),
            StorageError::KeyInvalid(_)
        ));

        // 最大长度命名空间下的删除同样可用且不影响隔离的命名空间。
        store.delete(&ns, &key).unwrap();
        assert_eq!(store.get(&ns, &key).unwrap(), None);
        assert!(store.list_keys(&ns).unwrap().is_empty());
        assert_eq!(store.get(&other_ns, &key).unwrap(), Some(b"other".to_vec()));
    }

    #[test]
    fn max_length_namespace_and_key_memory() {
        check_max_length_namespace_and_key(&MemoryStore::new());
    }

    #[test]
    fn max_length_namespace_and_key_file() {
        let dir = temp_dir(13);
        let store = FileStore::new(&dir).unwrap();
        check_max_length_namespace_and_key(&store);
        let _ = fs::remove_dir_all(&dir);
    }

    // ===== 覆盖补齐：多键排序专测 =====

    /// 多键以乱序插入，list_keys 必须按 String 字典序（字节序）返回，
    /// 与插入顺序 / read_dir 遍历顺序无关；覆盖大小写、数字后缀
    /// （a10 < a2，非自然排序）、标点与多字节键。
    fn multi_key_sorted_expected() -> Vec<String> {
        [
            "A", "Z", "a", "a10", "a2", "alpha", "bravo", "charlie", "delta",
            "key-1", "key_1", "z", "\u{952e}",
        ]
        .iter()
        .map(|k| k.to_string())
        .collect()
    }

    fn check_list_keys_multi_key_sorted<S: Store>(store: &S) {
        let expected = multi_key_sorted_expected();
        // 逆序插入，保证与期望顺序完全相反。
        for key in expected.iter().rev() {
            store.put("ns", key, key.as_bytes().to_vec()).unwrap();
        }
        // 其他命名空间的键不得串入。
        store.put("other", "aaa", b"x".to_vec()).unwrap();
        assert_eq!(store.list_keys("ns").unwrap(), expected);
        assert_eq!(store.list_keys("other").unwrap(), vec!["aaa".to_string()]);

        // 删除中间键后其余顺序不变；重插后恢复完整顺序。
        store.delete("ns", "alpha").unwrap();
        let without_alpha: Vec<String> = expected
            .iter()
            .filter(|k| k.as_str() != "alpha")
            .cloned()
            .collect();
        assert_eq!(store.list_keys("ns").unwrap(), without_alpha);
        store.put("ns", "alpha", b"alpha".to_vec()).unwrap();
        assert_eq!(store.list_keys("ns").unwrap(), expected);
    }

    #[test]
    fn list_keys_multi_key_sorted_memory() {
        check_list_keys_multi_key_sorted(&MemoryStore::new());
    }

    #[test]
    fn list_keys_multi_key_sorted_file() {
        let dir = temp_dir(14);
        {
            let store = FileStore::new(&dir).unwrap();
            check_list_keys_multi_key_sorted(&store);
        }
        // 重开后（read_dir 顺序任意）内容与顺序都必须与硬编码期望全等，
        // 不只自排序比对（丢键/换键但仍有序时自排序断言会漏检）。
        let store = FileStore::new(&dir).unwrap();
        assert_eq!(store.list_keys("ns").unwrap(), multi_key_sorted_expected());
        let _ = fs::remove_dir_all(&dir);
    }
}
