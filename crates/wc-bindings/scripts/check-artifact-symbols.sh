#!/usr/bin/env bash
# Verify wc-bindings shell artifacts carry the UniFFI scaffolding symbols
# the generated Kotlin/Swift bindings link against, under the exact
# artifact names the shells load. Fail-closed: a missing file, an
# unexpected name, no usable symbol tool, or a missing symbol all fail.
#
# Usage:
#   bash crates/wc-bindings/scripts/check-artifact-symbols.sh <artifact>...
#   bash crates/wc-bindings/scripts/check-artifact-symbols.sh --self-test
#
# Accepted names: libwc_bindings.so / .a / .dylib (Android, iOS, macOS,
# Linux) and wc_bindings.dll (Windows). This proves symbol presence in
# the built artifact only; it does not load the library in a shell or
# on a device (NOT_RUN).
#
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail

# Symbols every UniFFI proc-macro scaffolding library must export for
# this crate: the contract-version probe the generated bindings call
# first, the RustBuffer allocator pair, and at least one per-method
# checksum the bindings verify before calling through.
required_substrings=(
  "ffi_wc_bindings_uniffi_contract_version"
  "ffi_wc_bindings_rustbuffer_alloc"
  "ffi_wc_bindings_rustbuffer_free"
  "uniffi_wc_bindings_checksum_"
)

fail() {
  echo "check-artifact-symbols: FAIL: $*" >&2
  exit 1
}

check_name() {
  case "$(basename "$1")" in
    libwc_bindings.so|libwc_bindings.a|libwc_bindings.dylib|wc_bindings.dll) ;;
    *) fail "unexpected artifact name: $1" ;;
  esac
}

# Print the defined global symbols of $1, one per line. WC_BINDINGS_NM
# overrides the tool (used by --self-test); otherwise prefer llvm-nm,
# then nm. No tool is a failure, never a skip.
list_symbols() {
  local artifact="$1"
  if [[ -n "${WC_BINDINGS_NM:-}" ]]; then
    "$WC_BINDINGS_NM" "$artifact"
    return
  fi
  # Merge every listing mode instead of taking the first non-empty
  # one: nm -D on a staticlib prints archive member headers (so the
  # output is non-empty) but no symbols, which would shadow the
  # regular symbol table that actually carries the exports.
  # Stripped cdylibs keep only the dynamic table, staticlibs only
  # the regular one; the union covers both.
  # One tool only, defined-global listings only, stdin closed:
  # running every tool plus a full (non -g) nm listing over a
  # release staticlib is unbounded work, and a tool invoked
  # without a usable file argument must never block on stdin.
  # The apple CI job hung twice inside this check's step for the
  # full job timeout; keep each listing small and attributable.
  local out="" listing=""
  if command -v llvm-nm >/dev/null 2>&1; then
    listing="$(llvm-nm --dynamic --defined-only -g "$artifact" </dev/null 2>/dev/null || true)"
    out+="$listing"$'\n'
    listing="$(llvm-nm --defined-only -g "$artifact" </dev/null 2>/dev/null || true)"
    out+="$listing"$'\n'
  elif command -v nm >/dev/null 2>&1; then
    listing="$(nm -D -g "$artifact" </dev/null 2>/dev/null || true)"
    out+="$listing"$'\n'
    listing="$(nm -g "$artifact" </dev/null 2>/dev/null || true)"
    out+="$listing"$'\n'
  fi
  [[ -n "${out//[[:space:]]/}" ]] \
    || fail "no symbol tool could list symbols for $artifact (need llvm-nm or nm)"
  printf '%s\n' "$out"
}

check_artifact() {
  local artifact="$1"
  [[ -f "$artifact" ]] || fail "artifact not found: $artifact"
  check_name "$artifact"
  echo "check-artifact-symbols: listing $artifact" >&2
  local symbols
  symbols="$(list_symbols "$artifact")" || fail "symbol listing failed: $artifact"
  [[ -n "$symbols" ]] || fail "no symbols listed for $artifact"
  local needle
  for needle in "${required_substrings[@]}"; do
    # Bash substring match, not grep -q on a pipe: with pipefail, grep
    # exiting on the first match of a huge staticlib symbol table
    # SIGPIPEs the writer and the pipeline reports failure even
    # though the symbol is present.
    case "$symbols" in
      *"$needle"*) ;;
      *) fail "$artifact is missing exported symbol containing: $needle" ;;
    esac
  done
  echo "check-artifact-symbols: OK $artifact"
}

self_test() {
  local dir
  dir="$(mktemp -d)"
  trap 'rm -rf "$dir"' RETURN
  # Fake nm: echoes the artifact file itself as its symbol table.
  printf '#!/usr/bin/env bash\ncat "$1"\n' > "$dir/fake-nm"
  chmod +x "$dir/fake-nm"
  local good="$dir/libwc_bindings.so"
  printf '%s\n' \
    "0000 T ffi_wc_bindings_uniffi_contract_version" \
    "0000 T ffi_wc_bindings_rustbuffer_alloc" \
    "0000 T ffi_wc_bindings_rustbuffer_free" \
    "0000 T uniffi_wc_bindings_checksum_method_corehandle_close" > "$good"
  WC_BINDINGS_NM="$dir/fake-nm" bash "$0" "$good" >/dev/null \
    || fail "self-test: complete symbol table was rejected"
  local bad="$dir/libwc_bindings.a"
  printf '%s\n' "0000 T ffi_wc_bindings_rustbuffer_alloc" > "$bad"
  if WC_BINDINGS_NM="$dir/fake-nm" bash "$0" "$bad" >/dev/null 2>&1; then
    fail "self-test: incomplete symbol table was accepted"
  fi
  if WC_BINDINGS_NM="$dir/fake-nm" bash "$0" "$dir/libother.so" >/dev/null 2>&1; then
    fail "self-test: missing/misnamed artifact was accepted"
  fi
  echo "check-artifact-symbols: self-test OK"
}

if [[ "${1:-}" == "--self-test" ]]; then
  self_test
  exit 0
fi
[[ $# -ge 1 ]] || fail "usage: $0 <artifact>... | --self-test"
for artifact in "$@"; do
  check_artifact "$artifact"
done
