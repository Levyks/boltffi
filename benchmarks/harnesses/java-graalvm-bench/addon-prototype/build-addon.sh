#!/usr/bin/env bash
# Linux counterpart of build-addon.ps1; also derives and packs the add-on.
# Needs the images from run-bench.sh first.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
graal=${GRAALVM_HOME:-$JAVA_HOME} main=io.example.ffibench.BenchMain
python3 addon-prototype/make_addon.py rust/generated io.example.ffibench ffi_bench build/addon
mkdir -p build/addon/classes
"$graal/bin/javac" -nowarn -cp build/jvm-classes -d build/addon/classes build/addon/src/io/example/ffibench/*.java
mapfile -t system < <(sed -n 's/.*NativeLinkerOption=-l\([A-Za-z0-9_]*\).*/\1/p' build/static-image/native-image.args)
python3 addon-prototype/pack_addon.py build/jvm-classes build/addon io.example.ffibench ffi_bench linux-x86_64 build/static-image/native/*/libffi_bench.a "${system[@]}"
common=(--no-fallback -J-Xmx6g -cp "build/consumer:build/addon/ffi_bench.jar:build/addon/ffi_bench-native-static-linux-x86_64.jar")
"$graal/bin/native-image" "${common[@]}" --pgo-instrument -o build/addon-instrumented $main >build/addon-instrumented.log 2>&1 || { tail -40 build/addon-instrumented.log; exit 1; }
build/addon-instrumented -XX:ProfilesDumpFile=build/addon.iprof train >build/addon-train.log 2>&1
"$graal/bin/native-image" "${common[@]}" --pgo=build/addon.iprof -o build/addon-image $main >build/addon.log 2>&1 || { tail -40 build/addon.log; exit 1; }
timeout 60 build/addon-image check
