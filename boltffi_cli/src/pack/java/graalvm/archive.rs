use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use object::read::archive::ArchiveFile;
use object::{FileKind, Object, ObjectSymbol};
use serde::{Deserialize, Serialize};
use sha2::Digest;

use crate::cli::{CliError, Result};
use crate::target::JavaHostTarget;
use crate::toolchain::NativeHostToolchain;

use super::manifest::{ArchiveArtifact, GraalvmManifest, TargetArtifact, sha256_hex};

const UNPACK_MARKER: &str = ".boltffi-unpacked.json";

#[derive(Clone, Debug)]
pub(crate) struct UnpackedArchive {
    pub(crate) root: PathBuf,
    pub(crate) library_path: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct ExtractedManifest {
    archive_sha256: String,
    files: Vec<ExtractedFile>,
}

#[derive(Serialize, Deserialize)]
struct ExtractedFile {
    path: String,
    sha256: String,
    size: u64,
}

pub(crate) fn write_deterministic_zip(
    path: &Path,
    entries: &[(String, Vec<u8>)],
) -> Result<String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| CliError::CreateDirectoryFailed {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let mut sorted = entries.to_vec();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, _) in &sorted {
        validate_archive_entry(name)?;
    }
    let file = std::fs::File::create(path).map_err(|source| CliError::WriteFailed {
        path: path.to_path_buf(),
        source,
    })?;
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .last_modified_time(zip::DateTime::default())
        .unix_permissions(0o644);
    for (name, bytes) in &sorted {
        writer
            .start_file(name, options)
            .map_err(|source| CliError::CommandFailed {
                command: format!("write archive entry '{name}': {source}"),
                status: None,
            })?;
        writer
            .write_all(bytes)
            .map_err(|source| CliError::WriteFailed {
                path: path.to_path_buf(),
                source,
            })?;
    }
    writer.finish().map_err(|source| CliError::CommandFailed {
        command: format!(
            "finish deterministic archive '{}': {source}",
            path.display()
        ),
        status: None,
    })?;
    let bytes = std::fs::read(path).map_err(|source| CliError::ReadFailed {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(sha256_hex(&bytes))
}

pub(crate) fn unpack_archive(
    package_root: &Path,
    _manifest: &GraalvmManifest,
    target: &TargetArtifact,
    destination_root: &Path,
) -> Result<UnpackedArchive> {
    verify_archive_artifact(package_root, target)?;
    let archive_path = package_root.join(&target.archive.path);
    let unpacked_root = destination_root.join(&target.archive.sha256);
    unpack_verified_zip(
        &archive_path,
        &target.archive.sha256,
        target.archive.size,
        &unpacked_root,
    )?;
    let library_path = unpacked_root.join(&target.archive.library_entry);
    let library_bytes = std::fs::read(&library_path).map_err(|source| CliError::ReadFailed {
        path: library_path.clone(),
        source,
    })?;
    let actual_sha = sha256_hex(&library_bytes);
    if actual_sha != target.archive.library_sha256
        || library_bytes.len() as u64 != target.archive.library_size
    {
        return Err(CliError::CommandFailed {
            command: format!(
                "unpacked static library '{}' does not match manifest hash/size",
                library_path.display()
            ),
            status: None,
        });
    }
    verify_required_symbols(&library_path, &target.required_symbols)?;
    Ok(UnpackedArchive {
        root: unpacked_root,
        library_path,
    })
}

pub(crate) fn verify_archive_artifact(package_root: &Path, target: &TargetArtifact) -> Result<()> {
    let archive_path = package_root.join(&target.archive.path);
    let metadata = std::fs::metadata(&archive_path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            CliError::CommandFailed {
                command: format!(
                    "GraalVM static archive '{}' for target '{}' is missing; refusing to fall back to JVM loading",
                    archive_path.display(),
                    target.host_target
                ),
                status: None,
            }
        } else {
            CliError::ReadFailed {
                path: archive_path.clone(),
                source,
            }
        }
    })?;
    if metadata.len() != target.archive.size {
        return Err(CliError::CommandFailed {
            command: format!(
                "GraalVM static archive '{}' has size {}, expected {}",
                archive_path.display(),
                metadata.len(),
                target.archive.size
            ),
            status: None,
        });
    }
    let bytes = std::fs::read(&archive_path).map_err(|source| CliError::ReadFailed {
        path: archive_path.clone(),
        source,
    })?;
    let actual = sha256_hex(&bytes);
    if actual != target.archive.sha256 {
        return Err(CliError::CommandFailed {
            command: format!(
                "GraalVM static archive '{}' failed SHA-256 validation",
                archive_path.display()
            ),
            status: None,
        });
    }
    Ok(())
}

