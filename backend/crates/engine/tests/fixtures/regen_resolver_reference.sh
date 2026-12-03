#!/usr/bin/env bash
# Regenerates the resolver reference dumps next to this script by compiling and
# running the ORIGINAL Java engine (backend/engine, every main package), the
# golden replay scenario of its test suite, and ResolverReferenceDump.java:
#
#   resolver_replay_reference.txt        golden replay: per-tick hashes + events
#   resolver_differential_<name>.jsonl   generated matches: batches, per-tick
#                                        hashes, events, per-sub-resolution digests
#
# tests/resolver_reference.rs replays them against the Rust resolver and demands
# exact equality. The output is byte-stable across runs. Needs a JDK >= 21 and
# the Jackson 2.x jars (annotations, core, databind, datatype-jdk8); no network.
#
#   JACKSON_LIB=/dir/with/jackson/jars ./regen_resolver_reference.sh
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../../../.." && pwd)"
src="$repo/backend/engine/src/main"
pkg="$src/java/com/stellarcompact/engine"
test="$repo/backend/engine/src/test/java/com/stellarcompact/engine"
jackson_lib="${JACKSON_LIB:-/opt/gradle-8.14.3/lib}"
cp="$(ls "$jackson_lib"/jackson-{annotations,core,databind,datatype-jdk8}-*.jar | tr '\n' ':')"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
unset JAVA_TOOL_OPTIONS _JAVA_OPTIONS
# shellcheck disable=SC2046
javac -proc:none -cp "$cp" -d "$out" \
  $(find "$pkg" -name '*.java') \
  "$test/replay/ReplayScenario.java" \
  "$here/ReplayScenarioAccess.java" "$here/ResolverReferenceDump.java"
java -cp "$cp$out:$src/resources" com.stellarcompact.engine.resolve.ResolverReferenceDump \
  "$src/resources/balance" "$here"
echo "wrote $here/resolver_replay_reference.txt and resolver_differential_*.jsonl"
