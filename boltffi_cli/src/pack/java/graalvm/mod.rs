//! Packaging for the opt-in Java GraalVM static-link variant.
//!
//! `pack java` builds the static Java variant sources, one deterministic Rust+shim
//! archive per host target, and a versioned manifest. The classpath helper and
//! generated Maven example consume the manifest and never unpack at application
//! runtime.

mod archive;
mod classpath;
mod manifest;

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::build::BindingExpansion;
use crate::cli::{CliError, Result};
use crate::commands::generate::run_generate_java_with_generations;
use crate::commands::pack::PackJavaOptions;
use crate::config::{Config, TargetSection};
use crate::pack::java::link::build_jvm_native_library;
use crate::pack::java::plan::{
    PreparedJvmPackaging, ensure_java_ir_regeneration, prepare_graalvm_packaging_matrix,
};
use crate::pack::resolve_build_cargo_args;
use crate::reporter::Reporter;
use crate::target::JavaHostTarget;

use self::archive::{CombineArchiveRequest, combine_static_archive, write_deterministic_zip};
use self::manifest::{
    BindingIdentity, GraalvmManifest, MANIFEST_FILE, MANIFEST_SCHEMA_VERSION, PackageIdentity,
    STATIC_MARKER_PATH, StaticVariantArtifact, StaticVariantMarker, TargetArtifact,
    abi_fingerprint, crt_for_triple, extract_cfunction_symbols, file_hash, host_abi_for_triple,
    libc_for_triple, sha256_hex,
};

pub(crate) use self::classpath::{PrepareImageClasspathRequest, prepare_image_classpath};

pub(crate) struct GraalvmPackPlan {
    execution: crate::commands::pack::PackExecutionOptions,
    expansion: BindingExpansion,
    packaging: PreparedJvmPackaging,
}

#[derive(Clone)]
struct StaticJavaVariantInfo {
    artifact: StaticVariantArtifact,
    required_symbols: Vec<String>,
    abi_fingerprint: String,
}

pub(crate) fn prepare_graalvm_pack(
    config: &Config,
    options: &PackJavaOptions,
) -> Result<GraalvmPackPlan> {
    if !config.is_java_graalvm_enabled() {
        return Err(CliError::CommandFailed {
            command: "targets.java.graalvm.enabled = false".to_owned(),
            status: None,
        });
    }
    if !config.should_process_java_graalvm(options.experimental) {
        return Err(CliError::CommandFailed {
            command:
                "java.graalvm is experimental, use --experimental flag or add \"java.graalvm\" to [experimental]"
                    .to_owned(),
            status: None,
        });
    }
    ensure_java_ir_regeneration(options.execution.regenerate)?;
    if options.execution.no_build {
        return Err(CliError::CommandFailed {
            command: "pack java --no-build is unsupported for GraalVM static packaging; rerun without --no-build"
                .to_owned(),
            status: None,
        });
    }
    let build_cargo_args =
        resolve_build_cargo_args(config, TargetSection::Java, &options.execution.cargo_args);
    let expansion = BindingExpansion::resolve(config, &build_cargo_args)?;
    if !expansion.selected_library().builds_staticlib() {
        return Err(CliError::CommandFailed {
            command: "pack java requires the selected Rust library target to build a staticlib for GraalVM static packaging"
                .to_owned(),
            status: None,
        });
    }
    let packaging = prepare_graalvm_packaging_matrix(
        config,
        options.execution.release,
        &options.execution.cargo_args,
        &expansion,
    )?;
    if packaging.packaging_targets.iter().any(|target| {
        target.cargo_context.host_target
            != JavaHostTarget::current().unwrap_or(target.cargo_context.host_target)
    }) {
        return Err(CliError::CommandFailed {
            command: "GraalVM static packaging is host-only in this phase; set targets.java.graalvm.host_targets = [\"current\"]"
                .to_owned(),
            status: None,
        });
    }
    Ok(GraalvmPackPlan {
        execution: options.execution.clone(),
        expansion,
        packaging,
    })
}

