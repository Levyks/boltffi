use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::cli::{CliError, Result};
use crate::target::JavaHostTarget;

use super::archive::{UnpackedArchive, unpack_archive};
use super::manifest::{
    BindingIdentity, GraalvmManifest, MANIFEST_SCHEMA_VERSION, STATIC_MARKER_PATH,
    StaticVariantMarker, TargetArtifact, sha256_file,
};

pub(crate) const IMAGECLASS_REPORT_FILE: &str = "image-classpath.json";
pub(crate) const IMAGECLASS_CLASSPATH_FILE: &str = "classpath.txt";
pub(crate) const IMAGECLASS_LINKER_OPTIONS_FILE: &str = "linker-options.txt";
pub(crate) const IMAGECLASS_ARGS_FILE: &str = "native-image.args";
const IMAGECLASS_OWNER_FILE: &str = ".boltffi-image-classpath";

#[derive(Clone, Debug)]
pub(crate) struct PrepareImageClasspathRequest {
    pub(crate) manifest_path: PathBuf,
    pub(crate) host_target: Option<String>,
    pub(crate) classpath: Vec<PathBuf>,
    pub(crate) classpath_file: Option<PathBuf>,
    pub(crate) static_variant: Option<PathBuf>,
    pub(crate) output_directory: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ImageClasspathReport {
    pub(crate) schema_version: u32,
    pub(crate) host_target: String,
    pub(crate) rust_target_triple: String,
    pub(crate) replaced_jvm_artifact: String,
    pub(crate) static_variant: String,
    pub(crate) classpath: Vec<String>,
    pub(crate) unpacked_archive: String,
    pub(crate) linker_options: Vec<String>,
    pub(crate) required_symbols: Vec<String>,
}

#[derive(Clone, Debug)]
struct EntryInfo {
    path: PathBuf,
    is_directory: bool,
    class_paths: BTreeSet<String>,
    marker: Option<StaticVariantMarker>,
    version: Option<String>,
}

pub(crate) fn classpath_entries_from_file(path: &Path) -> Result<Vec<PathBuf>> {
    let content = std::fs::read_to_string(path).map_err(|source| CliError::ReadFailed {
        path: path.to_path_buf(),
        source,
    })?;
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    Ok(std::env::split_paths(trimmed)
        .filter(|entry| !entry.as_os_str().is_empty())
        .collect())
}

pub(crate) fn prepare_image_classpath(
    request: &PrepareImageClasspathRequest,
) -> Result<ImageClasspathReport> {
    let manifest = GraalvmManifest::read(&request.manifest_path)?;
    let package_root = request
        .manifest_path
        .parent()
        .unwrap_or_else(|| Path::new("."));
    verify_package_files(package_root, &manifest)?;
    let current_host = JavaHostTarget::current().map(|target| target.canonical_name().to_owned());
    let host_target = request
        .host_target
        .clone()
        .unwrap_or_else(|| current_host.clone().unwrap_or_else(|| "current".to_owned()));
    if let Some(current_host) = &current_host
        && host_target != "current"
        && &host_target != current_host
    {
        return Err(CliError::CommandFailed {
            command: format!(
                "wrong target: requested '{}' but the current host is '{}'; Native Image links only for the host",
                host_target, current_host
            ),
            status: None,
        });
    }
    if host_target == "current" && current_host.is_none() {
        return Err(CliError::CommandFailed {
            command: "cannot resolve the current host target; pass --host-target explicitly"
                .to_owned(),
            status: None,
        });
    }
    let target_name = if host_target == "current" {
        current_host.as_deref().unwrap_or(host_target.as_str())
    } else {
        host_target.as_str()
    };
    let target = manifest.target(target_name)?;

    let mut classpath_entries = request.classpath.clone();
    if let Some(classpath_file) = &request.classpath_file {
        classpath_entries.extend(classpath_entries_from_file(classpath_file)?);
    }
    validate_no_both_variants_in_inputs(&classpath_entries, &manifest)?;

    let infos = classpath_entries
        .iter()
        .map(|path| inspect_entry(path, &manifest.binding.library_name))
        .collect::<Result<Vec<_>>>()?;
    let main_class = main_class_path(&manifest.binding);
    let native_class = native_class_path(&manifest.binding);

    let candidates = infos
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.marker.is_none() && entry.class_paths.contains(&main_class))
        .collect::<Vec<_>>();
    let (replaced_index, replaced_entry) = match candidates.as_slice() {
        [] => {
            return Err(CliError::CommandFailed {
                command: format!(
                    "JVM binding artifact for '{}' was not found in the classpath; refusing to build without replacing it",
                    manifest.binding.library_name
                ),
                status: None,
            });
        }
        [single] => (single.0, single.1),
        multiple => {
            return Err(CliError::CommandFailed {
                command: format!(
                    "multiple JVM binding artifacts found in the classpath (duplicate or mixed versions): {}",
                    multiple
                        .iter()
                        .map(|(_, entry)| entry.path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                status: None,
            });
        }
    };
    if let Some(version) = &replaced_entry.version
        && version != &manifest.package.version
    {
        return Err(CliError::CommandFailed {
            command: format!(
                "mixed binding versions: classpath artifact '{}' is version {}, manifest is version {}",
                replaced_entry.path.display(),
                version,
                manifest.package.version
            ),
            status: None,
        });
    }
    validate_binding_artifact_shape(&manifest.binding, replaced_entry)?;

    let static_variant_path = match &request.static_variant {
        Some(path) => path.clone(),
        None => {
            let artifact = manifest
                .binding
                .static_variant
                .as_ref()
                .ok_or_else(|| CliError::CommandFailed {
                    command: "GraalVM manifest does not record a static Java variant; pass --static-variant".to_owned(),
                    status: None,
                })?;
            package_root.join(&artifact.path)
        }
    };
    verify_static_variant(&manifest, package_root, &static_variant_path)?;
    let static_info = inspect_entry(&static_variant_path, &manifest.binding.library_name)?;
    let static_marker = static_info
        .marker
        .as_ref()
        .ok_or_else(|| CliError::CommandFailed {
            command: format!(
                "static Java variant '{}' is missing its GraalVM variant marker",
                static_variant_path.display()
            ),
            status: None,
        })?;
    if static_marker.library_name != manifest.binding.library_name
        || static_marker.java_package != manifest.binding.java_package
        || static_marker.module_name != manifest.binding.module_name
        || static_marker.version != manifest.package.version
        || static_marker.abi_fingerprint != manifest.binding.abi_fingerprint
    {
        return Err(CliError::CommandFailed {
            command: format!(
                "static Java variant '{}' does not match the manifest identity/ABI fingerprint",
                static_variant_path.display()
            ),
            status: None,
        });
    }
    if !static_info.class_paths.contains(&main_class)
        || !static_info.class_paths.contains(&native_class)
    {
        return Err(CliError::CommandFailed {
            command: format!(
                "static Java variant '{}' is missing generated binding classes",
                static_variant_path.display()
            ),
            status: None,
        });
    }

    for (index, entry) in infos.iter().enumerate() {
        if index == replaced_index {
            continue;
        }
        if entry.class_paths.contains(&main_class) || entry.class_paths.contains(&native_class) {
            return Err(CliError::CommandFailed {
                command: format!(
                    "duplicate binding classes found in classpath entry '{}'; both JVM and static variants or multiple versions are present",
                    entry.path.display()
                ),
                status: None,
            });
        }
        let duplicates = static_info
            .class_paths
            .intersection(&entry.class_paths)
            .cloned()
            .collect::<Vec<_>>();
        if !duplicates.is_empty() {
            return Err(CliError::CommandFailed {
                command: format!(
                    "duplicate classes between static variant and '{}': {}",
                    entry.path.display(),
                    duplicates
                        .into_iter()
                        .take(5)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                status: None,
            });
        }
    }

    let requested_output_directory = &request.output_directory;
    if let Some(parent) = requested_output_directory.parent() {
        std::fs::create_dir_all(parent).map_err(|source| CliError::CreateDirectoryFailed {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let _lock = OutputLock::acquire(requested_output_directory)?;
    prepare_output_directory(requested_output_directory)?;
    let output_directory =
        std::path::absolute(requested_output_directory).map_err(|source| CliError::ReadFailed {
            path: requested_output_directory.clone(),
            source,
        })?;
    let output_directory = &output_directory;
    let lib_dir = output_directory.join("lib");
    let classes_dir = output_directory.join("classes");
    std::fs::create_dir_all(&lib_dir).map_err(|source| CliError::CreateDirectoryFailed {
        path: lib_dir.clone(),
        source,
    })?;

    let mut isolated_entries = Vec::new();
    for (index, entry) in infos.iter().enumerate() {
        if index == replaced_index {
            let copied = copy_classpath_entry(
                &static_variant_path,
                &static_info,
                index,
                &lib_dir,
                &classes_dir,
            )?;
            isolated_entries.push(copied);
        } else {
            let copied = copy_classpath_entry(&entry.path, entry, index, &lib_dir, &classes_dir)?;
            isolated_entries.push(copied);
        }
    }
    if !isolated_entries.iter().any(|entry| {
        entry == &static_variant_path
            || Path::new(entry)
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with("graalvm.jar"))
    }) {
        // The replaced entry was inserted in its original position; this is only a guard for
        // unexpected ordering changes.
        return Err(CliError::CommandFailed {
            command: "isolated classpath did not include the static variant".to_owned(),
            status: None,
        });
    }

    let native_dir = output_directory.join("native");
    let unpacked = unpack_archive(package_root, &manifest, target, &native_dir)?;
    let linker_options = native_image_linker_options(package_root, &manifest, target, &unpacked)?;
    let classpath_string = join_classpath(&isolated_entries);

    std::fs::write(
        output_directory.join(IMAGECLASS_CLASSPATH_FILE),
        &classpath_string,
    )
    .map_err(|source| CliError::WriteFailed {
        path: output_directory.join(IMAGECLASS_CLASSPATH_FILE),
        source,
    })?;
    let linker_text = linker_options
        .iter()
        .map(|option| format!("{option}\n"))
        .collect::<String>();
    std::fs::write(
        output_directory.join(IMAGECLASS_LINKER_OPTIONS_FILE),
        &linker_text,
    )
    .map_err(|source| CliError::WriteFailed {
        path: output_directory.join(IMAGECLASS_LINKER_OPTIONS_FILE),
        source,
    })?;
    let mut args_text = String::from("-cp\n");
    args_text.push_str(&quote_argfile_argument(&classpath_string));
    args_text.push('\n');
    for option in &linker_options {
        args_text.push_str(&quote_argfile_argument(option));
        args_text.push('\n');
    }
    std::fs::write(output_directory.join(IMAGECLASS_ARGS_FILE), &args_text).map_err(|source| {
        CliError::WriteFailed {
            path: output_directory.join(IMAGECLASS_ARGS_FILE),
            source,
        }
    })?;

    let report = ImageClasspathReport {
        schema_version: MANIFEST_SCHEMA_VERSION,
        host_target: target.host_target.clone(),
        rust_target_triple: target.rust_target_triple.clone(),
        replaced_jvm_artifact: replaced_entry.path.display().to_string(),
        static_variant: static_variant_path.display().to_string(),
        classpath: isolated_entries,
        unpacked_archive: unpacked.library_path.display().to_string(),
        linker_options,
        required_symbols: target.required_symbols.clone(),
    };
    let mut report_bytes =
        serde_json::to_vec_pretty(&report).map_err(|source| CliError::CommandFailed {
            command: format!("serialize image classpath report: {source}"),
            status: None,
        })?;
    report_bytes.push(b'\n');
    std::fs::write(output_directory.join(IMAGECLASS_REPORT_FILE), report_bytes).map_err(
        |source| CliError::WriteFailed {
            path: output_directory.join(IMAGECLASS_REPORT_FILE),
            source,
        },
    )?;
    Ok(report)
}

fn verify_package_files(package_root: &Path, manifest: &GraalvmManifest) -> Result<()> {
    let verify = |path: &str, expected_sha: &str, expected_size: u64, label: &str| -> Result<()> {
        let path = package_root.join(path);
        let (sha, size) = sha256_file(&path).map_err(|error| CliError::CommandFailed {
            command: format!("verify {label} '{}': {error}", path.display()),
            status: None,
        })?;
        if sha != expected_sha || size != expected_size {
            return Err(CliError::CommandFailed {
                command: format!(
                    "corrupt GraalVM manifest/package: {label} '{}' does not match manifest hash/size",
                    path.display()
                ),
                status: None,
            });
        }
        Ok(())
    };
    for source in &manifest.binding.java_sources {
        verify(&source.path, &source.sha256, source.size, "Java source")?;
    }
    verify(
        &manifest.binding.shim_source.path,
        &manifest.binding.shim_source.sha256,
        manifest.binding.shim_source.size,
        "shim source",
    )?;
    verify(
        &manifest.binding.header.path,
        &manifest.binding.header.sha256,
        manifest.binding.header.size,
        "header",
    )?;
    if let Some(static_variant) = &manifest.binding.static_variant {
        verify(
            &static_variant.path,
            &static_variant.sha256,
            static_variant.size,
            "static Java variant",
        )?;
    }
    Ok(())
}

fn validate_no_both_variants_in_inputs(
    entries: &[PathBuf],
    manifest: &GraalvmManifest,
) -> Result<()> {
    for entry in entries {
        if !entry.is_file() {
            continue;
        }
        let Some(marker) = read_zip_marker(entry)? else {
            continue;
        };
        if marker.library_name == manifest.binding.library_name
            || marker.java_package == manifest.binding.java_package
        {
            return Err(CliError::CommandFailed {
                command: format!(
                    "both variants present: classpath already contains GraalVM static variant '{}' (use the JVM classpath as input so the tool replaces it)",
                    entry.display()
                ),
                status: None,
            });
        }
    }
    Ok(())
}

fn verify_static_variant(
    manifest: &GraalvmManifest,
    package_root: &Path,
    static_variant: &Path,
) -> Result<()> {
    if let Some(artifact) = &manifest.binding.static_variant {
        let expected_path = package_root.join(&artifact.path);
        if static_variant == expected_path
            || static_variant
                .canonicalize()
                .ok()
                .is_some_and(|path| path == expected_path.canonicalize().ok().unwrap_or_default())
        {
            let (sha, size) = sha256_file(static_variant)?;
            if sha != artifact.sha256 || size != artifact.size {
                return Err(CliError::CommandFailed {
                    command: format!(
                        "corrupt GraalVM static variant '{}': hash/size does not match manifest",
                        static_variant.display()
                    ),
                    status: None,
                });
            }
        }
    }
    Ok(())
}

fn inspect_entry(path: &Path, library_name: &str) -> Result<EntryInfo> {
    let metadata = std::fs::metadata(path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            CliError::CommandFailed {
                command: format!("classpath entry '{}' does not exist", path.display()),
                status: None,
            }
        } else {
            CliError::ReadFailed {
                path: path.to_path_buf(),
                source,
            }
        }
    })?;
    if metadata.is_dir() {
        inspect_directory(path)
    } else {
        inspect_jar(path, library_name)
    }
}

fn inspect_directory(path: &Path) -> Result<EntryInfo> {
    let mut class_paths = BTreeSet::new();
    for entry in walkdir::WalkDir::new(path) {
        let entry = entry.map_err(|source| CliError::CommandFailed {
            command: format!("walk classpath directory '{}': {source}", path.display()),
            status: None,
        })?;
        if entry.file_type().is_file()
            && entry
                .path()
                .extension()
                .and_then(|extension| extension.to_str())
                == Some("class")
        {
            let relative =
                entry
                    .path()
                    .strip_prefix(path)
                    .map_err(|_| CliError::CommandFailed {
                        command: format!("strip classpath directory '{}'", path.display()),
                        status: None,
                    })?;
            class_paths.insert(relative.to_string_lossy().replace('\\', "/"));
        }
    }
    let marker_path = path.join(STATIC_MARKER_PATH);
    let marker = if marker_path.is_file() {
        Some(read_marker_file(&marker_path)?)
    } else {
        None
    };
    Ok(EntryInfo {
        path: path.to_path_buf(),
        is_directory: true,
        class_paths,
        marker,
        version: None,
    })
}

fn inspect_jar(path: &Path, library_name: &str) -> Result<EntryInfo> {
    let bytes = std::fs::read(path).map_err(|source| CliError::ReadFailed {
        path: path.to_path_buf(),
        source,
    })?;
    let cursor = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(|source| CliError::CommandFailed {
        command: format!("open classpath jar '{}': {source}", path.display()),
        status: None,
    })?;
    let mut class_paths = BTreeSet::new();
    let mut marker = None;
    let mut versions = BTreeSet::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|source| CliError::CommandFailed {
                command: format!("read classpath jar '{}': {source}", path.display()),
                status: None,
            })?;
        let name = entry
            .name()
            .map_err(|source| CliError::CommandFailed {
                command: format!(
                    "read classpath jar '{}' entry name: {source}",
                    path.display()
                ),
                status: None,
            })?
            .into_owned();
        if name.ends_with(".class") && !class_paths.insert(name.clone()) {
            return Err(CliError::CommandFailed {
                command: format!(
                    "classpath jar '{}' contains duplicate class '{}'",
                    path.display(),
                    name
                ),
                status: None,
            });
        }
        if name == STATIC_MARKER_PATH {
            let mut content = String::new();
            entry
                .read_to_string(&mut content)
                .map_err(|source| CliError::CommandFailed {
                    command: format!("read static marker from '{}': {source}", path.display()),
                    status: None,
                })?;
            marker = Some(
                serde_json::from_str::<StaticVariantMarker>(&content).map_err(|source| {
                    CliError::CommandFailed {
                        command: format!(
                            "corrupt GraalVM static variant marker in '{}': {source}",
                            path.display()
                        ),
                        status: None,
                    }
                })?,
            );
        } else if name.starts_with("META-INF/maven/") && name.ends_with("/pom.properties") {
            let mut content = String::new();
            let _ = entry.read_to_string(&mut content);
            let artifact_id = property_value(&content, "artifactId");
            let version = property_value(&content, "version");
            if let (Some(version), Some(artifact_id)) = (version, artifact_id)
                && (artifact_id == library_name || artifact_id.replace('-', "_") == library_name)
            {
                versions.insert(version);
            }
        }
    }
    let version = if versions.len() == 1 {
        versions.into_iter().next()
    } else if versions.len() > 1 {
        return Err(CliError::CommandFailed {
            command: format!(
                "classpath jar '{}' contains mixed versions: {}",
                path.display(),
                versions.into_iter().collect::<Vec<_>>().join(", ")
            ),
            status: None,
        });
    } else {
        version_from_jar_filename(path, library_name)
    };
    Ok(EntryInfo {
        path: path.to_path_buf(),
        is_directory: false,
        class_paths,
        marker,
        version,
    })
}

fn read_zip_marker(path: &Path) -> Result<Option<StaticVariantMarker>> {
    let bytes = std::fs::read(path).map_err(|source| CliError::ReadFailed {
        path: path.to_path_buf(),
        source,
    })?;
    let cursor = std::io::Cursor::new(bytes);
    let mut archive = match zip::ZipArchive::new(cursor) {
        Ok(archive) => archive,
        Err(_) => return Ok(None),
    };
    let Ok(mut entry) = archive.by_name(STATIC_MARKER_PATH) else {
        return Ok(None);
    };
    let mut content = String::new();
    entry
        .read_to_string(&mut content)
        .map_err(|source| CliError::CommandFailed {
            command: format!("read static marker from '{}': {source}", path.display()),
            status: None,
        })?;
    let marker = serde_json::from_str::<StaticVariantMarker>(&content).map_err(|source| {
        CliError::CommandFailed {
            command: format!(
                "corrupt GraalVM static variant marker in '{}': {source}",
                path.display()
            ),
            status: None,
        }
    })?;
    Ok(Some(marker))
}

fn read_marker_file(path: &Path) -> Result<StaticVariantMarker> {
    let content = std::fs::read_to_string(path).map_err(|source| CliError::ReadFailed {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_str(&content).map_err(|source| CliError::CommandFailed {
        command: format!(
            "corrupt GraalVM static variant marker '{}': {source}",
            path.display()
        ),
        status: None,
    })
}

fn property_value(content: &str, key: &str) -> Option<String> {
    content.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == key).then(|| value.trim().to_owned())
    })
}

