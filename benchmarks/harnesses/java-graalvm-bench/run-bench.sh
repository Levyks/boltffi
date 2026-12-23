#!/usr/bin/env bash
# Linux/macOS counterpart of run-bench.ps1: same programs, checks, gate and statistics.
# Usage: run-bench.sh [-b all|static|jni|none] [-r runs] [-f filter] [-s] (-s: build and check only)
set -euo pipefail
export LC_ALL=C
build=all runs=5 filter='' measure=1
while getopts b:r:f:s opt; do
    case $opt in
        b) build=$OPTARG ;;
        r) runs=$OPTARG ;;
        f) filter=$OPTARG ;;
        s) measure=0 ;;
        *) exit 2 ;;
    esac
done
root=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$root/../../.." && pwd)
graal=${GRAALVM_HOME:-${JAVA_HOME:?set GRAALVM_HOME}}
export GRAALVM_HOME=$graal JAVA_HOME=$graal
boltffi=${BOLTFFI:-$repo/target/debug/boltffi}
out=$root/build
generated=$root/rust/generated
consumer=$out/consumer
jvm_classes=$out/jvm-classes
main=io.example.ffibench.BenchMain
mkdir -p "$out"

logged() { # log file, command...
    local log=$1
    shift
    "$@" >"$log" 2>&1 || { tail -n 60 "$log" >&2; echo "failed: $1 (see $log)" >&2; return 1; }
}

build_image() { # variant, native-image arguments...
    local name=$1
    shift
    logged "$out/$name-instrumented.log" "$graal/bin/native-image" --no-fallback -J-Xmx6g "$@" --pgo-instrument -o "$out/$name-instrumented" $main
    logged "$out/$name-train.log" "$out/$name-instrumented" "-XX:ProfilesDumpFile=$out/$name.iprof" train
    logged "$out/$name.log" "$graal/bin/native-image" --no-fallback -J-Xmx6g "$@" "--pgo=$out/$name.iprof" -o "$out/$name" $main
}

if [[ $build != none ]]; then
    (cd "$root/rust" && logged "$out/pack.log" "$boltffi" pack java --release --experimental)

    # Compile the consumer once against the JNI artifact, then reuse the bytecode.
    rm -rf "$jvm_classes" "$consumer"
    find "$generated/jvm/io" -name '*.java' -print0 |
        xargs -0 "$graal/bin/javac" --release 17 -nowarn -d "$jvm_classes"
    cp -r "$generated/jvm/native" "$jvm_classes"
    "$graal/bin/javac" --release 21 -nowarn -cp "$jvm_classes" -d "$consumer" "$root/java/io/example/ffibench/BenchMain.java"

    # Dynamic JNI needs reachability metadata for every class its glue looks up.
    logged "$out/agent.log" "$graal/bin/java" \
        "-agentlib:native-image-agent=config-output-dir=$jvm_classes/META-INF/native-image/ffi-bench" \
        -cp "$consumer:$jvm_classes" $main check
fi
# One image after the other when BENCH_SERIAL is set, for machines short of memory.
pids=()
if [[ $build == all || $build == jni ]]; then
    build_image jni -cp "$consumer:$jvm_classes" '-H:IncludeResources=native/.*' &
    pids+=($!)
    if [[ -n ${BENCH_SERIAL:-} ]]; then wait "${pids[0]}"; pids=(); fi
fi
if [[ $build == all || $build == static ]]; then
    printf '%s' "$consumer:$jvm_classes" >"$out/classpath.txt"
    "$boltffi" java-image-classpath --manifest "$generated/graalvm/manifest.json" --output "$out/static-image" --classpath-file "$out/classpath.txt"
    build_image static "@$out/static-image/native-image.args" &
    pids+=($!)
fi
for pid in "${pids[@]}"; do wait "$pid"; done

for name in jni static; do
    # A bound also catches a process that finishes its work but never exits.
    logged "$out/$name-check.log" timeout 60 "$out/$name" check
    echo "$name: $(tail -n 1 "$out/$name-check.log")"
done
((measure)) || exit 0

# Other programs can slow a pass down by half. The cheapest call is timed around
# every pass, always with the same executable, and a pass is dropped when that
# probe was more than 15% slower than the best probe seen.
probe() { "$out/jni" run primitive/noop 2>/dev/null | awk -F, '/^RESULT,/ { print $3; exit }'; }
max() { awk -v a="$1" -v b="$2" 'BEGIN { print (a > b) ? a : b }'; }
kept_passes() {
    awk -v best="$best" '$2 <= 1.15 * best { print $1 }' "$passes/worst"
}
passes=$out/passes
rm -rf "$passes"
mkdir -p "$passes"
: >"$passes/worst"
last=$(probe)
best=$last
count=0 kept=0
while ((kept < runs && count < 3 * runs)); do
    worst=$last
    if ((count % 2)); then order='static jni'; else order='jni static'; fi
    for name in $order; do
        "$out/$name" run "$filter" >"$passes/$count.$name" 2>/dev/null
        last=$(probe)
        worst=$(max "$worst" "$last")
        best=$(awk -v a="$best" -v b="$last" 'BEGIN { print (a < b) ? a : b }')
    done
    echo "$count $worst" >>"$passes/worst"
    count=$((count + 1))
    kept=$(kept_passes | wc -l)
done
echo "kept $kept of $count passes, best probe $best ns"
((kept >= runs)) || echo 'warning: the machine was too busy for the requested number of clean passes' >&2
((kept)) || exit 1

for pass in $(kept_passes); do
    for name in jni static; do
        awk -F, -v name=$name '/^RESULT,/ { print $2, name, $3 }' "$passes/$pass.$name"
    done
done | sort -k1,1 -k2,2 -k3,3g | awk '
    { n[$1, $2]++; value[$1, $2, n[$1, $2]] = $3; if (!($1 in seen)) { seen[$1]; order[++total] = $1 } }
    END {
        print "scenario,jni_ns,static_ns,speedup,clear"
        for (i = 1; i <= total; i++) {
            s = order[i]
            jni = value[s, "jni", int(n[s, "jni"] / 2) + 1]
            static = value[s, "static", int(n[s, "static"] / 2) + 1]
            # Whether the slowest static pass still beat the fastest JNI pass.
            clear = value[s, "static", n[s, "static"]] < value[s, "jni", 1]
            printf "%s,%.2f,%.2f,%.2f,%s\n", s, jni, static, jni / static, clear ? "True" : "False"
        }
    }' >"$out/results.csv"
tr , '\t' <"$out/results.csv" | expand -t 32,44,56,66
awk -F, 'NR > 1 { total++; if ($4 > 1) faster++; if ($5 == "True") clear++ }
    END { printf "static faster in %d of %d\nclear of noise in %d\n", faster, total, clear }' "$out/results.csv"
