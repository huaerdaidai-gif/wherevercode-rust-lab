# wc-hand

Device-execution decision core (std only, no device IO). It owns the
safety rules in front of any real executor: command validation, the
approval gate and the emergency-stop latch. Shells supply an
`Executor` for the actual tap/type/open calls; every decision and
outcome is written to a `wc_audit::AuditLog`.

Gate rules: actions inside our own app run directly; dangerous actions
in other apps need explicit user confirmation; opening another app
always needs confirmation; password fields are never collected or
filled. Own-app status is derived from the target package id, never
from a caller-supplied flag.

Public surface: `Action` / `Risk` / `Target` / `Command` / `Decision`
/ `DenyReason` / `HandError`, `validate` / `decide`, the `Executor`
trait, `Outcome` and `HandEngine`.

Dependencies: `wc-audit`.

Real-device verification: NOT_RUN. No tap, typing, screenshot or
app-open has been executed through this crate on a real phone.

License: Apache-2.0
