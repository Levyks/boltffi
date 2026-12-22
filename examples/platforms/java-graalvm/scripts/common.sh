#!/usr/bin/env bash
set -euo pipefail

example_root() {
  local scripts_dir
  scripts_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  cd "$scripts_dir/.." && pwd
}

repo_root() {
  local example
  example="$(example_root)"
  cd "$example/../../.." && pwd
}

resolve_boltffi() {
  local requested="${1:-}"
  local repo="$2"
  local candidate
  for candidate in \
    "$requested" \
    "${BOLTFFI:-}" \
    "$repo/target/debug/boltffi" \
    "$repo/target/release/boltffi" \
    "$repo/target/debug/boltffi.exe" \
    "$repo/target/release/boltffi.exe"; do
    if [[ -n "$candidate" && -f "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  if command -v boltffi >/dev/null 2>&1; then
    command -v boltffi
    return 0
  fi
  echo "boltffi CLI not found; build it with 'cargo build -p boltffi_cli --bin boltffi' or pass --boltffi PATH" >&2
  return 1
}

resolve_graalvm_home() {
  local requested="${1:-}"
  local candidate
  for candidate in "$requested" "${GRAALVM_HOME:-}"; do
    if [[ -n "$candidate" && -x "$candidate/bin/native-image" ]]; then
      (cd "$candidate" && pwd)
      return 0
    fi
  done
  if command -v native-image >/dev/null 2>&1; then
    local native
    native="$(command -v native-image)"
    local bin
    bin="$(dirname "$native")"
    dirname "$bin"
    return 0
  fi
  echo "GraalVM JDK not found; set GRAALVM_HOME or pass --graalvm-home pointing at a GraalVM JDK with native-image" >&2
  return 1
}

resolve_java_tool() {
  local home="${JAVA_HOME:-}"
  local tool="$1"
  if [[ -n "$home" && -x "$home/bin/$tool" ]]; then
    printf '%s\n' "$home/bin/$tool"
    return 0
  fi
  if command -v "$tool" >/dev/null 2>&1; then
    command -v "$tool"
    return 0
  fi
  echo "$tool not found; set JAVA_HOME" >&2
  return 1
}

resolve_maven() {
  local requested="${1:-}"
  if [[ -n "$requested" ]]; then
    if [[ -x "$requested" || -f "$requested" ]]; then
      printf '%s\n' "$requested"
      return 0
    fi
    echo "Maven executable not found at $requested" >&2
    return 1
  fi
  if command -v mvn >/dev/null 2>&1; then
    command -v mvn
    return 0
  fi
  echo "Maven not found; install Maven or pass --maven PATH" >&2
  return 1
}
