//! Java target rendered through the shared JNI bridge.

mod admission;
mod bridge;
mod codec;
mod graalvm;
mod graalvm_codegen;
mod name_style;
mod primitive;
mod render;
mod runtime;
mod syntax;
mod version;

use std::path::PathBuf;

use boltffi_binding::{
    Bindings, CallbackDecl, ClassDecl, ConstantDecl, CustomTypeDecl, DeclarationRef, EnumDecl,
    FunctionDecl, Native, RecordDecl, StreamDecl,
};

use crate::{
    bridge::{
        c::CBridge,
        jni::{JniBridge, JniBridgeContract},
    },
    core::{
        BindingCapability, BridgeCapability, BridgeLayer, CapabilityRequirements, CoverageMode,
        CoverageReport, Emitted, Error, GeneratedOutput, HostCapabilities, RenderContext,
        RenderedDeclaration, Result, Target, contract::sealed, host,
    },
    target::jvm::{LibraryName, NativeLibraries},
};

pub use crate::target::jvm::DesktopLoader as JavaDesktopLoader;
use bridge::JavaBridge;
pub use graalvm::GraalVmJavaHost;
pub use name_style::{JavaFile, JavaPackage};
use render::{Call, Callback, Class, Constant, Enumeration, ErasedSignature, Module, Record};
use syntax::{Syntax, TypeIdentifier};
pub use version::JavaVersion;

/// Java host renderer for one generated JNI owner class.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct JavaHost {
    package: JavaPackage,
    file: JavaFile,
    runtime_file: JavaFile,
    c_header: PathBuf,
    jni_source: PathBuf,
    native_libraries: NativeLibraries,
    java_version: JavaVersion,
    graalvm_library: Option<String>,
    graalvm_source: PathBuf,
}

impl JavaHost {
    const NATIVE_CLASS: &'static str = "Native";
    const RUNTIME_CLASS: &'static str = "BoltFFINativeRuntime";
    const TARGET: &'static str = "java";

    /// Creates a Java 8 host renderer.
    pub fn new(package: impl Into<String>, file: impl Into<String>) -> Result<Self> {
        Self::for_version(package, file, JavaVersion::default())
    }

    /// Creates a host renderer using a Java release's lexical rules.
    pub fn for_version(
        package: impl Into<String>,
        file: impl Into<String>,
        version: JavaVersion,
    ) -> Result<Self> {
        let package = JavaPackage::parse_for(package, version)?;
        let file = JavaFile::parse_for(file, version)?;
        let runtime_file = JavaFile::parse_for(Self::RUNTIME_CLASS, version)?;
        if file.as_str() == Self::NATIVE_CLASS
            || file.as_str().eq_ignore_ascii_case(runtime_file.as_str())
        {
            return Err(Error::JavaNameCollision {
                scope: package.to_string(),
                name: file.as_str().to_owned(),
            });
        }
        Ok(Self {
            package,
            file,
            runtime_file,
            c_header: PathBuf::from("jni/boltffi.h"),
            jni_source: PathBuf::from("jni/jni_glue.c"),
            native_libraries: NativeLibraries::boltffi()?,
            java_version: version,
            graalvm_library: None,
            graalvm_source: PathBuf::from("graalvm/boltffi_graalvm.c"),
        })
    }

    /// Selects the generated C header path.
    pub fn c_header(mut self, path: impl Into<PathBuf>) -> Self {
        self.c_header = path.into();
        self
    }

    /// Selects the generated JNI source path.
    pub fn jni_source(mut self, path: impl Into<PathBuf>) -> Self {
        self.jni_source = path.into();
        self
    }

    /// Selects the Android native library load name.
    pub fn android_library(mut self, library: impl Into<String>) -> Result<Self> {
        self.native_libraries = self
            .native_libraries
            .with_android(LibraryName::parse(library)?);
        Ok(self)
    }

    /// Selects the desktop JNI wrapper library load name.
    pub fn desktop_jni_library(mut self, library: impl Into<String>) -> Result<Self> {
        self.native_libraries = self
            .native_libraries
            .with_desktop_jni(LibraryName::parse(library)?);
        Ok(self)
    }