pub(crate) fn execute_graalvm_pack(
    config: &Config,
    plan: GraalvmPackPlan,
    reporter: &Reporter,
) -> Result<()> {
    let GraalvmPackPlan {
        execution,
        expansion,
        packaging:
            PreparedJvmPackaging {
                host_targets: _,
                packaging_targets,
            },
    } = plan;
    let output_root = config.java_graalvm_output();
    if execution.regenerate {
        let step = reporter.step("Generating GraalVM static Java bindings through Binding IR");
        run_generate_java_with_generations(
            config,
            Some(output_root.clone()),
            expansion.artifact_name(),
            packaging_targets
                .iter()
                .map(|target| target.binding_generation(&expansion)),
            execution.deny_skipped,
        )?;
        step.finish_success();
    }
    if !output_root.exists() {
        return Err(CliError::FileNotFound(output_root));
    }
    let java_sources = collect_java_sources(&output_root)?;
    if java_sources.is_empty() {
        return Err(CliError::CommandFailed {
            command: format!(
                "no generated Java sources found under '{}'; run `boltffi generate java --experimental` first",
                output_root.display()
            ),
            status: None,
        });
    }
    let source_contents = java_sources
        .iter()
        .map(|path| {
            let absolute = output_root.join(path);
            let bytes = std::fs::read(&absolute).map_err(|source| CliError::ReadFailed {
                path: absolute.clone(),
                source,
            })?;
            let text = String::from_utf8(bytes).map_err(|source| CliError::CommandFailed {
                command: format!(
                    "generated Java source '{}' is not UTF-8: {source}",
                    absolute.display()
                ),
                status: None,
            })?;
            Ok((path.clone(), text))
        })
        .collect::<Result<Vec<_>>>()?;
    let shim_relative = "graalvm/boltffi_graalvm.c".to_owned();
    let header_relative = "graalvm/boltffi.h".to_owned();
    let shim_bytes =
        std::fs::read(output_root.join(&shim_relative)).map_err(|source| CliError::ReadFailed {
            path: output_root.join(&shim_relative),
            source,
        })?;
    let header_bytes = std::fs::read(output_root.join(&header_relative)).map_err(|source| {
        CliError::ReadFailed {
            path: output_root.join(&header_relative),
            source,
        }
    })?;
    let java_source_hashes = source_contents
        .iter()
        .map(|(path, text)| file_hash(path, text.as_bytes()))
        .collect::<Vec<_>>();
    let library_name = expansion.artifact_name().to_owned();
    let package_version = config
        .package
        .version
        .clone()
        .unwrap_or_else(|| expansion.selected_library().package_version().to_owned());
    let package_identity = PackageIdentity {
        name: expansion.selected_library().package_name().to_owned(),
        version: package_version.clone(),
    };
    let java_package = config.java_package();
    let module_name = config.java_module_name();
    let required_symbols = extract_cfunction_symbols(&source_contents);
    let fingerprint = abi_fingerprint(
        &package_identity,
        &java_package,
        &module_name,
        &library_name,
        &java_source_hashes,
        &source_contents
            .iter()
            .map(|(path, text)| (path.clone(), text.as_bytes().to_vec()))
            .collect::<Vec<_>>(),
        &shim_bytes,
        &header_bytes,
    );

    clean_staging(&output_root)?;
    let staging = output_root.join(".boltffi-graalvm-package-staging");
    std::fs::create_dir_all(&staging).map_err(|source| CliError::CreateDirectoryFailed {
        path: staging.clone(),
        source,
    })?;

    let static_variant = {
        let step = reporter.step("Compiling GraalVM static Java variant");
        let result = build_static_variant_jar(
            &output_root,
            &staging,
            &java_sources,
            &library_name,
            &java_package,
            &module_name,
            &package_version,
            &fingerprint,
        );
        if result.is_ok() {
            step.finish_success();
        }
        result?
    };

    let mut targets = Vec::new();
    for packaging_target in &packaging_targets {
        let host_target = packaging_target.cargo_context.host_target;
        let rust_target_triple = packaging_target.cargo_context.rust_target_triple.clone();
        let step = reporter.step(&format!(
            "Building GraalVM static archive for {}",
            host_target.canonical_name()
        ));
        let build_artifacts =
            build_jvm_native_library(packaging_target, execution.release, Some(&expansion), &step)?;
        let static_library_filename = build_artifacts
            .static_library_filename
            .as_ref()
            .ok_or_else(|| CliError::CommandFailed {
                command: format!(
                    "Rust library for '{}' did not produce a static library for GraalVM packaging",
                    host_target.canonical_name()
                ),
                status: None,
            })?;
        let rust_static_library = packaging_target
            .cargo_context
            .artifact_directory()
            .join(static_library_filename);
        if !rust_static_library.is_file() {
            return Err(CliError::FileNotFound(rust_static_library));
        }
        let combined_library_filename = host_target.static_library_filename(&library_name);
        let work_dir = staging.join("work").join(host_target.canonical_name());
        let combined_path = work_dir.join(&combined_library_filename);
        combine_static_archive(CombineArchiveRequest {
            toolchain: &packaging_target.toolchain,
            host_target,
            rust_static_library: &rust_static_library,
            shim_c: &output_root.join(&shim_relative),
            shim_include_directory: &output_root.join("graalvm"),
            output_archive: &combined_path,
            work_directory: &work_dir,
        })?;
        let combined_bytes =
            std::fs::read(&combined_path).map_err(|source| CliError::ReadFailed {
                path: combined_path.clone(),
                source,
            })?;
        let library_sha = sha256_hex(&combined_bytes);
        let library_size = combined_bytes.len() as u64;
        let archive_relative = format!(
            "archives/{}/{}.zip",
            host_target.canonical_name(),
            library_name
        );
        let archive_path = staging.join(&archive_relative);
        let archive_sha = write_deterministic_zip(
            &archive_path,
            &[(combined_library_filename.clone(), combined_bytes)],
        )?;
        let archive_size = std::fs::metadata(&archive_path)
            .map_err(|source| CliError::ReadFailed {
                path: archive_path.clone(),
                source,
            })?
            .len();
        let native_link_search_paths = relocate_native_search_paths(
            &staging,
            host_target.canonical_name(),
            &build_artifacts.native_link_search_paths,
        )?;
        targets.push(TargetArtifact {
            host_target: host_target.canonical_name().to_owned(),
            rust_target_triple: rust_target_triple.clone(),
            host_abi: host_abi_for_triple(&rust_target_triple),
            libc: libc_for_triple(&rust_target_triple),
            crt: crt_for_triple(&rust_target_triple),
            archive: archive::archive_artifact_for(
                archive_relative,
                archive_sha,
                archive_size,
                combined_library_filename,
                library_sha,
                library_size,
            ),
            native_link_search_paths,
            native_dependencies: build_artifacts.native_static_libraries.clone(),
            native_linker_flags: Vec::new(),
            required_symbols: required_symbols.clone(),
        });
        step.finish_success();
    }

    let manifest = GraalvmManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        package: package_identity,
        binding: BindingIdentity {
            java_package,
            module_name,
            library_name,
            abi_fingerprint: fingerprint.clone(),
            java_sources: java_source_hashes,
            shim_source: file_hash(&shim_relative, &shim_bytes),
            header: file_hash(&header_relative, &header_bytes),
            required_symbols,
            static_variant: Some(static_variant.artifact.clone()),
        },
        targets,
    };
    manifest.validate_shape(&staging.join(MANIFEST_FILE))?;
    let manifest_path = staging.join(MANIFEST_FILE);
    manifest.write(&manifest_path)?;

    remove_if_exists(&output_root.join("archives"))?;
    remove_if_exists(&output_root.join("native-deps"))?;
    remove_if_exists(&output_root.join("static"))?;
    remove_if_exists(&output_root.join(MANIFEST_FILE))?;
    move_dir_if_exists(&staging.join("archives"), &output_root.join("archives"))?;
    move_dir_if_exists(
        &staging.join("native-deps"),
        &output_root.join("native-deps"),
    )?;
    move_dir_if_exists(&staging.join("static"), &output_root.join("static"))?;
    std::fs::copy(&manifest_path, output_root.join(MANIFEST_FILE)).map_err(|source| {
        CliError::CopyFailed {
            from: manifest_path,
            to: output_root.join(MANIFEST_FILE),
            source,
        }
    })?;
    std::fs::remove_dir_all(&staging).map_err(|source| CliError::WriteFailed {
        path: staging,
        source,
    })?;
    let _ = static_variant.required_symbols;
    let _ = static_variant.abi_fingerprint;
    Ok(())
}

