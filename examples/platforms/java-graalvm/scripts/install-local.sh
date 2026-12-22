#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=common.sh
source "$script_dir/common.sh"

boltffi_arg=""
graalvm_arg="${GRAALVM_HOME:-}"
release=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --boltffi) boltffi_arg="$2"; shift 2 ;;
    --graalvm-home) graalvm_arg="$2"; shift 2 ;;
    --release) release=1; shift ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

example="$(example_root)"
repo="$(repo_root)"
boltffi="$(resolve_boltffi "$boltffi_arg" "$repo")"
graalvm_home="$(resolve_graalvm_home "$graalvm_arg")"
export GRAALVM_HOME="$graalvm_home"
javac="$(resolve_java_tool javac)"
jar="$(resolve_java_tool jar)"

rust_dir="$example/rust"
pack_args=(pack java --experimental)
if [[ "$release" -eq 1 ]]; then
  pack_args+=(--release)
fi
(cd "$rust_dir" && "$boltffi" "${pack_args[@]}")

jvm_output="$rust_dir/generated/jvm"
graalvm_output="$rust_dir/generated/graalvm"
if [[ ! -f "$graalvm_output/manifest.json" ]]; then
  echo "packaging did not produce $graalvm_output/manifest.json" >&2
  exit 1
fi

classes_dir="$example/target/jvm-classes"
rm -rf "$classes_dir"
mkdir -p "$classes_dir"
mapfile -t java_sources < <(find "$jvm_output" -name '*.java' -type f | sort)
if [[ ${#java_sources[@]} -eq 0 ]]; then
  echo "no generated JVM Java sources found under $jvm_output" >&2
  exit 1
fi
"$javac" --release 17 -encoding UTF-8 -d "$classes_dir" "${java_sources[@]}"
if [[ -d "$jvm_output/native" ]]; then
  cp -R "$jvm_output/native" "$classes_dir/native"
fi

metadata_dir="$classes_dir/META-INF/maven/com.example/java-graalvm-example"
mkdir -p "$metadata_dir"
cat > "$metadata_dir/pom.properties" <<'EOF'
groupId=com.example
artifactId=java-graalvm-example
version=0.1.0
EOF

local_repo="$example/local-repo"
rm -rf "$local_repo"
artifact_dir="$local_repo/com/example/java-graalvm-example/0.1.0"
mkdir -p "$artifact_dir"

jar_path="$artifact_dir/java-graalvm-example-0.1.0.jar"
(cd "$classes_dir" && "$jar" cf "$jar_path" .)

cat > "$artifact_dir/java-graalvm-example-0.1.0.pom" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0"
         xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
         xsi:schemaLocation="http://maven.apache.org/POM/4.0.0 https://maven.apache.org/xsd/maven-4.0.0.xsd">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>java-graalvm-example</artifactId>
  <version>0.1.0</version>
  <packaging>jar</packaging>
</project>
EOF

bundle_path="$artifact_dir/java-graalvm-example-native-0.1.0.zip"
(cd "$graalvm_output" && "$jar" cf "$bundle_path" .)

echo "Installed JVM artifact: $jar_path"
echo "Installed GraalVM native package bundle: $bundle_path"
echo "LOCAL_INSTALL_OK"