    /// Selects the desktop fallback native library load name.
    pub fn desktop_fallback_library(mut self, library: impl Into<String>) -> Result<Self> {
        self.native_libraries = self
            .native_libraries
            .with_desktop_fallback(LibraryName::parse(library)?);
        Ok(self)
    }

    /// Selects the desktop native-library loading policy.
    pub fn desktop_loader(mut self, loader: JavaDesktopLoader) -> Self {
        self.native_libraries = self.native_libraries.with_desktop_loader(loader);
        self
    }

    /// Selects the minimum Java source and runtime release.
    pub fn version(mut self, version: JavaVersion) -> Result<Self> {
        self.validate_version(version)?;
        self.java_version = version;
        Ok(self)
    }

    pub(crate) fn into_graalvm_static(mut self, library: impl Into<String>) -> Result<Self> {
        let library = library.into();
        if library.is_empty()
            || library
                .chars()
                .any(|character| character.is_control() || matches!(character, '"' | '\\'))
        {
            return Err(Self::unsupported("invalid GraalVM static library name"));
        }
        self.graalvm_library = Some(library);
        self.c_header = PathBuf::from("graalvm/boltffi.h");
        self.graalvm_source = PathBuf::from("graalvm/boltffi_graalvm.c");
        Ok(self)
    }

    pub(crate) fn graalvm_source(&self) -> &PathBuf {
        &self.graalvm_source
    }

    pub(crate) fn c_header_path(&self) -> &PathBuf {
        &self.c_header
    }

    fn target(&self) -> Result<Target<Self, BridgeLayer<CBridge, JniBridge>>> {
        self.validate_version(self.java_version)?;
        self.validate_native_libraries()?;
        let c_bridge = CBridge::new(self.c_header.clone())?;
        let jni_bridge = JniBridge::new(
            self.package.to_string(),
            Self::NATIVE_CLASS,
            self.jni_source.clone(),
        )?;
        Ok(Target::new(
            self.clone(),
            BridgeLayer::new(c_bridge, jni_bridge),
        ))
    }

    /// Renders Java bindings with the requested coverage policy.
    pub fn render_with_coverage(
        &self,
        bindings: &Bindings<Native>,
        mode: crate::core::CoverageMode,
    ) -> Result<GeneratedOutput> {
        match mode {
            CoverageMode::Complete => self.target()?.render(bindings),
            CoverageMode::Partial => {
                let (bindings, coverage) = admission::Selection::new(self, bindings)?.into_parts();
                self.target()?
                    .render_partial(&bindings)
                    .map(|output| output.with_coverage(coverage))
            }
        }
    }

    /// Returns the Java package name.
    pub fn package(&self) -> &JavaPackage {
        &self.package
    }

    /// Returns the generated Java file name.
    pub fn file(&self) -> &JavaFile {
        &self.file
    }

    /// Returns the selected Java source and runtime release.
    pub const fn java_version(&self) -> JavaVersion {
        self.java_version
    }

    fn native_owner(&self) -> TypeIdentifier {
        TypeIdentifier::known(Self::NATIVE_CLASS, self.java_version)
    }

    fn runtime_owner(&self) -> TypeIdentifier {
        TypeIdentifier::known(Self::RUNTIME_CLASS, self.java_version)
    }

    fn runtime_file(&self) -> &JavaFile {
        &self.runtime_file
    }

    fn native_libraries(&self) -> &NativeLibraries {
        &self.native_libraries
    }

    fn validate_version(&self, version: JavaVersion) -> Result<()> {
        self.package.validate(version)?;
        self.file.validate(version)?;
        self.runtime_file.validate(version)
    }

    fn validate_native_libraries(&self) -> Result<()> {
        let preferred = self.native_libraries.desktop_jni().as_str();
        let fallback = self.native_libraries.desktop_fallback().as_str();
        match preferred != fallback && preferred.eq_ignore_ascii_case(fallback) {
            true => Err(Error::JavaNameCollision {
                scope: "desktop native libraries".to_owned(),
                name: fallback.to_owned(),
            }),
            false => Ok(()),
        }
    }

