#!/usr/bin/env bash
# Regenerates java_reference.json by compiling and running the ORIGINAL Java
# galaxy module (backend/galaxy) together with JavaReferenceDump.java.
# Needs only a JDK >= 21 (no Maven, no network).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../../../.." && pwd)"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
unset JAVA_TOOL_OPTIONS _JAVA_OPTIONS
# shellcheck disable=SC2046
javac -d "$out" $(find "$repo/backend/galaxy/src/main/java" -name '*.java') "$here/JavaReferenceDump.java"
java -cp "$out" com.stellarcompact.galaxy.gen.JavaReferenceDump > "$here/java_reference.json"
echo "wrote $here/java_reference.json"