fn version_from_jar_filename(path: &Path, library_name: &str) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let prefix = format!("{library_name}-");
    let version = stem.strip_prefix(&prefix)?;
    if version.is_empty()
        || !version
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_digit())
    {
        return None;
    }
    Some(version.to_owned())
}

fn validate_binding_artifact_shape(binding: &BindingIdentity, entry: &EntryInfo) -> Result<()> {
    if entry
        .class_paths
        .iter()
        .any(|path| path == "module-info.class" || path.ends_with("/module-info.class"))
    {
        return Err(CliError::CommandFailed {
            command: format!(
                "named modules are unsupported: classpath artifact '{}' contains module-info.class",
                entry.path.display()
            ),
            status: None,
        });
    }
    let package_prefix = format!("{}/", binding.java_package.replace('.', "/"));
    let mut foreign = entry
        .class_paths
        .iter()
        .filter(|path| {
            !path.starts_with(&package_prefix) && !path.starts_with("META-INF/versions/")
        })
        .take(5)
        .cloned()
        .collect::<Vec<_>>();
    if !foreign.is_empty() {
        foreign.sort();
        return Err(CliError::CommandFailed {
            command: format!(
                "shaded or mixed JVM artifact '{}' is unsupported because it also contains non-binding classes: {}",
                entry.path.display(),
                foreign.join(", ")
            ),
            status: None,
        });
    }
    Ok(())
}