    fn unsupported(shape: &'static str) -> Error {
        Error::UnsupportedTarget {
            target: Self::TARGET,
            shape,
        }
    }

    fn broken_bridge_contract(invariant: &'static str) -> Error {
        Error::BrokenBridgeContract {
            bridge: Self::TARGET,
            invariant,
        }
    }

    fn function_plan(
        &self,
        declaration: &FunctionDecl<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<Call> {
        Call::from_function(
            declaration,
            bridge,
            &self.native_owner(),
            self.java_version,
            context,
        )
    }

    fn record_plan(
        &self,
        declaration: &RecordDecl<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<Record> {
        Record::from_declaration(
            declaration,
            bridge,
            &self.native_owner(),
            self.java_version,
            context,
        )
    }

    fn enum_plan(
        &self,
        declaration: &EnumDecl<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<Enumeration> {
        Enumeration::from_declaration(
            declaration,
            bridge,
            &self.native_owner(),
            self.package(),
            self.java_version,
            context,
        )
    }

    fn class_plan(
        &self,
        declaration: &ClassDecl<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<Class> {
        Class::from_declaration(
            declaration,
            bridge,
            &self.native_owner(),
            self.java_version,
            context,
        )
    }

    fn callback_plan(
        &self,
        declaration: &CallbackDecl<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<Callback> {
        Callback::from_declaration(declaration, bridge, self.java_version, context)
    }

    pub(crate) fn validate_signatures(
        &self,
        bindings: &Bindings<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<()> {
        let functions = bindings
            .decls()
            .iter()
            .filter_map(|declaration| match DeclarationRef::from(declaration) {
                DeclarationRef::Function(function) => Some(function),
                _ => None,
            })
            .try_fold(Vec::new(), |mut signatures, function| -> Result<_> {
                signatures.extend(self.function_plan(function, bridge, context)?.signatures());
                Ok(signatures)
            })?;
        ErasedSignature::validate_owner(self.file(), &functions)?;
        bindings.decls().iter().try_for_each(|declaration| {
            match DeclarationRef::from(declaration) {
                DeclarationRef::Record(declaration) => {
                    let record = self.record_plan(declaration, bridge, context)?;
                    let signatures = record.signatures();
                    ErasedSignature::validate_owner(
                        &Record::file_for(declaration, self.java_version)?,
                        &signatures,
                    )
                }
                DeclarationRef::Enum(declaration) => {
                    let enumeration = self.enum_plan(declaration, bridge, context)?;
                    let signatures = enumeration.signatures();
                    ErasedSignature::validate_owner(
                        &Enumeration::file_for(declaration, self.java_version)?,
                        &signatures,
                    )
                }
                DeclarationRef::Class(declaration) => {
                    let class = self.class_plan(declaration, bridge, context)?;
                    let signatures = class.signatures();
                    ErasedSignature::validate_owner(
                        &Class::file_for(declaration, self.java_version)?,
                        &signatures,
                    )
                }
                DeclarationRef::Callback(declaration) => {
                    let callback = self.callback_plan(declaration, bridge, context)?;
                    let signatures = callback.signatures();
                    ErasedSignature::validate_owner(
                        &Callback::file_for(declaration, self.java_version)?,
                        &signatures,
                    )
                }
                _ => Ok(()),
            }
        })
    }

    pub(crate) fn capabilities(&self) -> HostCapabilities {
        HostCapabilities::new()
            .stable(BindingCapability::Functions)
            .stable(BindingCapability::Records)
            .stable(BindingCapability::Enums)
            .stable(BindingCapability::Classes)
            .stable(BindingCapability::Callbacks)
            .stable(BindingCapability::Streams)
            .stable(BindingCapability::CustomTypes)
            .stable(BindingCapability::Constants)
    }
}

impl JavaHost {
    pub(crate) fn render_record(
        &self,
        declaration: &RecordDecl<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<Emitted> {
        self.record_plan(declaration, bridge, context)?.render(
            self.package(),
            render::async_api::AsyncNamespace::for_owner(
                self,
                context.bindings(),
                DeclarationRef::Record(declaration),
            )?
            .as_ref(),
            match self.graalvm_library {
                Some(_) => "BoltFfiStatic",
                None => "java.nio.ByteBuffer",
            },
        )
    }

    pub(crate) fn render_enumeration(
        &self,
        declaration: &EnumDecl<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<Emitted> {
        self.enum_plan(declaration, bridge, context)?.render(
            self.package(),
            render::async_api::AsyncNamespace::for_owner(
                self,
                context.bindings(),
                DeclarationRef::Enum(declaration),
            )?
            .as_ref(),
        )
    }

    pub(crate) fn render_function(
        &self,
        declaration: &FunctionDecl<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<Emitted> {
        self.function_plan(declaration, bridge, context)?.render()
    }

    pub(crate) fn render_class(
        &self,
        declaration: &ClassDecl<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<Emitted> {
        self.class_plan(declaration, bridge, context)?.render(
            self.package(),
            render::async_api::AsyncNamespace::for_owner(
                self,
                context.bindings(),
                DeclarationRef::Class(declaration),
            )?
            .as_ref(),
        )
    }

    pub(crate) fn render_callback(
        &self,
        declaration: &CallbackDecl<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<Emitted> {
        self.callback_plan(declaration, bridge, context)?
            .render(self.package())
    }

    pub(crate) fn render_stream(&self, declaration: &StreamDecl<Native>) -> Result<Emitted> {
        admission::StreamShape::classify(declaration).require_supported()?;
        Ok(Emitted::primary(""))
    }

    pub(crate) fn render_constant(
        &self,
        declaration: &ConstantDecl<Native>,
        bridge: &dyn JavaBridge,
        context: &RenderContext<Native>,
    ) -> Result<Emitted> {
        if declaration.owner().is_some() {
            return Ok(Emitted::primary(""));
        }
        Constant::from_declaration(
            declaration,
            bridge,
            &self.native_owner(),
            self.java_version,
            context,
        )?
        .render()
    }
}

impl host::HostBackend for JavaHost {
    type Surface = Native;
    type Bridge = JniBridgeContract;
    type Syntax = Syntax;

    fn name(&self) -> &'static str {
        Self::TARGET
    }

    fn binding_capabilities(&self) -> HostCapabilities {
        self.capabilities()
    }

    fn bridge_capabilities(&self) -> CapabilityRequirements<BridgeCapability> {
        CapabilityRequirements::new().require(BridgeCapability::Jni)
    }

    fn preflight_coverage(
        &self,
        bindings: &Bindings<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<CoverageReport> {
        self.validate_signatures(bindings, bridge, context)?;
        Ok(CoverageReport::new())
    }

    fn record(
        &self,
        declaration: &RecordDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.render_record(declaration, bridge, context)
    }

    fn enumeration(
        &self,
        declaration: &EnumDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.render_enumeration(declaration, bridge, context)
    }

    fn function(
        &self,
        declaration: &FunctionDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.render_function(declaration, bridge, context)
    }

    fn class(
        &self,
        declaration: &ClassDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.render_class(declaration, bridge, context)
    }

    fn callback(
        &self,
        declaration: &CallbackDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.render_callback(declaration, bridge, context)
    }

    fn stream(
        &self,
        declaration: &StreamDecl<Self::Surface>,
        _: &Self::Bridge,
        _: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.render_stream(declaration)
    }

    fn constant(
        &self,
        declaration: &ConstantDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.render_constant(declaration, bridge, context)
    }

    fn custom_type(
        &self,
        _: &CustomTypeDecl,
        _: &Self::Bridge,
        _: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        Ok(Emitted::primary(""))
    }

    fn assemble<'decl>(
        &self,
        _: &Bindings<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
        declarations: Vec<RenderedDeclaration<'decl, Self::Surface>>,
    ) -> Result<GeneratedOutput> {
        Module::new(self, bridge, context, declarations).render()
    }
}

impl sealed::HostBackend for JavaHost {}
