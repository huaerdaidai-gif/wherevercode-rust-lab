//! wc-storage: 本地存储抽象层。
//!
//! 提供 `Store` trait 及两个零依赖实现：`MemoryStore` 与 `FileStore`。
//! 键与命名空间均经过校验并 hex 编码以防止路径穿越；文件写入使用临时文件 + fsync + rename 原子替换。

mod error;
mod file;
mod memory;
mod name;
mod store;

pub use error::StorageError;
pub use file::FileStore;
pub use memory::MemoryStore;
pub use store::Store;

#[cfg(test)]
mod tests;