fn main_class_path(binding: &BindingIdentity) -> String {
    format!(
        "{}/{}.class",
        binding.java_package.replace('.', "/"),
        binding.module_name
    )
}

fn native_class_path(binding: &BindingIdentity) -> String {
    format!("{}/Native.class", binding.java_package.replace('.', "/"))
}

fn prepare_output_directory(output_directory: &Path) -> Result<()> {
    if output_directory.exists() {
        let metadata =
            std::fs::symlink_metadata(output_directory).map_err(|source| CliError::ReadFailed {
                path: output_directory.to_path_buf(),
                source,
            })?;
        if metadata.is_dir() {
            let owned = output_directory.join(IMAGECLASS_OWNER_FILE).is_file()
                || output_directory.join(IMAGECLASS_REPORT_FILE).is_file()
                || output_directory.join(IMAGECLASS_CLASSPATH_FILE).is_file()
                || output_directory.join(IMAGECLASS_ARGS_FILE).is_file();
            if !owned
                && std::fs::read_dir(output_directory)
                    .map(|mut entries| entries.next().is_some())
                    .unwrap_or(false)
            {
                return Err(CliError::CommandFailed {
                    command: format!(
                        "refusing to replace non-BoltFFI output directory '{}'",
                        output_directory.display()
                    ),
                    status: None,
                });
            }
            std::fs::remove_dir_all(output_directory).map_err(|source| CliError::WriteFailed {
                path: output_directory.to_path_buf(),
                source,
            })?;
        } else {
            std::fs::remove_file(output_directory).map_err(|source| CliError::WriteFailed {
                path: output_directory.to_path_buf(),
                source,
            })?;
        }
    }
    std::fs::create_dir_all(output_directory).map_err(|source| {
        CliError::CreateDirectoryFailed {
            path: output_directory.to_path_buf(),
            source,
        }
    })?;
    std::fs::write(
        output_directory.join(IMAGECLASS_OWNER_FILE),
        b"boltffi image classpath\n",
    )
    .map_err(|source| CliError::WriteFailed {
        path: output_directory.join(IMAGECLASS_OWNER_FILE),
        source,
    })?;
    Ok(())
}