fn collect_java_sources(root: &Path) -> Result<Vec<String>> {
    let mut sources = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file())
        .filter(|entry| {
            entry
                .path()
                .extension()
                .and_then(|extension| extension.to_str())
                == Some("java")
        })
        .filter_map(|entry| {
            entry
                .path()
                .strip_prefix(root)
                .ok()
                .map(|path| path.to_string_lossy().replace('\\', "/"))
        })
        .filter(|path| !path.starts_with(".boltffi-graalvm-"))
        .collect::<Vec<_>>();
    sources.sort();
    Ok(sources)
}

#[allow(clippy::too_many_arguments)]
fn build_static_variant_jar(
    output_root: &Path,
    staging: &Path,
    java_sources: &[String],
    library_name: &str,
    java_package: &str,
    module_name: &str,
    package_version: &str,
    fingerprint: &str,
) -> Result<StaticJavaVariantInfo> {
    let javac = discover_graalvm_javac()?;
    let classes_dir = staging.join("static-classes");
    remove_if_exists(&classes_dir)?;
    std::fs::create_dir_all(&classes_dir).map_err(|source| CliError::CreateDirectoryFailed {
        path: classes_dir.clone(),
        source,
    })?;
    let mut command = Command::new(&javac);
    command
        .arg("-encoding")
        .arg("UTF-8")
        .arg("-d")
        .arg(&classes_dir);
    for source in java_sources {
        command.arg(output_root.join(source));
    }
    let output = command.output().map_err(|source| CliError::CommandFailed {
        command: format!("run GraalVM javac '{}': {source}", javac.display()),
        status: None,
    })?;
    if !output.status.success() {
        return Err(CliError::CommandFailed {
            command: format!(
                "GraalVM javac failed for static Java variant (set GRAALVM_HOME to the GraalVM JDK used for native-image): {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            status: output.status.code(),
        });
    }
    let marker = StaticVariantMarker {
        schema_version: MANIFEST_SCHEMA_VERSION,
        library_name: library_name.to_owned(),
        java_package: java_package.to_owned(),
        module_name: module_name.to_owned(),
        version: package_version.to_owned(),
        abi_fingerprint: fingerprint.to_owned(),
    };
    let mut marker_bytes =
        serde_json::to_vec_pretty(&marker).map_err(|source| CliError::CommandFailed {
            command: format!("serialize GraalVM static variant marker: {source}"),
            status: None,
        })?;
    marker_bytes.push(b'\n');
    let mut entries = vec![(STATIC_MARKER_PATH.to_owned(), marker_bytes)];
    let mut class_files = walkdir::WalkDir::new(&classes_dir)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file())
        .collect::<Vec<_>>();
    class_files.sort_by_key(|entry| entry.path().to_path_buf());
    for entry in class_files {
        let relative = entry
            .path()
            .strip_prefix(&classes_dir)
            .map_err(|_| CliError::CommandFailed {
                command: "strip static class directory".to_owned(),
                status: None,
            })?
            .to_string_lossy()
            .replace('\\', "/");
        let bytes = std::fs::read(entry.path()).map_err(|source| CliError::ReadFailed {
            path: entry.path().to_path_buf(),
            source,
        })?;
        entries.push((relative, bytes));
    }
    let relative_jar = format!("static/{library_name}-graalvm.jar");
    let jar_path = staging.join(&relative_jar);
    let sha = write_deterministic_zip(&jar_path, &entries)?;
    let size = std::fs::metadata(&jar_path)
        .map_err(|source| CliError::ReadFailed {
            path: jar_path.clone(),
            source,
        })?
        .len();
    remove_if_exists(&classes_dir)?;
    let source_texts = java_sources
        .iter()
        .map(|source| {
            let text = std::fs::read_to_string(output_root.join(source)).unwrap_or_default();
            (source.clone(), text)
        })
        .collect::<Vec<_>>();
    Ok(StaticJavaVariantInfo {
        artifact: StaticVariantArtifact {
            path: relative_jar,
            sha256: sha,
            size,
        },
        required_symbols: extract_cfunction_symbols(&source_texts),
        abi_fingerprint: fingerprint.to_owned(),
    })
}

