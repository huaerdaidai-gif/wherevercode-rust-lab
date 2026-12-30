# wc-runtime

Real-IO layer above the pure crates: `wc-protocol` frame streams
over any `Read`/`Write` with corrupt-byte resync, a persistent
`wc-audit` log with backup-slot recovery through `wc-storage`, a
persistent `wc-channel` dedup inbox (`WCD2` records in two
generation-arbitrated slots, legacy `WCD1` migrated on open,
diverged writers fail closed) that survives restart, a
persistent `wc-task-server` dispatch ledger (`WCT1` snapshots in
two generation-arbitrated slots, diverged writers fail closed),
and the frozen `WCM1` mention byte layout pinned by golden
vectors.

No clock, no chosen network address, no new dependency. Callers
supply timestamps and already-connected streams. Real-device
verification NOT_RUN.