fn copy_classpath_entry(
    path: &Path,
    info: &EntryInfo,
    index: usize,
    lib_dir: &Path,
    classes_dir: &Path,
) -> Result<String> {
    let destination = if info.is_directory {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("classes");
        let destination = classes_dir.join(format!("{index:02}-{name}"));
        copy_directory(path, &destination)?;
        destination
    } else {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("library.jar");
        let destination = lib_dir.join(format!("{index:02}-{name}"));
        std::fs::copy(path, &destination).map_err(|source| CliError::CopyFailed {
            from: path.to_path_buf(),
            to: destination.clone(),
            source,
        })?;
        destination
    };
    Ok(destination.display().to_string())
}

fn copy_directory(source: &Path, destination: &Path) -> Result<()> {
    std::fs::create_dir_all(destination).map_err(|source_error| {
        CliError::CreateDirectoryFailed {
            path: destination.to_path_buf(),
            source: source_error,
        }
    })?;
    for entry in walkdir::WalkDir::new(source) {
        let entry = entry.map_err(|source_error| CliError::CommandFailed {
            command: format!(
                "copy classpath directory '{}': {source_error}",
                source.display()
            ),
            status: None,
        })?;
        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(|_| CliError::CommandFailed {
                command: format!("strip classpath directory '{}'", source.display()),
                status: None,
            })?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        let target = destination.join(relative);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target).map_err(|source_error| {
                CliError::CreateDirectoryFailed {
                    path: target.clone(),
                    source: source_error,
                }
            })?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|source_error| {
                    CliError::CreateDirectoryFailed {
                        path: parent.to_path_buf(),
                        source: source_error,
                    }
                })?;
            }
            std::fs::copy(entry.path(), &target).map_err(|source_error| CliError::CopyFailed {
                from: entry.path().to_path_buf(),
                to: target.clone(),
                source: source_error,
            })?;
        }
    }
    Ok(())
}

