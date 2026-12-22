#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=common.sh
source "$script_dir/common.sh"

boltffi_arg=""
graalvm_arg="${GRAALVM_HOME:-}"
maven_arg=""
hotspot_jdk17="${BOLTFFI_JDK17:-}"
hotspot_jdk25="${BOLTFFI_JDK25:-}"
output_name="example-native"
skip_hotspot=0
skip_clean_run=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --boltffi) boltffi_arg="$2"; shift 2 ;;
    --graalvm-home) graalvm_arg="$2"; shift 2 ;;
    --maven) maven_arg="$2"; shift 2 ;;
    --hotspot-jdk17) hotspot_jdk17="$2"; shift 2 ;;
    --hotspot-jdk25) hotspot_jdk25="$2"; shift 2 ;;
    --output-name) output_name="$2"; shift 2 ;;
    --skip-hotspot) skip_hotspot=1; shift ;;
    --skip-clean-run) skip_clean_run=1; shift ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

example="$(example_root)"
repo="$(repo_root)"
boltffi="$(resolve_boltffi "$boltffi_arg" "$repo")"
graalvm_home="$(resolve_graalvm_home "$graalvm_arg")"
mvn="$(resolve_maven "$maven_arg")"

local_repo="$example/local-repo"
bundle_zip="$local_repo/com/example/java-graalvm-example/0.1.0/java-graalvm-example-native-0.1.0.zip"
if [[ ! -f "$bundle_zip" ]]; then
  echo "local repository bundle not found at $bundle_zip; run scripts/install-local.sh first" >&2
  exit 1
fi
repo_url="file://$local_repo"
repo_url="${repo_url// /%20}"

(cd "$example" && "$mvn" -q -U "-Dboltffi.repo.url=$repo_url" package)
maven_classpath_file="$example/target/maven-classpath.txt"
(cd "$example" && "$mvn" -q -U "-Dboltffi.repo.url=$repo_url" dependency:build-classpath \
  "-Dmdep.outputFile=$maven_classpath_file" "-DincludeScope=runtime")

consumer_classes="$example/target/classes"
maven_classpath="$(tr -d '\r\n' < "$maven_classpath_file")"
hotspot_classpath="$consumer_classes:$maven_classpath"

class_hashes() {
  local dir="$1"
  (cd "$dir" && find . -name '*.class' -type f | sort | while IFS= read -r file; do
    printf '%s %s\n' "$(sha256sum "$file" | awk '{print $1}')" "$file"
  done)
}
class_hashes_before="$(class_hashes "$consumer_classes")"
if [[ -z "$class_hashes_before" ]]; then
  echo "Maven did not produce any consumer class files" >&2
  exit 1
fi

run_hotspot() {
  local label="$1"
  local jdk_home="$2"
  if [[ -z "$jdk_home" ]]; then
    echo "[skip] HotSpot $label not configured" >&2
    return 0
  fi
  local java="$jdk_home/bin/java"
  if [[ ! -x "$java" ]]; then
    echo "HotSpot $label java executable not found at $java" >&2
    exit 1
  fi
  local output
  output="$("$java" -ea -cp "$hotspot_classpath" com.example.graalvm.ExampleConsumer)"
  if [[ "$output" != *GRAALVM_EXAMPLE_OK* ]]; then
    echo "HotSpot $label run did not report GRAALVM_EXAMPLE_OK" >&2
    exit 1
  fi
  echo "HotSpot $label: GRAALVM_EXAMPLE_OK"
}
if [[ "$skip_hotspot" -eq 0 ]]; then
  run_hotspot 17 "$hotspot_jdk17"
  run_hotspot 25 "$hotspot_jdk25"
fi

package_dir="$example/target/graalvm-package"
rm -rf "$package_dir"
mkdir -p "$package_dir"
jar="$(resolve_java_tool jar)"
(cd "$package_dir" && "$jar" xf "$bundle_zip")

input_classpath_file="$example/target/image-classpath-input.txt"
printf '%s:%s' "$consumer_classes" "$maven_classpath" > "$input_classpath_file"

image_directory="$example/target/image-classpath"
"$boltffi" java-image-classpath \
  --manifest "$package_dir/manifest.json" \
  --output "$image_directory" \
  --classpath-file "$input_classpath_file"

args_file="$image_directory/native-image.args"
native_image="$graalvm_home/bin/native-image"
output_base="$example/target/$output_name"
exe_path="$output_base"
map_path="$example/target/$output_name.map"
rm -f "$exe_path" "$map_path"

set +e
"$native_image" --no-fallback "@$args_file" \
  "-H:NativeLinkerOption=-Wl,-Map=$map_path" \
  -o "$output_base" com.example.graalvm.ExampleConsumer \
  2>&1 | tee "$example/target/$output_name.build.log"
native_exit=${PIPESTATUS[0]}
set -e
if [[ "$native_exit" -ne 0 ]]; then
  echo "native-image failed with exit code $native_exit" >&2
  exit "$native_exit"
fi

class_hashes_after="$(class_hashes "$consumer_classes")"
if [[ "$class_hashes_before" != "$class_hashes_after" ]]; then
  echo "Consumer class files changed during the Native Image build" >&2
  exit 1
fi
echo "Consumer class hashes unchanged across HotSpot and Native Image builds"

if [[ ! -f "$map_path" ]]; then
  echo "Native Image did not produce a link map at $map_path" >&2
  exit 1
fi
if ! grep -q 'boltffi_graalvm_java_graalvm_example_shim_' "$map_path"; then
  echo "link map $map_path does not contain generated static symbols" >&2
  exit 1
fi
echo "Link map contains generated static symbols"

if command -v readelf >/dev/null 2>&1; then
  dynamic="$(readelf -d "$exe_path")"
  if grep -E 'java_graalvm_example(_jni)?\.so' <<<"$dynamic" >/dev/null; then
    echo "Native executable imports a BoltFFI shared library" >&2
    exit 1
  fi
  echo "ELF dynamic dependencies verified: no BoltFFI shared library"
fi

native_output="$("$exe_path")"
if [[ "$native_output" != *GRAALVM_EXAMPLE_OK* ]]; then
  echo "Native Image executable did not report GRAALVM_EXAMPLE_OK" >&2
  exit 1
fi
echo "Native Image: GRAALVM_EXAMPLE_OK"

if [[ "$skip_clean_run" -eq 0 ]]; then
  clean_root="$(mktemp -d)"
  clean_exe="$clean_root/$(basename "$exe_path")"
  cp "$exe_path" "$clean_exe"
  chmod +x "$clean_exe"
  clean_output="$(env -i PATH=/usr/bin:/bin "$clean_exe")"
  rm -rf "$clean_root"
  if [[ "$clean_output" != *GRAALVM_EXAMPLE_OK* ]]; then
    echo "Clean Native Image run did not report GRAALVM_EXAMPLE_OK" >&2
    exit 1
  fi
  echo "Clean-machine Native Image run: GRAALVM_EXAMPLE_OK"
fi

echo "NATIVE_BUILD_OK"
