//! End-to-end primitive slice: `boltffi generate java` must emit the static
//! GraalVM Java variant and deterministic C shims for the fixture crate.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/java_graalvm_primitives")
}

fn boltffi(arguments: &[&str], build_directory: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_boltffi"))
        .args(arguments)
        .current_dir(fixture())
        .env("CARGO_TARGET_DIR", build_directory)
        .env("CARGO_BUILD_BUILD_DIR", build_directory)
        .output()
        .expect("the boltffi binary runs")
}

fn report(output: &Output) -> String {
    format!(
        "--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    )
}

fn compiler_available() -> bool {
    if cfg!(windows) {
        Command::new("where")
            .arg("cl")
            .output()
            .is_ok_and(|output| output.status.success())
    } else {
        Command::new("cc")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    }
}

#[test]
fn generates_primitive_graalvm_java_variant_deterministically() {
    if !compiler_available() {
        return;
    }
    let build_directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("java_graalvm_primitives");
    let output_directory = build_directory.join("generated-java");

    let first = boltffi(
        &[
            "generate",
            "java",
            "--output",
            output_directory.to_str().expect("output path is UTF-8"),
        ],
        &build_directory,
    );
    assert!(
        first.status.success(),
        "`boltffi generate java` failed:\n{}",
        report(&first),
    );

    let java_file = output_directory.join("com/example/primitives/Primitives.java");
    let shim_file = output_directory.join("graalvm/boltffi_graalvm.c");
    let header_file = output_directory.join("graalvm/boltffi.h");
    let java_source = fs::read_to_string(&java_file).expect("generated Primitives.java");
    let first_shim = fs::read(&shim_file).expect("generated shim source");
    let first_header = fs::read(&header_file).expect("generated C header");

    assert!(java_source.contains("final class Native"));
    assert!(java_source.contains("final class StaticCalls"));
    assert!(java_source.contains(
        "@org.graalvm.nativeimage.c.function.CLibrary(value = \"java_graalvm_primitives_fixture\", requireStatic = true)"
    ));
    assert!(java_source.contains(
        "@org.graalvm.nativeimage.c.function.CFunction(\"boltffi_graalvm_java_graalvm_primitives_fixture_init\")"
    ));
    assert!(java_source.contains(
        "@org.graalvm.nativeimage.c.function.CFunction(\"boltffi_graalvm_java_graalvm_primitives_fixture_shim_boltffi_function_"
    ));
    assert!(java_source.contains(
        "StaticCalls.boltffi_graalvm_java_graalvm_primitives_fixture_shim_boltffi_function_31java_graalvm_primitives_fixture7add_i32("
    ));
    assert!(java_source.contains("public static int addI32(int left, int right)"));
    assert!(java_source.contains("public static boolean echoBool(boolean value)"));
    assert!(!java_source.contains("System.loadLibrary"));
    assert!(!java_source.contains("BoltFFINativeRuntime"));
    assert!(!java_source.contains("static native int boltffi_function_"));

    let shim = String::from_utf8(first_shim.clone()).expect("shim is UTF-8");
    assert!(shim.starts_with("#include \"boltffi.h\"\n"));
    assert!(shim.contains(
        "void boltffi_graalvm_java_graalvm_primitives_fixture_shim_boltffi_function_31java_graalvm_primitives_fixture7add_i32(const uint8_t *args_ptr, uint8_t *out_ptr)"
    ));
    assert!(shim.contains(
        "void boltffi_graalvm_java_graalvm_primitives_fixture_shim_boltffi_function_31java_graalvm_primitives_fixture9echo_bool(const uint8_t *args_ptr, uint8_t *out_ptr)"
    ));
    assert!(shim.contains(
        "boltffi_function_31java_graalvm_primitives_fixture7add_i32((int32_t)(args[0]), (int32_t)(args[1]))"
    ));
    assert!(String::from_utf8_lossy(&first_header).contains("boltffi_function_31java_graal"));

    let second = boltffi(
        &[
            "generate",
            "java",
            "--output",
            output_directory.to_str().expect("output path is UTF-8"),
        ],
        &build_directory,
    );
    assert!(
        second.status.success(),
        "second `boltffi generate java` failed:\n{}",
        report(&second),
    );
    assert_eq!(
        first_shim,
        fs::read(&shim_file).expect("second shim source")
    );
    assert_eq!(
        first_header,
        fs::read(&header_file).expect("second C header")
    );
}
