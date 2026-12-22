use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cli::{CliError, Result};

pub(crate) const MANIFEST_FILE: &str = "manifest.json";
pub(crate) const MANIFEST_SCHEMA_VERSION: u32 = 1;
pub(crate) const STATIC_MARKER_PATH: &str = "META-INF/boltffi/graalvm-variant.json";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct GraalvmManifest {
    pub(crate) schema_version: u32,
    pub(crate) package: PackageIdentity,
    pub(crate) binding: BindingIdentity,
    pub(crate) targets: Vec<TargetArtifact>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct PackageIdentity {
    pub(crate) name: String,
    pub(crate) version: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct BindingIdentity {
    pub(crate) java_package: String,
    pub(crate) module_name: String,
    pub(crate) library_name: String,
    pub(crate) abi_fingerprint: String,
    pub(crate) java_sources: Vec<FileHash>,
    pub(crate) shim_source: FileHash,
    pub(crate) header: FileHash,
    pub(crate) required_symbols: Vec<String>,
    pub(crate) static_variant: Option<StaticVariantArtifact>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct FileHash {
    pub(crate) path: String,
    pub(crate) sha256: String,
    pub(crate) size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct StaticVariantArtifact {
    pub(crate) path: String,
    pub(crate) sha256: String,
    pub(crate) size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct TargetArtifact {
    pub(crate) host_target: String,
    pub(crate) rust_target_triple: String,
    pub(crate) host_abi: String,
    pub(crate) libc: Option<String>,
    pub(crate) crt: Option<String>,
    pub(crate) archive: ArchiveArtifact,
    pub(crate) native_link_search_paths: Vec<String>,
    pub(crate) native_dependencies: Vec<String>,
    pub(crate) native_linker_flags: Vec<String>,
    pub(crate) required_symbols: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ArchiveArtifact {
    pub(crate) path: String,
    pub(crate) sha256: String,
    pub(crate) size: u64,
    pub(crate) library_entry: String,
    pub(crate) library_sha256: String,
    pub(crate) library_size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct StaticVariantMarker {
    pub(crate) schema_version: u32,
    pub(crate) library_name: String,
    pub(crate) java_package: String,
    pub(crate) module_name: String,
    pub(crate) version: String,
    pub(crate) abi_fingerprint: String,
}

impl GraalvmManifest {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|source| CliError::ReadFailed {
            path: path.to_path_buf(),
            source,
        })?;
        let manifest: Self =
            serde_json::from_slice(&bytes).map_err(|source| CliError::CommandFailed {
                command: format!("corrupt GraalVM manifest '{}': {source}", path.display()),
                status: None,
            })?;
        manifest.validate_shape(path)?;
        Ok(manifest)
    }

    pub(crate) fn write(&self, path: &Path) -> Result<()> {
        let mut bytes =
            serde_json::to_vec_pretty(self).map_err(|source| CliError::CommandFailed {
                command: format!("serialize GraalVM manifest: {source}"),
                status: None,
            })?;
        bytes.push(b'\n');
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| CliError::CreateDirectoryFailed {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        std::fs::write(path, bytes).map_err(|source| CliError::WriteFailed {
            path: path.to_path_buf(),
            source,
        })
    }

    pub(crate) fn validate_shape(&self, path: &Path) -> Result<()> {
        let label = &path.display();
        if self.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err(CliError::CommandFailed {
                command: format!(
                    "unsupported GraalVM manifest schema version {} in '{}' (expected {})",
                    self.schema_version, label, MANIFEST_SCHEMA_VERSION
                ),
                status: None,
            });
        }
        if self.package.name.trim().is_empty() || self.package.version.trim().is_empty() {
            return Err(corrupt_manifest(
                label,
                "package name and version are required",
            ));
        }
        let binding = &self.binding;
        if binding.java_package.trim().is_empty()
            || binding.module_name.trim().is_empty()
            || binding.library_name.trim().is_empty()
        {
            return Err(corrupt_manifest(
                label,
                "binding java package, module name and library name are required",
            ));
        }
        validate_sha256(label, "binding.abi_fingerprint", &binding.abi_fingerprint)?;
        validate_relative_path(label, "binding.shim_source.path", &binding.shim_source.path)?;
        validate_relative_path(label, "binding.header.path", &binding.header.path)?;
        validate_sha256(
            label,
            "binding.shim_source.sha256",
            &binding.shim_source.sha256,
        )?;
        validate_sha256(label, "binding.header.sha256", &binding.header.sha256)?;
        if binding.java_sources.is_empty() {
            return Err(corrupt_manifest(
                label,
                "binding.java_sources must list at least one generated Java source",
            ));
        }
        for source in &binding.java_sources {
            validate_relative_path(label, "binding.java_sources.path", &source.path)?;
            validate_sha256(label, "binding.java_sources.sha256", &source.sha256)?;
        }
        if let Some(static_variant) = &binding.static_variant {
            validate_relative_path(label, "binding.static_variant.path", &static_variant.path)?;
            validate_sha256(
                label,
                "binding.static_variant.sha256",
                &static_variant.sha256,
            )?;
        }
        if self.targets.is_empty() {
            return Err(corrupt_manifest(label, "manifest has no target archives"));
        }
        let mut seen_targets = std::collections::BTreeSet::new();
        for target in &self.targets {
            if target.host_target.trim().is_empty() || target.rust_target_triple.trim().is_empty() {
                return Err(corrupt_manifest(
                    label,
                    "target host_target and rust_target_triple are required",
                ));
            }
            if !seen_targets.insert(target.host_target.clone()) {
                return Err(corrupt_manifest(
                    label,
                    &format!("duplicate target '{}'", target.host_target),
                ));
            }
            if target.host_abi != host_abi_for_triple(&target.rust_target_triple) {
                return Err(corrupt_manifest(
                    label,
                    &format!(
                        "target '{}' host_abi '{}' disagrees with rust target '{}'",
                        target.host_target, target.host_abi, target.rust_target_triple
                    ),
                ));
            }
            validate_relative_path(label, "target.archive.path", &target.archive.path)?;
            validate_sha256(label, "target.archive.sha256", &target.archive.sha256)?;
            validate_sha256(
                label,
                "target.archive.library_sha256",
                &target.archive.library_sha256,
            )?;
            validate_relative_name(
                label,
                "target.archive.library_entry",
                &target.archive.library_entry,
            )?;
            for search_path in &target.native_link_search_paths {
                let path = strip_search_path_prefix(search_path);
                validate_relative_path(label, "target.native_link_search_paths", path)?;
            }
        }
        Ok(())
    }

    pub(crate) fn target(&self, requested: &str) -> Result<&TargetArtifact> {
        let normalized = requested.trim();
        self.targets
            .iter()
            .find(|target| {
                target.host_target == normalized || target.rust_target_triple == normalized
            })
            .ok_or_else(|| CliError::CommandFailed {
                command: format!(
                    "GraalVM manifest has no target '{}'; available targets: {}",
                    normalized,
                    self.targets
                        .iter()
                        .map(|target| target.host_target.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                status: None,
            })
    }
}

pub(crate) fn host_abi_for_triple(triple: &str) -> String {
    if triple.contains("windows") {
        let arch = if triple.starts_with("aarch64") {
            "aarch64"
        } else {
            "x86_64"
        };
        let env = if triple.contains("msvc") {
            "msvc"
        } else if triple.contains("gnu") {
            "gnu"
        } else {
            "unknown"
        };
        format!("windows-{arch}-{env}")
    } else if triple.contains("linux") {
        let arch = if triple.starts_with("aarch64") {
            "aarch64"
        } else {
            "x86_64"
        };
        let abi = if triple.contains("musl") {
            "musl"
        } else {
            "gnu"
        };
        format!("linux-{arch}-{abi}")
    } else if triple.contains("darwin") {
        let arch = if triple.starts_with("aarch64") {
            "arm64"
        } else {
            "x86_64"
        };
        format!("darwin-{arch}")
    } else {
        triple.to_owned()
    }
}

pub(crate) fn libc_for_triple(triple: &str) -> Option<String> {
    if triple.contains("linux") {
        if triple.contains("musl") {
            Some("musl".to_owned())
        } else {
            Some("glibc".to_owned())
        }
    } else {
        None
    }
}

pub(crate) fn crt_for_triple(triple: &str) -> Option<String> {
    if triple.contains("windows") {
        if triple.contains("msvc") {
            Some("msvcrt".to_owned())
        } else if triple.contains("gnu") {
            Some("mingw".to_owned())
        } else {
            None
        }
    } else {
        None
    }
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}

pub(crate) fn sha256_file(path: &Path) -> Result<(String, u64)> {
    let bytes = std::fs::read(path).map_err(|source| CliError::ReadFailed {
        path: path.to_path_buf(),
        source,
    })?;
    Ok((sha256_hex(&bytes), bytes.len() as u64))
}

pub(crate) fn file_hash(relative_path: &str, bytes: &[u8]) -> FileHash {
    FileHash {
        path: relative_path.to_owned(),
        sha256: sha256_hex(bytes),
        size: bytes.len() as u64,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn abi_fingerprint(
    package: &PackageIdentity,
    java_package: &str,
    module_name: &str,
    library_name: &str,
    java_sources: &[FileHash],
    source_bytes: &[(String, Vec<u8>)],
    shim_bytes: &[u8],
    header_bytes: &[u8],
) -> String {
    let mut hasher = Sha256::new();
    let mut field = |label: &str, bytes: &[u8]| {
        hasher.update((label.len() as u64).to_le_bytes());
        hasher.update(label.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    };
    field("schema", &MANIFEST_SCHEMA_VERSION.to_le_bytes());
    field("package.name", package.name.as_bytes());
    field("package.version", package.version.as_bytes());
    field("binding.java_package", java_package.as_bytes());
    field("binding.module_name", module_name.as_bytes());
    field("binding.library_name", library_name.as_bytes());
    for source in java_sources {
        let (_, bytes) = source_bytes
            .iter()
            .find(|(path, _)| path == &source.path)
            .expect("java source hash has matching bytes");
        field(&source.path, bytes);
    }
    field("shim", shim_bytes);
    field("header", header_bytes);
    hex::encode(hasher.finalize())
}

pub(crate) fn extract_cfunction_symbols(java_sources: &[(String, String)]) -> Vec<String> {
    let marker = "@org.graalvm.nativeimage.c.function.CFunction(\"";
    let mut symbols = std::collections::BTreeSet::new();
    for (_, source) in java_sources {
        let mut rest = source.as_str();
        while let Some(index) = rest.find(marker) {
            let after = &rest[index + marker.len()..];
            if let Some(end) = after.find('"') {
                let symbol = &after[..end];
                if !symbol.is_empty() {
                    symbols.insert(symbol.to_owned());
                }
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
    }
    symbols.into_iter().collect()
}

pub(crate) fn validate_relative_path(
    label: &dyn std::fmt::Display,
    field: &str,
    path: &str,
) -> Result<()> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains(':')
        || path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(corrupt_manifest(
            label,
            &format!("{field} must be a safe relative path, got '{path}'"),
        ));
    }
    Ok(())
}

fn validate_relative_name(label: &dyn std::fmt::Display, field: &str, name: &str) -> Result<()> {
    validate_relative_path(label, field, name)
}

fn validate_sha256(label: &dyn std::fmt::Display, field: &str, value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(corrupt_manifest(
            label,
            &format!("{field} is not a SHA-256 hex digest"),
        ));
    }
    Ok(())
}

fn strip_search_path_prefix(entry: &str) -> &str {
    ["native=", "framework=", "dependency=", "all=", "crate="]
        .into_iter()
        .find_map(|prefix| entry.strip_prefix(prefix))
        .unwrap_or(entry)
}

fn corrupt_manifest(label: &dyn std::fmt::Display, reason: &str) -> CliError {
    CliError::CommandFailed {
        command: format!("corrupt GraalVM manifest '{label}': {reason}"),
        status: None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FileHash, PackageIdentity, abi_fingerprint, extract_cfunction_symbols, host_abi_for_triple,
        sha256_hex, validate_relative_path,
    };

    #[test]
    fn computes_known_sha256() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn extracts_unique_cfunction_symbols() {
        let sources = vec![
            (
                "A.java".to_owned(),
                "@CFunction(\"a\") static native void a();\n@CFunction(\"b\") static native void b();"
                    .replace("@CFunction", "@org.graalvm.nativeimage.c.function.CFunction"),
            ),
            (
                "B.java".to_owned(),
                "@org.graalvm.nativeimage.c.function.CFunction(\"b\") static native void b();"
                    .to_owned(),
            ),
        ];
        assert_eq!(extract_cfunction_symbols(&sources), vec!["a", "b"]);
    }

    #[test]
    fn rejects_traversal_paths() {
        let label = "manifest";
        assert!(validate_relative_path(&label, "path", "../evil").is_err());
        assert!(validate_relative_path(&label, "path", "/absolute").is_err());
        assert!(validate_relative_path(&label, "path", "a\\b").is_err());
        assert!(validate_relative_path(&label, "path", "a/./b").is_err());
        assert!(validate_relative_path(&label, "path", "archives/linux-x86_64/a.zip").is_ok());
    }

    #[test]
    fn derives_host_abi_from_triples() {
        assert_eq!(
            host_abi_for_triple("x86_64-pc-windows-msvc"),
            "windows-x86_64-msvc"
        );
        assert_eq!(
            host_abi_for_triple("x86_64-unknown-linux-gnu"),
            "linux-x86_64-gnu"
        );
    }

    #[test]
    fn abi_fingerprint_changes_with_source_contents() {
        let package = PackageIdentity {
            name: "demo".to_owned(),
            version: "1.0.0".to_owned(),
        };
        let sources = vec![FileHash {
            path: "Demo.java".to_owned(),
            sha256: sha256_hex(b"one"),
            size: 3,
        }];
        let first = abi_fingerprint(
            &package,
            "com.example",
            "Demo",
            "demo",
            &sources,
            &[("Demo.java".to_owned(), b"one".to_vec())],
            b"shim",
            b"header",
        );
        let second = abi_fingerprint(
            &package,
            "com.example",
            "Demo",
            "demo",
            &sources,
            &[("Demo.java".to_owned(), b"two".to_vec())],
            b"shim",
            b"header",
        );
        assert_ne!(first, second);
    }
}