pub(crate) fn unpack_verified_zip(
    archive_path: &Path,
    expected_sha256: &str,
    expected_size: u64,
    destination: &Path,
) -> Result<()> {
    let metadata = std::fs::metadata(archive_path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            CliError::CommandFailed {
                command: format!(
                    "archive '{}' is missing; refusing to fall back to JVM loading",
                    archive_path.display()
                ),
                status: None,
            }
        } else {
            CliError::ReadFailed {
                path: archive_path.to_path_buf(),
                source,
            }
        }
    })?;
    if metadata.len() != expected_size {
        return Err(CliError::CommandFailed {
            command: format!(
                "archive '{}' has size {}, expected {}",
                archive_path.display(),
                metadata.len(),
                expected_size
            ),
            status: None,
        });
    }
    let bytes = std::fs::read(archive_path).map_err(|source| CliError::ReadFailed {
        path: archive_path.to_path_buf(),
        source,
    })?;
    if sha256_hex(&bytes) != expected_sha256 {
        return Err(CliError::CommandFailed {
            command: format!(
                "archive '{}' failed SHA-256 validation",
                archive_path.display()
            ),
            status: None,
        });
    }
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|source| CliError::CreateDirectoryFailed {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let _lock = UnpackLock::acquire(destination)?;
    if unpacked_matches(destination, expected_sha256)? {
        return Ok(());
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let staging = destination.with_file_name(format!(
        ".{}.tmp-{}-{nonce}",
        destination
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("archive"),
        std::process::id()
    ));
    remove_path_if_exists(&staging)?;
    std::fs::create_dir_all(&staging).map_err(|source| CliError::CreateDirectoryFailed {
        path: staging.clone(),
        source,
    })?;
    let extract_result = extract_zip_entries(&bytes, archive_path, &staging);
    if let Err(error) = extract_result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    if destination.exists() {
        remove_path_if_exists(destination)?;
    }
    std::fs::rename(&staging, destination).map_err(|source| CliError::CommandFailed {
        command: format!(
            "activate unpacked archive '{}' at '{}': {source}",
            archive_path.display(),
            destination.display()
        ),
        status: None,
    })?;
    Ok(())
}

fn extract_zip_entries(bytes: &[u8], archive_path: &Path, staging: &Path) -> Result<()> {
    let cursor = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(|source| CliError::CommandFailed {
        command: format!("open archive '{}': {source}", archive_path.display()),
        status: None,
    })?;
    let mut extracted = Vec::new();
    let mut seen = BTreeSet::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|source| CliError::CommandFailed {
                command: format!(
                    "read archive '{}' entry {index}: {source}",
                    archive_path.display()
                ),
                status: None,
            })?;
        let name = entry
            .name()
            .map_err(|source| CliError::CommandFailed {
                command: format!(
                    "read archive '{}' entry name {index}: {source}",
                    archive_path.display()
                ),
                status: None,
            })?
            .into_owned();
        validate_archive_entry(&name)?;
        if let Some(mode) = entry.unix_mode()
            && mode & 0o170000 == 0o120000
        {
            return Err(CliError::CommandFailed {
                command: format!(
                    "archive '{}' contains symlink entry '{name}'",
                    archive_path.display()
                ),
                status: None,
            });
        }
        if !seen.insert(name.clone()) {
            return Err(CliError::CommandFailed {
                command: format!(
                    "archive '{}' contains duplicate entry '{name}'",
                    archive_path.display()
                ),
                status: None,
            });
        }
        let relative = safe_relative_path(&name)?;
        if name.ends_with('/') {
            let directory = staging.join(&relative);
            std::fs::create_dir_all(&directory).map_err(|source| {
                CliError::CreateDirectoryFailed {
                    path: directory,
                    source,
                }
            })?;
            continue;
        }
        let target_path = staging.join(&relative);
        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| CliError::CreateDirectoryFailed {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let mut content = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut content)
            .map_err(|source| CliError::ReadFailed {
                path: archive_path.to_path_buf(),
                source,
            })?;
        std::fs::write(&target_path, &content).map_err(|source| CliError::WriteFailed {
            path: target_path,
            source,
        })?;
        extracted.push(ExtractedFile {
            path: name,
            sha256: sha256_hex(&content),
            size: content.len() as u64,
        });
    }
    extracted.sort_by(|left, right| left.path.cmp(&right.path));
    let manifest = ExtractedManifest {
        archive_sha256: sha256_hex(bytes),
        files: extracted,
    };
    let mut manifest_bytes =
        serde_json::to_vec_pretty(&manifest).map_err(|source| CliError::CommandFailed {
            command: format!("serialize unpacked archive manifest: {source}"),
            status: None,
        })?;
    manifest_bytes.push(b'\n');
    std::fs::write(staging.join(UNPACK_MARKER), manifest_bytes).map_err(|source| {
        CliError::WriteFailed {
            path: staging.join(UNPACK_MARKER),
            source,
        }
    })?;
    Ok(())
}

