#!/usr/bin/env bash
# Regenerates java_reference.txt and validator_reference.tsv by compiling and running the ORIGINAL Java
# engine packages this crate ports (backend/engine: state, action, rng, config,
# hash, map, kardashev, validation), the two shared test
# fixture classes, and the *Dump.java files next to this script. Needs a JDK >= 21 and the Jackson 2.x jars
# (annotations, core, databind, datatype-jdk8); no Maven, no network.
#
#   JACKSON_LIB=/dir/with/jackson/jars ./regen_java_reference.sh
#
# The Rust tests embed values from java_reference.txt (and tests/data/*, which
# are its STATE_JSON / STATE_CANON / RESP_JSON lines); after regenerating, diff
# the file and update those tests if anything moved. (Key order inside the
# STATE_JSON maps varies from run to run: the Java state uses Map.copyOf.)
#
# validator_reference.tsv is the verdict of the original ActionValidator over
# the matrix built by ValidatorReferenceDump.java; tests/validation_reference.rs
# replays it against the Rust validator. It is byte-stable across runs.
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
  $(find "$pkg/state" "$pkg/action" "$pkg/rng" "$pkg/config" "$pkg/hash" "$pkg/map" "$pkg/kardashev" -name '*.java') \
  "$pkg/validation/RejectionReason.java" "$pkg/validation/ValidationResult.java" \
  "$pkg/validation/ActionValidator.java" "$here/ValidatorReferenceDump.java" \
  "$test/validation/Fixtures.java" "$test/resolve/ResolveFixtures.java" \
  "$here/ValidationFixturesDump.java" "$here/ResolveFixturesDump.java" "$here/JavaReferenceDump.java"
java -cp "$cp$out" JavaReferenceDump "$src/resources/balance" > "$here/java_reference.txt"
echo "wrote $here/java_reference.txt"
java -cp "$cp$out" com.stellarcompact.engine.validation.ValidatorReferenceDump \
  "$src/resources/balance" > "$here/validator_reference.tsv"
echo "wrote $here/validator_reference.tsv"