fn discover_graalvm_javac() -> Result<PathBuf> {
    for variable in ["GRAALVM_HOME", "JAVA_HOME"] {
        if let Some(home) = std::env::var_os(variable).map(PathBuf::from)
            && is_graalvm_home(&home)
            && let Some(javac) = javac_in_home(&home)
        {
            return Ok(javac);
        }
    }
    for command in ["native-image", "native-image.cmd"] {
        if let Ok(native_image) = which::which(command)
            && let Some(bin) = native_image.parent()
            && let Some(home) = bin.parent()
            && let Some(javac) = javac_in_home(home)
        {
            return Ok(javac);
        }
    }
    Err(CliError::CommandFailed {
        command: "GraalVM JDK not found; set GRAALVM_HOME to a GraalVM JDK with native-image/javac so pack java can compile the static Java variant".to_owned(),
        status: None,
    })
}

fn is_graalvm_home(home: &Path) -> bool {
    ["native-image", "native-image.cmd", "native-image.exe"]
        .into_iter()
        .any(|name| home.join("bin").join(name).is_file())
}

fn javac_in_home(home: &Path) -> Option<PathBuf> {
    ["javac", "javac.exe"]
        .into_iter()
        .map(|name| home.join("bin").join(name))
        .find(|path| path.is_file())
}