fn join_classpath(entries: &[String]) -> String {
    let separator = if cfg!(windows) { ";" } else { ":" };
    entries.join(separator)
}

fn native_image_linker_options(
    package_root: &Path,
    manifest: &GraalvmManifest,
    target: &TargetArtifact,
    unpacked: &UnpackedArchive,
) -> Result<Vec<String>> {
    let mut options = vec![format!("-H:CLibraryPath={}", unpacked.root.display())];
    for dependency in &target.native_dependencies {
        if dependency.to_ascii_lowercase().starts_with("/defaultlib:") {
            continue;
        }
        options.push(format!("-H:NativeLinkerOption={dependency}"));
    }
    for flag in &target.native_linker_flags {
        options.push(format!("-H:NativeLinkerOption={flag}"));
    }
    for search_path in &target.native_link_search_paths {
        let (prefix, relative) = split_search_path(search_path);
        let resolved = package_root.join(relative);
        let option = if cfg!(windows) {
            format!("-H:NativeLinkerOption=/LIBPATH:{}", resolved.display())
        } else {
            format!("-H:NativeLinkerOption=-L{}", resolved.display())
        };
        let _ = prefix;
        options.push(option);
    }
    let _ = manifest;
    Ok(options)
}

fn split_search_path(value: &str) -> (&str, &str) {
    for prefix in ["native=", "framework=", "dependency=", "all=", "crate="] {
        if let Some(path) = value.strip_prefix(prefix) {
            return (prefix, path);
        }
    }
    ("", value)
}

fn quote_argfile_argument(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|character| !character.is_whitespace() && character != '"')
    {
        return value.to_owned();
    }
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

struct OutputLock {
    path: PathBuf,
}

