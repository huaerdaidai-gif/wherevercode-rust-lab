#!/usr/bin/env bash
# Verify the generated Kotlin and Swift bindings carry the full exported
# wc-bindings surface.
#
# Usage (from the workspace root):
#   bash crates/wc-bindings/scripts/check-bindings-consistency.sh [out-dir]
#
# Regenerates bindings via generate-bindings.sh, then asserts every
# expected type, method and enum variant is present in BOTH languages.
# Generation succeeding only proves output is non-empty; this check
# catches an export silently dropping out of one language. Comparison is
# case- and underscore-insensitive because the generators rename
# snake_case (validate_task_transition -> validateTaskTransition) and
# variant casing differs per language. It is a presence check, not a
# compile check: no shell build compiles these bindings yet (NOT_RUN).
#
# When adding an export to the Rust surface, add its name to SYMBOLS in
# the same change.
#
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail

cd "$(dirname "$0")/../../.."
OUT_DIR="${1:-target/bindings-consistency}"

bash crates/wc-bindings/scripts/generate-bindings.sh "$OUT_DIR"

# The complete exported surface: object, record, enums, error, every
# method, and every enum/error variant a shell must be able to name.
SYMBOLS=(
  CoreHandle TaskSnapshot TaskState TaskKind HandleState
  BindingError BindingErrorCode
  handleId state isClosed close healthCheck echoTaskStateChecked
  validateTaskTransition isTerminalTaskState
  taskStateName parseTaskState queuedTask applyTaskTransition
  Pending Running Succeeded Failed Cancelled
  Queued Claimed Reviewing Approved NeedsDecision Done
  Work Review Pack
  Active Closed
  Ok InvalidArgument InvalidTaskState InvalidHandle
  HandleClosed AlreadyClosed HandleIdExhausted InvalidTransition
)

normalize() {
  # Lowercase and drop underscores so snake_case, camelCase and
  # PascalCase spellings of the same symbol compare equal.
  tr '[:upper:]' '[:lower:]' | tr -d '_'
}

fail=0
for lang in kotlin swift; do
  # Concatenate the generated sources for this language. The Swift FFI
  # header/module map are included: the module name lives there.
  corpus="$(find "$OUT_DIR/$lang" -type f -exec cat {} + | normalize)"
  for symbol in "${SYMBOLS[@]}"; do
    needle="$(printf '%s' "$symbol" | normalize)"
    case "$corpus" in
      *"$needle"*) ;;
      *)
        echo "MISSING in $lang bindings: $symbol" >&2
        fail=1
        ;;
    esac
  done
  echo "$lang: checked ${#SYMBOLS[@]} symbols in $OUT_DIR/$lang"
done

# Package/module names from uniffi.toml must survive generation too.
grep -rq 'com.wherevercode.bindings' "$OUT_DIR/kotlin" || {
  echo "MISSING kotlin package: com.wherevercode.bindings" >&2
  fail=1
}
grep -rq 'WhereverCodeBindings' "$OUT_DIR/swift" || {
  echo "MISSING swift module: WhereverCodeBindings" >&2
  fail=1
}

if [ "$fail" -ne 0 ]; then
  echo "bindings consistency check FAILED" >&2
  exit 1
fi
echo "bindings consistency check passed: full surface in kotlin and swift"
