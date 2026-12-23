//! GraalVM Native Image static C interop bridge.
//!
//! The bridge consumes the shared C ABI contract and produces the C shims used
//! by the generated Java static variant. Public Java renderers consume the
//! native-method metadata carried by [`JniBridgeContract`]; only the private
//! native owner and its `@CFunction` calls differ from the JVM backend.
//!
//! Every generated C shim, `@CEntryPoint`, callback table helper, and deallocator
//! is namespaced by the static library name (`boltffi_graalvm_<library>_...`), so
//! independently generated Java bindings do not collide. Rust `std` and
//! `boltffi_core` runtime exports inside separate static libraries are not
//! namespaced; packaging must use a single aggregate Rust link unit or explicitly
//! validate multiple-definition linker flags before combining two Rust archives.

mod support;
mod upcall;

use std::path::PathBuf;

use askama::Template as AskamaTemplate;
use boltffi_binding::Native;

use crate::{
    bridge::{
        c::CBridgeContract,
        jni::{JniBridgeContract, JniHeaderStyle, JvmClassPath},
    },
    core::{
        BridgeCapabilities, BridgeCapability, BridgeContract, Emitted, Error, FileLayout, FilePath,
        GeneratedOutput, Result, bridge, contract::sealed,
    },
};

pub(crate) use support::{
    ERROR_INVALID_CALLBACK, INLINE_BUFFER_BYTES, INLINE_RECORD_BYTES, RESULT_HEADER_WORDS,
    ShimReturn, callback_handle_method_shim_name, free_buf_shim_name,
    render_c_callback_handle_shim, render_c_direct_batch, render_c_shim, shim_name, shim_prefix,
    stream_batch_shim_name, validate_method,
};
pub(crate) use upcall::{
    builtin_entry_name, callback_entry_name, callback_handle_clone_shim_name,
    callback_handle_completion_entry_name, callback_handle_release_shim_name, closure_entry_name,
    completion_failure_carries_error, completion_shim_name, continuation_entry_name,
    init_shim_name, validate_callback_completion_invoker, validate_callback_handle_completion,
    validate_callback_method, validate_closure_registration,
};

#[derive(AskamaTemplate)]
#[template(path = "bridge/graalvm_static/shims.c", escape = "none")]
struct ShimsTemplate<'shim> {
    header: &'shim str,
    prelude: String,
    shims: Vec<String>,
}

/// A GraalVM static interop bridge layered above the C ABI bridge.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub struct GraalVmStaticBridge {
    class: JvmClassPath,
    path: FilePath,
    library: String,
}

impl GraalVmStaticBridge {
    /// Creates a GraalVM static bridge writing generated shims to `path`.
    pub fn new(
        package: impl Into<String>,
        class: impl Into<String>,
        path: impl Into<PathBuf>,
        library: impl Into<String>,
    ) -> Result<Self> {
        let library = library.into();
        if library.is_empty() {
            return Err(Error::UnsupportedTarget {
                target: "java-graalvm",
                shape: "invalid GraalVM static library name",
            });
        }
        Ok(Self {
            class: JvmClassPath::new(package, class)?,
            path: FilePath::new(path)?,
            library,
        })
    }

    /// Returns the JVM class that owns generated native methods.
    pub fn class(&self) -> &JvmClassPath {
        &self.class
    }

    /// Returns the generated C shim source path.
    pub fn path(&self) -> &FilePath {
        &self.path
    }

    /// Returns the static archive/library name linked by the Java variant.
    pub fn library(&self) -> &str {
        &self.library
    }
}

/// Contract produced by [`GraalVmStaticBridge`].
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct GraalVmStaticBridgeContract {
    jni: JniBridgeContract,
    library: String,
    capabilities: BridgeCapabilities,
}

impl GraalVmStaticBridgeContract {
    /// Returns the shared native-method metadata contract.
    pub fn jni(&self) -> &JniBridgeContract {
        &self.jni
    }

    /// Returns the static archive/library name linked by the Java variant.
    pub fn library(&self) -> &str {
        &self.library
    }
}

impl BridgeContract for GraalVmStaticBridgeContract {
    type Surface = Native;

    fn capabilities(&self) -> &BridgeCapabilities {
        &self.capabilities
    }
}

impl sealed::BridgeContract for GraalVmStaticBridgeContract {}

impl bridge::BridgeBackend for GraalVmStaticBridge {
    type Surface = Native;
    type Input = CBridgeContract;
    type Contract = GraalVmStaticBridgeContract;

    fn build_contract(&self, input: &Self::Input) -> Result<Self::Contract> {
        let jni = JniBridgeContract::from_c_bridge(
            self.class.clone(),
            self.path.clone(),
            JniHeaderStyle::default(),
            input,
        )?;
        Ok(GraalVmStaticBridgeContract {
            jni,
            library: self.library.clone(),
            capabilities: BridgeCapabilities::new()
                .stable(BridgeCapability::CAbi)
                .stable(BridgeCapability::GraalVmStatic),
        })
    }

    fn render_bridge(
        &self,
        _input: &Self::Input,
        contract: &Self::Contract,
    ) -> Result<GeneratedOutput> {
        let source = render_shims(contract.jni(), contract.library())?;
        FileLayout::single(self.path.clone()).assemble([Emitted::primary(source)])
    }
}

impl sealed::BridgeBackend for GraalVmStaticBridge {}

fn render_shims(contract: &JniBridgeContract, library: &str) -> Result<String> {
    let mut shims = Vec::new();
    if let Ok(upcalls) = upcall::render_upcalls(library, contract) {
        if !upcalls.declarations.is_empty() {
            shims.push(upcalls.declarations.join("\n"));
        }
        if !upcalls.definitions.is_empty() {
            shims.push(upcalls.definitions.join("\n\n"));
        }
    }
    if let Ok(completions) = upcall::render_callback_completion_shims(library, contract)
        && !completions.is_empty()
    {
        shims.push(completions.join("\n\n"));
    }
    for method in contract.native_methods() {
        if let Ok(shim) = render_c_shim(library, method) {
            shims.push(shim);
        }
    }
    for batch in contract.direct_batches() {
        if let Ok(shim) = render_c_direct_batch(library, batch) {
            shims.push(shim);
        }
    }
    for registration in contract.callbacks() {
        for handle_method in registration.handle_methods() {
            if let Ok(shim) = render_c_callback_handle_shim(library, handle_method) {
                shims.push(shim);
            }
        }
    }
    let free_name = free_buf_shim_name(library);
    shims.push(format!(
        "void {free_name}(int64_t ptr, int64_t len, int64_t cap, int64_t align) {{\n    FfiBuf_u8 buf;\n    buf.ptr = (uint8_t *)(uintptr_t)ptr;\n    buf.len = (uintptr_t)len;\n    buf.cap = (uintptr_t)cap;\n    buf.align = (uintptr_t)align;\n    boltffi_free_buf(buf);\n}}"
    ));
    ShimsTemplate {
        header: contract.c_header().as_str(),
        prelude: support::c_prelude(),
        shims,
    }
    .render()
    .map_err(Error::from)
}