impl OutputLock {
    fn acquire(output_directory: &Path) -> Result<Self> {
        let lock_path = output_directory.with_file_name(format!(
            ".{}.lock",
            output_directory
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("image-classpath")
        ));
        let started = Instant::now();
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(_) => return Ok(Self { path: lock_path }),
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
                                "timed out waiting for image classpath lock '{}'",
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

impl Drop for OutputLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        IMAGECLASS_ARGS_FILE, IMAGECLASS_CLASSPATH_FILE, IMAGECLASS_LINKER_OPTIONS_FILE,
        IMAGECLASS_REPORT_FILE, PrepareImageClasspathRequest, classpath_entries_from_file,
        prepare_image_classpath, quote_argfile_argument, version_from_jar_filename,
    };
    use crate::pack::java::graalvm::archive::write_deterministic_zip;
    use crate::pack::java::graalvm::manifest::{
        ArchiveArtifact, BindingIdentity, FileHash, GraalvmManifest, MANIFEST_SCHEMA_VERSION,
        PackageIdentity, STATIC_MARKER_PATH, StaticVariantArtifact, StaticVariantMarker,
        TargetArtifact, crt_for_triple, host_abi_for_triple, libc_for_triple, sha256_hex,
    };
    use crate::target::JavaHostTarget;
    use std::path::{Path, PathBuf};

