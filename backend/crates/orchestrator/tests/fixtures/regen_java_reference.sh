#!/usr/bin/env bash
# Regenerates the JVM reference matches (*.jsonl.gz next to this script) by compiling
# and running the ORIGINAL Java engine + galaxy generator + orchestrator
# (sovereign/, match/, promotion/ - everything except tick/, whose TickOrchestrator
# needs Java 25 StructuredTaskScope and whose Seat needs agent-runtime/Spring AI)
# with OrchestratorReferenceDump.java. Needs a JDK >= 21 and the Jackson 2.x jars
# (annotations, core, databind, datatype-jdk8); no Maven, no network.
#
#   JACKSON_LIB=/dir/with/jackson/jars ./regen_java_reference.sh
#
# tests/jvm_parity.rs replays every file against the Rust fog builder, bots,
# validator and resolver. The files are deterministic except for the key order
# inside the state maps (the Java state uses Map.copyOf), which no test depends on.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../../../.." && pwd)"
engine="$repo/backend/engine/src/main"
galaxy="$repo/backend/galaxy/src/main/java/com/stellarcompact/galaxy/gen"
orch="$repo/backend/orchestrator/src/main/java/com/stellarcompact/orchestrator"
jackson_lib="${JACKSON_LIB:-/opt/gradle-8.14.3/lib}"
cp="$(ls "$jackson_lib"/jackson-{annotations,core,databind,datatype-jdk8}-*.jar | tr '\n' ':')"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
unset JAVA_TOOL_OPTIONS _JAVA_OPTIONS
# shellcheck disable=SC2046
javac -proc:none -cp "$cp" -d "$out" \
  $(find "$engine/java" "$galaxy" "$orch/sovereign" "$orch/match" "$orch/promotion" \
      -name '*.java' ! -name '*Module.java') \
  "$here/OrchestratorReferenceDump.java"
java -cp "$cp$out" com.stellarcompact.orchestrator.sovereign.OrchestratorReferenceDump \
  "$engine/resources/balance" "$here"
ls -l "$here"/*.jsonl.gz
