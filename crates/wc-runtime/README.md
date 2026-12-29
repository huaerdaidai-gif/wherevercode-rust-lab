# wc-runtime

Real-IO layer above the pure crates: `wc-protocol` frame streams
over any `Read`/`Write` with corrupt-byte resync, a persistent
`wc-audit` log with backup-slot recovery through `wc-storage`, a
persistent `wc-channel` dedup inbox that survives restart, and
the frozen `WCM1` mention byte layout pinned by golden vectors.

No clock, no chosen network address, no new dependency. Callers
supply timestamps and already-connected streams. Real-device
verification NOT_RUN.