fn unpacked_matches(destination: &Path, expected_sha256: &str) -> Result<bool> {
    let marker_path = destination.join(UNPACK_MARKER);
    let bytes = match std::fs::read(&marker_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(CliError::ReadFailed {
                path: marker_path,
                source,
            });
        }
    };
    let manifest: ExtractedManifest = match serde_json::from_slice(&bytes) {
        Ok(manifest) => manifest,
        Err(_) => return Ok(false),
    };
    if manifest.archive_sha256 != expected_sha256 {
        return Ok(false);
    }
    for file in &manifest.files {
        let relative = match safe_relative_path(&file.path) {
            Ok(path) => path,
            Err(_) => return Ok(false),
        };
        let path = destination.join(relative);
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => metadata,
            _ => return Ok(false),
        };
        if metadata.len() != file.size {
            return Ok(false);
        }
        let content = match std::fs::read(&path) {
            Ok(content) => content,
            Err(_) => return Ok(false),
        };
        if sha256_hex(&content) != file.sha256 {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn validate_archive_entry(name: &str) -> Result<()> {
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    if trimmed.is_empty()
        || name.starts_with('/')
        || name.contains('\\')
        || name.contains(':')
        || name.chars().any(|character| character == '\0')
        || trimmed
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(CliError::CommandFailed {
            command: format!("unsafe archive entry path '{name}'"),
            status: None,
        });
    }
    Ok(())
}

fn safe_relative_path(name: &str) -> Result<PathBuf> {
    validate_archive_entry(name)?;
    let path = Path::new(name);
    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(segment) => relative.push(segment),
            _ => {
                return Err(CliError::CommandFailed {
                    command: format!("unsafe archive entry path '{name}'"),
                    status: None,
                });
            }
        }
    }
    if relative.as_os_str().is_empty() {
        return Err(CliError::CommandFailed {
            command: format!("unsafe archive entry path '{name}'"),
            status: None,
        });
    }
    Ok(relative)
}

