# Java + GraalVM Static Native Image Maven example

This example is a complete consumer of the opt-in Java GraalVM static variant:

- `rust/` is a small BoltFFI crate whose `[targets.java.jvm]` and
  `[targets.java.graalvm]` outputs are both enabled.
- `consumer/` is one Java application compiled **once** with `javac --release 17`
  against the ordinary JVM artifact.
- `scripts/install-local.*` runs `boltffi pack java --experimental`, compiles the
  generated JVM variant into a Maven-layout JAR, and stores the matching GraalVM
  package (manifest, static Java variant JAR, target archive, generated sources)
  as a ZIP in `local-repo/`.
- `scripts/build-native.*` resolves the consumer through Maven, prepares an
  isolated Native Image classpath with `boltffi java-image-classpath`, builds
  with `native-image --no-fallback`, checks the link map/imports, and runs the
  same compiled consumer classes on HotSpot 17, HotSpot 25, and Native Image.
  It also copies the executable to a clean directory and runs it with only the
  normal OS runtime on `PATH`.

## Requirements

- Windows x64 with MSVC Build Tools, or Linux x64 with `clang`/`gcc` and `ar`
  (`llvm-ar` also works). macOS archive combination is implemented but is not
  part of the validated Phase 3 platform matrix.
- Rust (`cargo`, `rustc`) and a BoltFFI CLI built from this checkout:

  ```bash
  cargo build -p boltffi_cli --bin boltffi --release
  ```

- JDK 17 (and, for the HotSpot comparison, JDK 25) plus a GraalVM JDK 25 with
  `native-image` and `javac` (set `GRAALVM_HOME` or pass `-GraalVmHome` /
  `--graalvm-home`).
- Maven 3.9+ (`mvn` on `PATH` or pass `-Maven` / `--maven`).

On Windows the scripts load `vcvars64.bat` automatically when `cl.exe` is not
on `PATH`, so they also work from a normal PowerShell terminal.

## Run it

PowerShell:

```powershell
pwsh -File scripts/install-local.ps1 `
  -Boltffi ../../../../target/release/boltffi.exe `
  -GraalVmHome C:\path\to\graalvm

pwsh -File scripts/build-native.ps1 `
  -Boltffi ../../../../target/release/boltffi.exe `
  -GraalVmHome C:\path\to\graalvm `
  -Maven C:\path\to\maven\bin\mvn.cmd `
  -HotSpotJdk17 C:\path\to\jdk-17 `
  -HotSpotJdk25 C:\path\to\jdk-25
```

Linux/macOS shell:

```bash
bash scripts/install-local.sh --boltffi ../../../../target/release/boltffi --release
bash scripts/build-native.sh \
  --boltffi ../../../../target/release/boltffi \
  --graalvm-home /path/to/graalvm \
  --hotspot-jdk17 /path/to/jdk-17 \
  --hotspot-jdk25 /path/to/jdk-25
```

Successful runs end with `LOCAL_INSTALL_OK` and `NATIVE_BUILD_OK`.

The Native Image command is reproducible from the generated argfile:

```bash
native-image --no-fallback @target/image-classpath/native-image.args \
  -o target/example-native com.example.graalvm.ExampleConsumer