fn relocate_native_search_paths(
    staging: &Path,
    host_target: &str,
    search_paths: &[String],
) -> Result<Vec<String>> {
    let mut result = Vec::new();
    for (index, search_path) in search_paths.iter().enumerate() {
        let (prefix, raw_path) = split_search_path(search_path);
        let path = Path::new(raw_path);
        if !path.is_absolute() && !raw_path.contains("..") {
            result.push(format!("{prefix}{raw_path}"));
            continue;
        }
        if path.is_dir() {
            let relative = format!("native-deps/{host_target}/{index}");
            let destination = staging.join(&relative);
            copy_directory_files(path, &destination)?;
            result.push(format!("{prefix}{relative}"));
        } else {
            return Err(CliError::CommandFailed {
                command: format!(
                    "GraalVM packaging cannot relocate native link search path '{search_path}'"
                ),
                status: None,
            });
        }
    }
    Ok(result)
}

fn split_search_path(value: &str) -> (&str, &str) {
    for prefix in ["native=", "framework=", "dependency=", "all=", "crate="] {
        if let Some(path) = value.strip_prefix(prefix) {
            return (prefix, path);
        }
    }
    ("", value)
}

fn copy_directory_files(source: &Path, destination: &Path) -> Result<()> {
    std::fs::create_dir_all(destination).map_err(|source_error| {
        CliError::CreateDirectoryFailed {
            path: destination.to_path_buf(),
            source: source_error,
        }
    })?;
    for entry in walkdir::WalkDir::new(source).max_depth(1) {
        let entry = entry.map_err(|source_error| CliError::CommandFailed {
            command: format!(
                "read native dependency directory '{}': {source_error}",
                source.display()
            ),
            status: None,
        })?;
        if entry.file_type().is_file() {
            let name = entry.file_name();
            let target = destination.join(name);
            std::fs::copy(entry.path(), &target).map_err(|source_error| CliError::CopyFailed {
                from: entry.path().to_path_buf(),
                to: target,
                source: source_error,
            })?;
        }
    }
    Ok(())
}

fn move_dir_if_exists(from: &Path, to: &Path) -> Result<()> {
    if let Err(error) = std::fs::rename(from, to)
        && from.exists()
    {
        return Err(CliError::CommandFailed {
            command: format!(
                "move package directory '{}' to '{}': {error}",
                from.display(),
                to.display()
            ),
            status: None,
        });
    }
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            std::fs::remove_dir_all(path).map_err(|source| CliError::WriteFailed {
                path: path.to_path_buf(),
                source,
            })
        }
        Ok(_) => std::fs::remove_file(path).map_err(|source| CliError::WriteFailed {
            path: path.to_path_buf(),
            source,
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(CliError::ReadFailed {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn clean_staging(output_root: &Path) -> Result<()> {
    for entry in std::fs::read_dir(output_root).map_err(|source| CliError::ReadFailed {
        path: output_root.to_path_buf(),
        source,
    })? {
        let entry = entry.map_err(|source| CliError::ReadFailed {
            path: output_root.to_path_buf(),
            source,
        })?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(".boltffi-graalvm-package-staging"))
        {
            remove_if_exists(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::relocate_native_search_paths;

    #[test]
    fn relocates_absolute_search_paths_and_preserves_safe_relative_paths() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("native-deps-source");
        std::fs::create_dir_all(&source).expect("source dir");
        std::fs::write(source.join("libfoo.a"), b"foo").expect("write native dependency");
        let staging = temp.path().join("package");
        std::fs::create_dir_all(&staging).expect("staging");
        let relocated = relocate_native_search_paths(
            &staging,
            "windows-x86_64",
            &[
                format!("native={}", source.display()),
                "native=vendor/lib".to_owned(),
            ],
        )
        .expect("relocate paths");
        assert_eq!(
            relocated,
            vec!["native=native-deps/windows-x86_64/0", "native=vendor/lib"]
        );
        assert_eq!(
            std::fs::read(staging.join("native-deps/windows-x86_64/0/libfoo.a"))
                .expect("relocated file"),
            b"foo"
        );
        assert!(!relocated[0].contains(&temp.path().display().to_string()));
    }
}