pub(crate) fn verify_required_symbols(archive_path: &Path, required: &[String]) -> Result<()> {
    if required.is_empty() {
        return Ok(());
    }
    let symbols = archive_defined_symbols(archive_path)?;
    let missing = required
        .iter()
        .filter(|symbol| {
            !symbols.contains(symbol.as_str()) && !symbols.contains(format!("_{symbol}").as_str())
        })
        .cloned()
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return Ok(());
    }
    Err(CliError::CommandFailed {
        command: format!(
            "static archive '{}' is missing required symbols: {}",
            archive_path.display(),
            missing.join(", ")
        ),
        status: None,
    })
}

pub(crate) fn archive_defined_symbols(path: &Path) -> Result<BTreeSet<String>> {
    let bytes = std::fs::read(path).map_err(|source| CliError::ReadFailed {
        path: path.to_path_buf(),
        source,
    })?;
    let kind = FileKind::parse(bytes.as_slice()).map_err(|source| CliError::CommandFailed {
        command: format!("parse static archive '{}': {source}", path.display()),
        status: None,
    })?;
    match kind {
        FileKind::Archive => {
            let archive =
                ArchiveFile::parse(bytes.as_slice()).map_err(|source| CliError::CommandFailed {
                    command: format!("parse static archive '{}': {source}", path.display()),
                    status: None,
                })?;
            let mut symbols = BTreeSet::new();
            let mut unreadable = 0usize;
            let mut members = 0usize;
            for member in archive.members() {
                let member = member.map_err(|source| CliError::CommandFailed {
                    command: format!("read archive member '{}': {source}", path.display()),
                    status: None,
                })?;
                let data =
                    member
                        .data(bytes.as_slice())
                        .map_err(|source| CliError::CommandFailed {
                            command: format!(
                                "read archive member data '{}': {source}",
                                path.display()
                            ),
                            status: None,
                        })?;
                members += 1;
                match object::File::parse(data) {
                    Ok(file) => {
                        for symbol in file.symbols() {
                            if !symbol.is_undefined()
                                && (symbol.is_global() || symbol.is_weak())
                                && let Ok(name) = symbol.name()
                                && !name.is_empty()
                            {
                                symbols.insert(name.to_owned());
                            }
                        }
                    }
                    Err(_) => unreadable += 1,
                }
            }
            if members > 0 && unreadable == members {
                return Err(CliError::CommandFailed {
                    command: format!(
                        "static archive '{}' has no readable object members",
                        path.display()
                    ),
                    status: None,
                });
            }
            Ok(symbols)
        }
        _ => {
            let file = object::File::parse(bytes.as_slice()).map_err(|source| {
                CliError::CommandFailed {
                    command: format!("parse object file '{}': {source}", path.display()),
                    status: None,
                }
            })?;
            Ok(file
                .symbols()
                .filter(|symbol| !symbol.is_undefined())
                .filter_map(|symbol| symbol.name().ok().map(str::to_owned))
                .collect())
        }
    }
}

struct UnpackLock {
    path: PathBuf,
}

impl UnpackLock {
    fn acquire(destination: &Path) -> Result<Self> {
        let lock_path = destination.with_file_name(format!(
            ".{}.lock",
            destination
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("archive")
        ));
        let started = std::time::Instant::now();
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut file) => {
                    let _ = writeln!(file, "{}", std::process::id());
                    return Ok(Self { path: lock_path });
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied
                    ) =>
                {
                    if let Ok(metadata) = std::fs::metadata(&lock_path)
                        && let Ok(modified) = metadata.modified()
                        && modified
                            .elapsed()
                            .map(|age| age > Duration::from_secs(300))
                            .unwrap_or(false)
                    {
                        let _ = std::fs::remove_file(&lock_path);
                        continue;
                    }
                    if started.elapsed() > Duration::from_secs(60) {
                        return Err(CliError::CommandFailed {
                            command: format!(
                                "timed out waiting for GraalVM unpack lock '{}'",
                                lock_path.display()
                            ),
                            status: None,
                        });
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(source) => {
                    return Err(CliError::WriteFailed {
                        path: lock_path,
                        source,
                    });
                }
            }
        }
    }
}

