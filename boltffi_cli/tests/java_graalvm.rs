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

fn graalvm_home_available() -> bool {
    let Some(home) = std::env::var_os("GRAALVM_HOME") else {
        return false;
    };
    let home = PathBuf::from(home);
    ["native-image", "native-image.cmd", "native-image.exe"]
        .into_iter()
        .any(|name| home.join("bin").join(name).is_file())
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
    assert!(shim.contains("int32_t left = (int32_t)(args[0]);"));
    assert!(shim.contains("int32_t right = (int32_t)(args[1]);"));
    assert!(
        shim.contains("boltffi_function_31java_graalvm_primitives_fixture7add_i32(left, right);")
    );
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

#[test]
fn packs_deterministic_graalvm_package_with_manifest_and_archive() {
    if !compiler_available() || !graalvm_home_available() {
        return;
    }
    let fixture_directory = fixture();
    let graalvm_home = std::env::var_os("GRAALVM_HOME").expect("GraalVM home");
    let run_pack = || {
        let output = Command::new(env!("CARGO_BIN_EXE_boltffi"))
            .args(["pack", "java", "--experimental"])
            .current_dir(&fixture_directory)
            .env("GRAALVM_HOME", &graalvm_home)
            .output()
            .expect("the boltffi binary runs");
        assert!(
            output.status.success(),
            "`boltffi pack java --experimental` failed:\n{}",
            report(&output)
        );
    };

    run_pack();
    let output_root = fixture_directory.join("generated/java");
    let manifest_path = output_root.join("manifest.json");
    let static_jar_path = output_root.join("static/java_graalvm_primitives_fixture-graalvm.jar");
    let manifest_before = fs::read(&manifest_path).expect("manifest after first pack");
    let static_before = fs::read(&static_jar_path).expect("static jar after first pack");
    let manifest_json: serde_json::Value =
        serde_json::from_slice(&manifest_before).expect("manifest is valid JSON");
    let archive_relative = manifest_json["targets"][0]["archive"]["path"]
        .as_str()
        .expect("archive path")
        .to_owned();
    let archive_path = output_root.join(&archive_relative);
    let archive_before = fs::read(&archive_path).expect("archive after first pack");

    run_pack();
    assert_eq!(
        manifest_before,
        fs::read(&manifest_path).expect("manifest after second pack"),
        "manifest must be byte-deterministic"
    );
    assert_eq!(
        static_before,
        fs::read(&static_jar_path).expect("static jar after second pack"),
        "static Java variant must be byte-deterministic"
    );
    assert_eq!(
        archive_before,
        fs::read(&archive_path).expect("archive after second pack"),
        "target archive must be byte-deterministic"
    );

    assert_eq!(manifest_json["schema_version"], 1);
    assert_eq!(
        manifest_json["binding"]["java_package"],
        "com.example.primitives"
    );
    assert_eq!(manifest_json["binding"]["module_name"], "Primitives");
    assert_eq!(
        manifest_json["binding"]["library_name"],
        "java_graalvm_primitives_fixture"
    );
    assert_eq!(manifest_json["targets"].as_array().unwrap().len(), 1);
    let target = &manifest_json["targets"][0];
    let (expected_host, expected_triple) =
        if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            ("windows-x86_64", "x86_64-pc-windows-msvc")
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            ("linux-x86_64", "x86_64-unknown-linux-gnu")
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            ("darwin-arm64", "aarch64-apple-darwin")
        } else {
            ("darwin-x86_64", "x86_64-apple-darwin")
        };
    assert_eq!(target["host_target"], expected_host);
    assert_eq!(target["rust_target_triple"], expected_triple);
    let required = target["required_symbols"].as_array().expect("symbols");
    assert!(
        required
            .iter()
            .any(|symbol| symbol == "boltffi_graalvm_java_graalvm_primitives_fixture_init")
    );
    assert!(required.iter().all(|symbol| {
        symbol.as_str().is_some_and(|value| {
            value.starts_with("boltffi_graalvm_java_graalvm_primitives_fixture_")
        })
    }));
    let archive_bytes = fs::read(&archive_path).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive_bytes)).unwrap();
    let library_entry = target["archive"]["library_entry"]
        .as_str()
        .expect("library entry");
    assert!(zip.by_name(library_entry).is_ok());
}
