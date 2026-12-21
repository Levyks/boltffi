# Java GraalVM primitives fixture

Small crate driving the first end-to-end GraalVM static slice: synchronous free
functions with direct primitive crossings.

```powershell
# Generate the static Java variant (requires `cl`/`cc` on PATH for host toolchain discovery)
boltffi generate java --output generated/java

# Build the Rust archive and generated C shim with MSVC, combine them, then
# run native-image on an isolated classpath containing the generated Java classes.
# The generated `@CLibrary` name is `java_graalvm_primitives_fixture`.
```

The generated output is:

- `com/example/primitives/Primitives.java` — public API + private static `Native`
  implementation + `StaticCalls` (`@CLibrary(requireStatic = true)` / `@CFunction`)
- `graalvm/boltffi.h` — shared C ABI header
- `graalvm/boltffi_graalvm.c` — thin C forwarding shims