impl Drop for UnpackLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn remove_path_if_exists(path: &Path) -> Result<()> {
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

pub(crate) struct CombineArchiveRequest<'a> {
    pub(crate) toolchain: &'a NativeHostToolchain,
    pub(crate) host_target: JavaHostTarget,
    pub(crate) rust_static_library: &'a Path,
    pub(crate) shim_c: &'a Path,
    pub(crate) shim_include_directory: &'a Path,
    pub(crate) output_archive: &'a Path,
    pub(crate) work_directory: &'a Path,
}

pub(crate) fn combine_static_archive(request: CombineArchiveRequest<'_>) -> Result<()> {
    let work_directory = request.work_directory;
    std::fs::create_dir_all(work_directory).map_err(|source| CliError::CreateDirectoryFailed {
        path: work_directory.to_path_buf(),
        source,
    })?;
    if let Some(parent) = request.output_archive.parent() {
        std::fs::create_dir_all(parent).map_err(|source| CliError::CreateDirectoryFailed {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let shim_object = work_directory.join("boltffi_graalvm_shim.obj");
    let msvc_compiler = request.toolchain.msvc_style_compiler();
    let mut compile = request.toolchain.linker_command();
    if let Some(compiler) = msvc_compiler {
        compile.arg("/nologo").arg("/O2").arg("/c");
        if compiler == crate::toolchain::MsvcStyleCompiler::Cl {
            compile.arg("/Brepro");
        }
        compile
            .arg(format!("/I{}", request.shim_include_directory.display()))
            .arg(format!("/Fo{}", shim_object.display()))
            .arg(request.shim_c);
    } else {
        compile
            .arg("-O2")
            .arg("-c")
            .arg(format!("-I{}", request.shim_include_directory.display()))
            .arg("-o")
            .arg(&shim_object)
            .arg(request.shim_c);
    }
    run_tool(&mut compile, "compile GraalVM static C shim")?;

    if msvc_compiler.is_some() {
        let mut library_tool = find_msvc_library_tool(request.toolchain)?;
        let tool_program = library_tool.get_program().to_string_lossy().to_string();
        let tool_name = Path::new(&tool_program)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        library_tool.arg("/nologo");
        if tool_name.eq_ignore_ascii_case("lib.exe") || tool_name.eq_ignore_ascii_case("lib") {
            library_tool.arg("/Brepro");
        }
        library_tool
            .arg(format!("/OUT:{}", request.output_archive.display()))
            .arg(request.rust_static_library)
            .arg(&shim_object);
        run_tool(
            &mut library_tool,
            "combine GraalVM static archives with lib",
        )?;
    } else if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("libtool");
        command
            .arg("-static")
            .arg("-o")
            .arg(request.output_archive)
            .arg(request.rust_static_library)
            .arg(&shim_object);
        run_tool(&mut command, "combine GraalVM static archives with libtool")?;
    } else {
        // Start from the Rust archive unchanged: rustc writes a complete symbol index
        // for its toolchain objects, while adding the shim with GNU ar must read the
        // ELF symbol tables directly. GNU ar otherwise auto-loads a host LLVM LTO
        // plugin which may be older than the Rust toolchain and produce an incomplete
        // index; selecting the ELF target avoids that plugin path.
        std::fs::copy(request.rust_static_library, request.output_archive).map_err(|source| {
            CliError::CopyFailed {
                from: request.rust_static_library.to_path_buf(),
                to: request.output_archive.to_path_buf(),
                source,
            }
        })?;
        let ar = which::which("ar")
            .or_else(|_| which::which("llvm-ar"))
            .map_err(|_| CliError::CommandFailed {
                command:
                    "no 'ar' or 'llvm-ar' tool found in PATH to combine GraalVM static archives"
                        .to_owned(),
                status: None,
            })?;
        let gnu_ar = std::process::Command::new(&ar)
            .arg("--version")
            .output()
            .ok()
            .is_some_and(|output| String::from_utf8_lossy(&output.stdout).contains("GNU ar"));
        let mut command = std::process::Command::new(&ar);
        if gnu_ar {
            if let Some(target) = gnu_ar_target(request.host_target) {
                command.arg(format!("--target={target}"));
            }
            command.arg("rcsD");
        } else {
            command.arg("rcs");
        }
        command.arg(request.output_archive).arg(&shim_object);
        run_tool(&mut command, "combine GraalVM static archives with ar")?;
    }
    // Remove any stale sidecar import library names produced by Linux/Windows tools.
    let _ = std::fs::remove_file(request.output_archive.with_extension("exp"));
    Ok(())
}

fn find_msvc_library_tool(toolchain: &NativeHostToolchain) -> Result<std::process::Command> {
    let compiler = toolchain.jni_compiler_program();
    let mut candidates = Vec::new();
    if let Some(parent) = compiler.parent() {
        candidates.push(parent.join("lib.exe"));
        candidates.push(parent.join("llvm-lib.exe"));
        candidates.push(parent.join("llvm-ar.exe"));
    }
    for candidate in candidates {
        if candidate.is_file() {
            return Ok(std::process::Command::new(candidate));
        }
    }
    for name in ["lib", "llvm-lib", "llvm-ar"] {
        if let Ok(path) = which::which(name) {
            return Ok(std::process::Command::new(path));
        }
    }
    Err(CliError::CommandFailed {
        command: format!(
            "could not locate MSVC lib.exe/llvm-lib next to '{}' or in PATH",
            compiler.display()
        ),
        status: None,
    })
}

fn run_tool(command: &mut std::process::Command, action: &str) -> Result<()> {
    let output = command.output().map_err(|source| CliError::CommandFailed {
        command: format!("{action}: {source}"),
        status: None,
    })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    Err(CliError::CommandFailed {
        command: format!(
            "{action} failed: {}{}",
            stderr.trim(),
            if stdout.trim().is_empty() {
                String::new()
            } else {
                format!(" {}", stdout.trim())
            }
        ),
        status: output.status.code(),
    })
}

fn gnu_ar_target(host_target: JavaHostTarget) -> Option<&'static str> {
    let host_target = if host_target == JavaHostTarget::Current {
        JavaHostTarget::current()?
    } else {
        host_target
    };
    match host_target {
        JavaHostTarget::LinuxX86_64 => Some("elf64-x86-64"),
        JavaHostTarget::LinuxAarch64 => Some("elf64-littleaarch64"),
        _ => None,
    }
}

#[allow(dead_code)]
fn _digest_placeholder() -> usize {
    let mut hasher = sha2::Sha256::new();
    hasher.update(b"");
    hasher.finalize().len()
}

pub(crate) fn archive_artifact_for(
    relative_path: String,
    archive_sha256: String,
    archive_size: u64,
    library_entry: String,
    library_sha256: String,
    library_size: u64,
) -> ArchiveArtifact {
    ArchiveArtifact {
        path: relative_path,
        sha256: archive_sha256,
        size: archive_size,
        library_entry,
        library_sha256,
        library_size,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        gnu_ar_target, unpack_verified_zip, validate_archive_entry, write_deterministic_zip,
    };
    use crate::target::JavaHostTarget;
    use sha2::Digest;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        std::env::temp_dir().join(format!("boltffi-graalvm-{name}-{unique}"))
    }

    #[test]
    fn deterministic_zip_is_byte_stable_and_unpacks() {
        let root = temp_dir("zip");
        std::fs::create_dir_all(&root).expect("temp dir");
        let first_zip = root.join("first.zip");
        let second_zip = root.join("second.zip");
        let entries = vec![
            ("z.txt".to_owned(), b"last".to_vec()),
            ("a/b.txt".to_owned(), b"first".to_vec()),
        ];
        let first_hash = write_deterministic_zip(&first_zip, &entries).expect("first zip");
        let second_hash = write_deterministic_zip(&second_zip, &entries).expect("second zip");
        assert_eq!(first_hash, second_hash);
        assert_eq!(
            std::fs::read(&first_zip).unwrap(),
            std::fs::read(&second_zip).unwrap()
        );
        let bytes = std::fs::read(&first_zip).unwrap();
        let digest = hex::encode(sha2::Sha256::digest(&bytes));
        let destination = root.join("unpacked");
        unpack_verified_zip(&first_zip, &digest, bytes.len() as u64, &destination).expect("unpack");
        assert_eq!(
            std::fs::read(destination.join("a/b.txt")).unwrap(),
            b"first"
        );
        // Reuse is deterministic and valid.
        unpack_verified_zip(&first_zip, &digest, bytes.len() as u64, &destination)
            .expect("reuse unpack");
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn selects_elf_target_for_gnu_ar_on_linux() {
        assert_eq!(
            gnu_ar_target(JavaHostTarget::LinuxX86_64),
            Some("elf64-x86-64")
        );
        assert_eq!(
            gnu_ar_target(JavaHostTarget::LinuxAarch64),
            Some("elf64-littleaarch64")
        );
        assert_eq!(gnu_ar_target(JavaHostTarget::WindowsX86_64), None);
    }

    #[test]
    fn rejects_traversal_and_absolute_zip_entries() {
        assert!(validate_archive_entry("../escape").is_err());
        assert!(validate_archive_entry("a/../../escape").is_err());
        assert!(validate_archive_entry("/absolute").is_err());
        assert!(validate_archive_entry("C:/escape").is_err());
        assert!(validate_archive_entry("a\\b").is_err());
        assert!(validate_archive_entry("a/./b").is_err());
        assert!(validate_archive_entry("libraries/demo.lib").is_ok());
    }

    #[test]
    fn rejects_corrupt_zip_hash() {
        let root = temp_dir("corrupt");
        std::fs::create_dir_all(&root).expect("temp dir");
        let zip_path = root.join("archive.zip");
        write_deterministic_zip(&zip_path, &[("a.txt".to_owned(), b"abc".to_vec())]).expect("zip");
        let error = unpack_verified_zip(&zip_path, &"0".repeat(64), 3, &root.join("out"))
            .expect_err("hash mismatch must fail");
        assert!(error.to_string().contains("size") || error.to_string().contains("SHA-256"));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn concurrent_unpack_is_locked_and_safe() {
        let root = temp_dir("concurrent");
        std::fs::create_dir_all(&root).expect("temp dir");
        let zip_path = root.join("archive.zip");
        let bytes = b"payload".to_vec();
        let hash = write_deterministic_zip(&zip_path, &[("lib.bin".to_owned(), bytes.clone())])
            .expect("zip");
        let zip_size = std::fs::metadata(&zip_path).expect("zip metadata").len();
        let destination = root.join("unpacked");
        let first_path = zip_path.clone();
        let second_path = zip_path.clone();
        let first_dest = destination.clone();
        let second_dest = destination.clone();
        let first_hash = hash.clone();
        let second_hash = hash.clone();
        let first = std::thread::spawn(move || {
            unpack_verified_zip(&first_path, &first_hash, zip_size, &first_dest)
        });
        let second = std::thread::spawn(move || {
            unpack_verified_zip(&second_path, &second_hash, zip_size, &second_dest)
        });
        first.join().unwrap().expect("first unpack");
        second.join().unwrap().expect("second unpack");
        assert_eq!(std::fs::read(destination.join("lib.bin")).unwrap(), bytes);
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