```

`target/image-classpath/image-classpath.json` records the exact replaced JVM
artifact, static variant, unpacked archive, isolated classpath, and linker
options. `target/example-native.map` and `target/example-native.build.log` keep
the linker map and full Native Image log.

## What the isolation tool checks

`boltffi java-image-classpath` is the build-time selection boundary. It:

1. Verifies the manifest schema, every generated source/shim/header hash, the
   static variant marker and ABI fingerprint, and the target archive SHA-256 and
   size before doing anything with the linker.
2. Unpacks the target archive into a content-addressed directory under
   `target/image-classpath/native/<archive-sha256>` with a lock + atomic staging
   directory, path-traversal/symlink/duplicate-entry rejection, and per-file
   hash verification. It is never executed or unpacked by the application.
3. Validates the archive contains every C symbol referenced by the generated
   Java `@CFunction` declarations.
4. Finds the exact JVM binding artifact on the input classpath and replaces it
   in place with the static Java variant. It fails on:
   - missing JVM binding artifact;
   - duplicate binding artifacts or binding classes;
   - mixed artifact versions;
   - both JVM and static variants present at once;
   - shaded JARs that contain binding classes plus other application classes;
   - named modules (`module-info.class`);
   - a manifest without the current host target or an explicitly wrong host
     target.
5. Copies only the isolated entries into `target/image-classpath` and writes
   `classpath.txt`, `linker-options.txt`, `native-image.args`, and the report.
   The Native Image build never uses the original JVM artifact.

Negative checks are covered by unit tests in
`boltffi_cli/src/pack/java/graalvm/` and can also be reproduced by deleting the
archived ZIP, corrupting the manifest/archive, swapping in a different binding
version, or putting both variant JARs on the input classpath; each fails with an
actionable error instead of falling back to the JVM loader.

## Maven and Gradle limits

A Maven classifier or a shared POM is **not** sufficient selection: both
variants can remain on the classpath, an older transitive JVM dependency can
win, and search order is not a contract. This example therefore keeps the
normal JVM coordinates unchanged and makes the static package a separate
build-time input that is explicitly isolated.

Maven is validated through `pom.xml` + the scripts. For a real publication, keep
the JVM artifact on normal consumers and publish the static package bundle as a
separate versioned artifact (or classifier with an explicit extraction step);
put it in a Maven profile/build step, never on the default runtime classpath.
The scripts pass `-Dboltffi.repo.url=file://.../local-repo` so Maven resolves
the locally built JVM JAR from this checkout's temporary repository.

Gradle selection is a documented follow-up, not shipped as a plugin in Phase 3.
A Gradle task can reproduce the same flow: use a normal `java`/`application`
classpath for compile/HotSpot, write that classpath to a file, call
`boltffi java-image-classpath --manifest ... --output ... --classpath-file ...`,
and pass `@.../native-image.args` to `native-image` in a dedicated task. The
same failures apply: duplicate binding classes, mixed versions, both variants,
shaded JARs, named modules, and wrong targets must fail instead of relying on
Gradle ordering. Shaded/self-contained consumer JARs and JPMS named modules are
explicitly rejected by the classpath auditor.

## Package layout

`rust/generated/graalvm/` (and the same tree inside the installed bundle ZIP):

```text
manifest.json                         versioned identity + target metadata
com/example/graalvm/Example.java      generated public API + private static Native
graalvm/boltffi.h                     shared generated C ABI header
graalvm/boltffi_graalvm.c             generated compiler-checked C shims
static/java_graalvm_example-graalvm.jar  compiled static Java variant + marker
archives/<host-target>/java_graalvm_example.zip  deterministic Rust+shim archive
native-deps/<host-target>/...         relocated native link paths, when needed
```

`manifest.json` records schema version, package/binding identity, Java package and
module name, library name, common ABI fingerprint, hashes of generated Java
sources/shim/header/static variant, per-target host target, Rust triple, host
ABI, libc/CRT constraints, archive/library hashes and sizes, required C
symbols, and native link search paths/dependencies/flags. Paths are relative;
no developer-specific absolute paths are emitted.

## Current platform and scope notes

- Packaging is host-only: one matching archive per host target, no cross-build
  promise. The manifest is structured as a target list so more targets can be
  added with one package.
- The generated Java target remains experimental behind `--experimental` or
  `experimental = ["java.graalvm"]`; default JVM generation and packaging are
  unchanged when the GraalVM target is disabled.
- Two independent Rust static libraries in one executable still need an
  aggregate link unit or an explicit duplicate-definition policy; see
  `boltffi_backend/src/bridge/graalvm_static/mod.rs`. This example links one
  generated library.