    struct PackageFixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
        manifest_path: PathBuf,
        jvm_jar: PathBuf,
        consumer_jar: PathBuf,
        package_version: String,
        static_jar: PathBuf,
        archive_path: PathBuf,
        host_target: String,
    }

    fn write_zip(path: &Path, entries: Vec<(String, Vec<u8>)>) -> (String, u64) {
        let sha = write_deterministic_zip(path, &entries).expect("write zip");
        let size = std::fs::metadata(path).expect("zip metadata").len();
        (sha, size)
    }

    fn jar_entries(version: &str) -> Vec<(String, Vec<u8>)> {
        vec![
            (
                "com/example/demo/Demo.class".to_owned(),
                b"demo class".to_vec(),
            ),
            (
                "com/example/demo/Native.class".to_owned(),
                b"native class".to_vec(),
            ),
            (
                "META-INF/maven/com.example/demo/pom.properties".to_owned(),
                format!("artifactId=demo\nversion={version}\n").into_bytes(),
            ),
        ]
    }

    fn write_jvm_jar(root: &Path, name: &str, version: &str) -> PathBuf {
        let path = root.join(name);
        write_zip(&path, jar_entries(version));
        path
    }

    fn package_fixture(version: &str) -> PackageFixture {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("package");
        std::fs::create_dir_all(root.join("com/example/demo")).expect("package java dir");
        std::fs::create_dir_all(root.join("graalvm")).expect("package graalvm dir");
        std::fs::create_dir_all(root.join("static")).expect("package static dir");
        std::fs::create_dir_all(root.join("archives")).expect("package archives dir");

        let java_source = b"package com.example.demo;\npublic final class Demo {}\n".to_vec();
        let shim_source = b"void shim(void) {}\n".to_vec();
        let header = b"void shim(void);\n".to_vec();
        std::fs::write(root.join("com/example/demo/Demo.java"), &java_source).unwrap();
        std::fs::write(root.join("graalvm/boltffi_graalvm.c"), &shim_source).unwrap();
        std::fs::write(root.join("graalvm/boltffi.h"), &header).unwrap();

        let host = JavaHostTarget::current()
            .expect("supported test host")
            .canonical_name()
            .to_owned();
        let rust_triple = if host.contains("windows") {
            "x86_64-pc-windows-msvc"
        } else if host.contains("darwin") {
            "aarch64-apple-darwin"
        } else {
            "x86_64-unknown-linux-gnu"
        };

        let marker = StaticVariantMarker {
            schema_version: MANIFEST_SCHEMA_VERSION,
            library_name: "demo".to_owned(),
            java_package: "com.example.demo".to_owned(),
            module_name: "Demo".to_owned(),
            version: version.to_owned(),
            abi_fingerprint: sha256_hex(b"abi"),
        };
        let mut marker_bytes = serde_json::to_vec_pretty(&marker).unwrap();
        marker_bytes.push(b'\n');
        let static_jar = root.join("static/demo-graalvm.jar");
        let mut entries = jar_entries(version);
        entries.push((STATIC_MARKER_PATH.to_owned(), marker_bytes));
        let (static_jar_sha, static_jar_size) = write_zip(&static_jar, entries);

        let library_bytes = b"static-library-bytes".to_vec();
        let library_sha = sha256_hex(&library_bytes);
        let library_size = library_bytes.len() as u64;
        let archive_relative = format!("archives/{host}/demo.zip");
        let archive_path = root.join(&archive_relative);
        let (archive_sha, archive_size) =
            write_zip(&archive_path, vec![("libdemo.a".to_owned(), library_bytes)]);

        let manifest = GraalvmManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            package: PackageIdentity {
                name: "demo".to_owned(),
                version: version.to_owned(),
            },
            binding: BindingIdentity {
                java_package: "com.example.demo".to_owned(),
                module_name: "Demo".to_owned(),
                library_name: "demo".to_owned(),
                abi_fingerprint: sha256_hex(b"abi"),
                java_sources: vec![FileHash {
                    path: "com/example/demo/Demo.java".to_owned(),
                    sha256: sha256_hex(&java_source),
                    size: java_source.len() as u64,
                }],
                shim_source: FileHash {
                    path: "graalvm/boltffi_graalvm.c".to_owned(),
                    sha256: sha256_hex(&shim_source),
                    size: shim_source.len() as u64,
                },
                header: FileHash {
                    path: "graalvm/boltffi.h".to_owned(),
                    sha256: sha256_hex(&header),
                    size: header.len() as u64,
                },
                required_symbols: Vec::new(),
                static_variant: Some(StaticVariantArtifact {
                    path: "static/demo-graalvm.jar".to_owned(),
                    sha256: static_jar_sha,
                    size: static_jar_size,
                }),
            },
            targets: vec![TargetArtifact {
                host_target: host.clone(),
                rust_target_triple: rust_triple.to_owned(),
                host_abi: host_abi_for_triple(rust_triple),
                libc: libc_for_triple(rust_triple),
                crt: crt_for_triple(rust_triple),
                archive: ArchiveArtifact {
                    path: archive_relative,
                    sha256: archive_sha,
                    size: archive_size,
                    library_entry: "libdemo.a".to_owned(),
                    library_sha256: library_sha,
                    library_size,
                },
                native_link_search_paths: Vec::new(),
                native_dependencies: vec![
                    "kernel32.lib".to_owned(),
                    "/defaultlib:msvcrt".to_owned(),
                ],
                native_linker_flags: Vec::new(),
                required_symbols: Vec::new(),
            }],
        };
        let manifest_path = root.join("manifest.json");
        manifest.write(&manifest_path).expect("write manifest");

        let jvm_jar = write_jvm_jar(
            root.parent().unwrap(),
            &format!("demo-{version}.jar"),
            version,
        );
        let consumer_jar = root.parent().unwrap().join("consumer.jar");
        write_zip(
            &consumer_jar,
            vec![(
                "com/example/consumer/Main.class".to_owned(),
                b"main".to_vec(),
            )],
        );

        PackageFixture {
            _temp: temp,
            root,
            manifest_path,
            jvm_jar,
            consumer_jar,
            package_version: version.to_owned(),
            static_jar,
            archive_path,
            host_target: host,
        }
    }

    fn request(fixture: &PackageFixture) -> PrepareImageClasspathRequest {
        PrepareImageClasspathRequest {
            manifest_path: fixture.manifest_path.clone(),
            host_target: None,
            classpath: vec![fixture.consumer_jar.clone(), fixture.jvm_jar.clone()],
            classpath_file: None,
            static_variant: None,
            output_directory: fixture.root.join("image"),
        }
    }

    #[test]
    fn reads_os_classpath_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("classpath.txt");
        let entries = vec![dir.path().join("a.jar"), dir.path().join("classes")];
        let separator = if cfg!(windows) { ";" } else { ":" };
        let content = entries
            .iter()
            .map(|entry| entry.display().to_string())
            .collect::<Vec<_>>()
            .join(separator);
        std::fs::write(&file, content).expect("write classpath");
        assert_eq!(classpath_entries_from_file(&file).expect("read"), entries);
    }

    #[test]
    fn extracts_version_from_jar_filename() {
        assert_eq!(
            version_from_jar_filename(Path::new("demo_bindings-1.2.3.jar"), "demo_bindings"),
            Some("1.2.3".to_owned())
        );
        assert_eq!(
            version_from_jar_filename(Path::new("demo_bindings.jar"), "demo_bindings"),
            None
        );
    }

    #[test]
    fn quotes_argfile_paths_with_spaces() {
        assert_eq!(quote_argfile_argument("plain"), "plain");
        assert_eq!(quote_argfile_argument("a b"), "\"a b\"");
        assert_eq!(quote_argfile_argument("a\"b"), "\"a\\\"b\"");
    }

    #[test]
    fn replaces_jvm_variant_with_static_variant_and_unpacks_archive() {
        let fixture = package_fixture("1.0.0");
        let report = prepare_image_classpath(&request(&fixture)).expect("prepare classpath");
        assert_eq!(report.host_target, fixture.host_target);
        assert!(report.replaced_jvm_artifact.contains("demo-1.0.0.jar"));
        assert!(report.static_variant.contains("demo-graalvm.jar"));
        assert_eq!(report.classpath.len(), 2);
        assert!(report.classpath[0].ends_with("consumer.jar"));
        assert!(report.classpath[1].ends_with("demo-graalvm.jar"));
        assert!(
            !report
                .classpath
                .iter()
                .any(|entry| entry.contains("demo-1.0.0.jar"))
        );
        assert!(Path::new(&report.unpacked_archive).is_file());
        assert_eq!(
            std::fs::read(
                Path::new(&report.unpacked_archive)
                    .parent()
                    .unwrap()
                    .join("libdemo.a")
            )
            .unwrap(),
            b"static-library-bytes"
        );
        let expected_library_path = format!(
            "-H:CLibraryPath={}",
            Path::new(&report.unpacked_archive)
                .parent()
                .unwrap()
                .to_string_lossy()
        );
        assert!(
            report
                .linker_options
                .iter()
                .any(|option| option == &expected_library_path)
        );
        assert!(
            report
                .linker_options
                .iter()
                .any(|option| option == "-H:NativeLinkerOption=kernel32.lib")
        );
        assert!(
            !report
                .linker_options
                .iter()
                .any(|option| option.contains("/defaultlib:"))
        );
        let output = fixture.root.join("image");
        assert!(output.join(IMAGECLASS_CLASSPATH_FILE).is_file());
        assert!(output.join(IMAGECLASS_LINKER_OPTIONS_FILE).is_file());
        assert!(output.join(IMAGECLASS_ARGS_FILE).is_file());
        assert!(output.join(IMAGECLASS_REPORT_FILE).is_file());
        let args = std::fs::read_to_string(output.join(IMAGECLASS_ARGS_FILE)).unwrap();
        assert!(args.starts_with("-cp\n"));
        assert!(args.contains("-H:CLibraryPath="));
        // Re-running is deterministic and reuses the verified unpack.
        let second = prepare_image_classpath(&request(&fixture)).expect("second classpath");
        assert_eq!(second.unpacked_archive, report.unpacked_archive);
        assert_eq!(second.classpath, report.classpath);
    }

    #[test]
    fn missing_archive_fails_without_jvm_fallback() {
        let fixture = package_fixture("1.0.0");
        std::fs::remove_file(&fixture.archive_path).unwrap();
        let error = prepare_image_classpath(&request(&fixture)).expect_err("missing archive");
        assert!(error.to_string().contains("is missing"));
        assert!(
            error
                .to_string()
                .contains("refusing to fall back to JVM loading")
        );
    }

    #[test]
    fn corrupt_archive_fails_hash_validation() {
        let fixture = package_fixture("1.0.0");
        let mut bytes = std::fs::read(&fixture.archive_path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&fixture.archive_path, bytes).unwrap();
        let error = prepare_image_classpath(&request(&fixture)).expect_err("corrupt archive");
        assert!(error.to_string().contains("failed SHA-256 validation"));
    }

    #[test]
    fn corrupt_manifest_fails() {
        let fixture = package_fixture("1.0.0");
        std::fs::write(&fixture.manifest_path, b"{not json").unwrap();
        let error = prepare_image_classpath(&request(&fixture)).expect_err("corrupt manifest");
        assert!(error.to_string().contains("corrupt GraalVM manifest"));
        std::fs::write(&fixture.manifest_path, b"{}").unwrap();
        let error = prepare_image_classpath(&request(&fixture)).expect_err("invalid manifest");
        assert!(
            error.to_string().contains("corrupt GraalVM manifest")
                || error.to_string().contains("schema")
        );
    }

    #[test]
    fn mixed_versions_fail() {
        let fixture = package_fixture("1.0.0");
        let old_jar = write_jvm_jar(fixture.root.parent().unwrap(), "demo-0.9.0.jar", "0.9.0");
        let mut req = request(&fixture);
        req.classpath = vec![fixture.consumer_jar.clone(), old_jar];
        let error = prepare_image_classpath(&req).expect_err("mixed versions");
        assert!(error.to_string().contains("mixed binding versions"));
    }

    #[test]
    fn duplicate_jvm_artifacts_fail() {
        let fixture = package_fixture("1.0.0");
        let duplicate = write_jvm_jar(
            fixture.root.parent().unwrap(),
            "demo-1.0.0-copy.jar",
            &fixture.package_version,
        );
        let mut req = request(&fixture);
        req.classpath = vec![fixture.jvm_jar.clone(), duplicate];
        let error = prepare_image_classpath(&req).expect_err("duplicate artifacts");
        assert!(error.to_string().contains("multiple JVM binding artifacts"));
    }

    #[test]
    fn both_variants_on_classpath_fail() {
        let fixture = package_fixture("1.0.0");
        let mut req = request(&fixture);
        req.classpath = vec![
            fixture.consumer_jar.clone(),
            fixture.jvm_jar.clone(),
            fixture.static_jar.clone(),
        ];
        let error = prepare_image_classpath(&req).expect_err("both variants");
        assert!(error.to_string().contains("both variants present"));
    }

    #[test]
    fn static_variant_identity_mismatch_fails() {
        let fixture = package_fixture("1.0.0");
        let other = write_jvm_jar(fixture.root.parent().unwrap(), "other-static.jar", "1.0.0");
        let marker = StaticVariantMarker {
            schema_version: MANIFEST_SCHEMA_VERSION,
            library_name: "demo".to_owned(),
            java_package: "com.example.demo".to_owned(),
            module_name: "Demo".to_owned(),
            version: "2.0.0".to_owned(),
            abi_fingerprint: sha256_hex(b"abi"),
        };
        let mut marker_bytes = serde_json::to_vec_pretty(&marker).unwrap();
        marker_bytes.push(b'\n');
        let mut entries = jar_entries("1.0.0");
        entries.push((STATIC_MARKER_PATH.to_owned(), marker_bytes));
        write_zip(&other, entries);
        let mut req = request(&fixture);
        req.static_variant = Some(other);
        let error = prepare_image_classpath(&req).expect_err("wrong static variant");
        assert!(
            error
                .to_string()
                .contains("does not match the manifest identity/ABI fingerprint")
        );
    }

    #[test]
    fn wrong_host_target_fails() {
        let fixture = package_fixture("1.0.0");
        let other_target = if fixture.host_target == "windows-x86_64" {
            "linux-x86_64"
        } else {
            "windows-x86_64"
        };
        let mut req = request(&fixture);
        req.host_target = Some(other_target.to_owned());
        let error = prepare_image_classpath(&req).expect_err("wrong target");
        assert!(error.to_string().contains("wrong target"));
    }

    #[test]
    fn shaded_binding_jar_is_rejected() {
        let fixture = package_fixture("1.0.0");
        let shaded = fixture.root.parent().unwrap().join("shaded-1.0.0.jar");
        let mut entries = jar_entries("1.0.0");
        entries.push((
            "com/example/consumer/Main.class".to_owned(),
            b"main".to_vec(),
        ));
        write_zip(&shaded, entries);
        let mut req = request(&fixture);
        req.classpath = vec![shaded];
        let error = prepare_image_classpath(&req).expect_err("shaded jar");
        assert!(error.to_string().contains("shaded or mixed JVM artifact"));
    }

    #[test]
    fn named_module_binding_jar_is_rejected() {
        let fixture = package_fixture("1.0.0");
        let modular = fixture.root.parent().unwrap().join("modular-1.0.0.jar");
        let mut entries = jar_entries("1.0.0");
        entries.push(("module-info.class".to_owned(), b"module".to_vec()));
        write_zip(&modular, entries);
        let mut req = request(&fixture);
        req.classpath = vec![modular];
        let error = prepare_image_classpath(&req).expect_err("named module");
        assert!(error.to_string().contains("named modules are unsupported"));
    }

    #[test]
    fn tampered_package_source_fails_manifest_validation() {
        let fixture = package_fixture("1.0.0");
        std::fs::write(fixture.root.join("com/example/demo/Demo.java"), b"tampered").unwrap();
        let error = prepare_image_classpath(&request(&fixture)).expect_err("tampered source");
        assert!(
            error
                .to_string()
                .contains("corrupt GraalVM manifest/package")
        );
    }
}
