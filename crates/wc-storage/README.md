# wc-storage

Local storage abstraction layer. The `Store` trait has two
zero-dependency implementations: `MemoryStore` (in-memory) and
`FileStore` (on-disk). Keys and namespaces are validated and
hex-encoded so names cannot traverse paths; file writes use a
temporary file plus fsync plus rename for atomic replacement.
`MemoryStore` and `FileStore` accept exactly the same set of names.

Public surface: `Store`, `MemoryStore`, `FileStore`, `StorageError`.

Dependencies: none.

Real-device verification: NOT_RUN. Durability and behaviour on a real
phone filesystem (app sandbox, kill/restart) are not proven here.

License: Apache-2.0
