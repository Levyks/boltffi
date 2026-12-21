//! Java target variant that links statically into GraalVM Native Image.

use boltffi_binding::{
    Bindings, CallbackDecl, ClassDecl, ConstantDecl, Crossing, CustomTypeDecl, DeclarationRef,
    DirectValueType, EnumDecl, FunctionDecl, Native, RecordDecl, StreamDecl,
};

use crate::{
    bridge::{
        c::CBridge,
        graalvm_static::{GraalVmStaticBridge, GraalVmStaticBridgeContract, plan_scalar_method},
    },
    core::{
        BridgeCapability, BridgeLayer, CapabilityRequirements, CoverageMode, CoverageReport,
        DeclarationLabel, Emitted, GeneratedOutput, HostCapabilities, RenderContext,
        RenderedDeclaration, Result, Target, UnsupportedDeclaration, contract::sealed, host,
    },
    target::java::{
        JavaHost, JavaVersion,
        render::{Call, Module},
        syntax::{Syntax, TypeIdentifier},
    },
};

/// Java host renderer for the GraalVM Native Image static interop variant.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct GraalVmJavaHost {
    host: JavaHost,
    library: String,
}

impl GraalVmJavaHost {
    const NATIVE_CLASS: &'static str = "Native";
    const TARGET: &'static str = "java-graalvm";

    /// Creates a Java 8 GraalVM static host renderer.
    pub fn new(
        package: impl Into<String>,
        file: impl Into<String>,
        library: impl Into<String>,
    ) -> Result<Self> {
        Self::for_version(package, file, JavaVersion::default(), library)
    }

    /// Creates a GraalVM static host renderer using a Java release's lexical rules.
    pub fn for_version(
        package: impl Into<String>,
        file: impl Into<String>,
        version: JavaVersion,
        library: impl Into<String>,
    ) -> Result<Self> {
        let library = library.into();
        let host =
            JavaHost::for_version(package, file, version)?.into_graalvm_static(library.clone())?;
        Ok(Self { host, library })
    }

    /// Selects the minimum Java source and runtime release.
    pub fn version(mut self, version: JavaVersion) -> Result<Self> {
        self.host = self.host.version(version)?;
        Ok(self)
    }

    fn target(&self) -> Result<Target<Self, BridgeLayer<CBridge, GraalVmStaticBridge>>> {
        let c_bridge = CBridge::new(self.host.c_header_path().clone())?;
        let static_bridge = GraalVmStaticBridge::new(
            self.host.package().to_string(),
            Self::NATIVE_CLASS,
            self.host.graalvm_source().clone(),
        )?;
        Ok(Target::new(
            self.clone(),
            BridgeLayer::new(c_bridge, static_bridge),
        ))
    }

    /// Renders Java bindings with the requested coverage policy.
    pub fn render_with_coverage(
        &self,
        bindings: &Bindings<Native>,
        mode: CoverageMode,
    ) -> Result<GeneratedOutput> {
        match mode {
            CoverageMode::Complete => self.target()?.render(bindings),
            CoverageMode::Partial => self.target()?.render_partial(bindings),
        }
    }

    /// Returns the Java package name.
    pub fn package(&self) -> &crate::target::java::JavaPackage {
        self.host.package()
    }

    /// Returns the selected Java source and runtime release.
    pub const fn java_version(&self) -> JavaVersion {
        self.host.java_version()
    }

    fn validate_function(
        &self,
        declaration: &FunctionDecl<Native>,
        bridge: &GraalVmStaticBridgeContract,
        _context: &RenderContext<Native>,
    ) -> std::result::Result<(), &'static str> {
        let callable = declaration.callable();
        if callable.execution().is_some() {
            return Err("asynchronous functions are not supported yet");
        }
        if callable.error().is_some() {
            return Err("fallible error returns are not supported yet");
        }
        for parameter in callable.params() {
            if !matches!(
                parameter.crossing(),
                Crossing::Direct(DirectValueType::Primitive(_))
            ) {
                return Err("only direct primitive parameters are supported yet");
            }
        }
        if let Some(returns) = callable.returns()
            && !matches!(returns, Crossing::Direct(DirectValueType::Primitive(_)))
        {
            return Err("only direct primitive returns are supported yet");
        }
        let method = bridge
            .jni()
            .source_method(declaration.symbol().id())
            .ok_or("native symbol has no static C bridge entry")?;
        plan_scalar_method(method)?;
        Ok(())
    }

    fn function_signature(
        &self,
        declaration: &FunctionDecl<Native>,
        bridge: &GraalVmStaticBridgeContract,
        context: &RenderContext<Native>,
    ) -> String {
        let native_owner = TypeIdentifier::known(Self::NATIVE_CLASS, self.host.java_version());
        Call::from_function(
            declaration,
            bridge,
            &native_owner,
            self.host.java_version(),
            context,
        )
        .map(|call| call.signature().to_string())
        .unwrap_or_else(|_| format!("{}()", declaration.name().as_path_string()))
    }
}

impl host::HostBackend for GraalVmJavaHost {
    type Surface = Native;
    type Bridge = GraalVmStaticBridgeContract;
    type Syntax = Syntax;

    fn name(&self) -> &'static str {
        Self::TARGET
    }

    fn binding_capabilities(&self) -> HostCapabilities {
        self.host.capabilities()
    }

    fn bridge_capabilities(&self) -> CapabilityRequirements<BridgeCapability> {
        CapabilityRequirements::new().require(BridgeCapability::GraalVmStatic)
    }

    fn preflight_coverage(
        &self,
        bindings: &Bindings<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<CoverageReport> {
        let mut coverage = CoverageReport::new();
        for declaration in bindings.decls() {
            let declaration_ref = DeclarationRef::from(declaration);
            let label = DeclarationLabel::from_ref(declaration_ref);
            match declaration_ref {
                DeclarationRef::Function(function) => {
                    if let Err(reason) = self.validate_function(function, bridge, context) {
                        let signature = self.function_signature(function, bridge, context);
                        coverage.push(UnsupportedDeclaration::new(
                            label,
                            format!(
                                "Rust symbol `{}`, Java `{}`: {reason}",
                                function.symbol().name().as_str(),
                                signature
                            ),
                        ));
                    }
                }
                DeclarationRef::CustomType(_) => {}
                _ => coverage.push(UnsupportedDeclaration::new(
                    label.clone(),
                    format!(
                        "Rust symbol (not applicable), Java `{}`: {} declarations are not supported yet by the Java GraalVM static backend",
                        label.name(),
                        label.kind()
                    ),
                )),
            }
        }
        if coverage.is_complete() {
            self.host.validate_signatures(bindings, bridge, context)?;
        }
        Ok(coverage)
    }

    fn record(
        &self,
        _: &RecordDecl<Self::Surface>,
        _: &Self::Bridge,
        _: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        Ok(Emitted::primary(""))
    }

    fn enumeration(
        &self,
        _: &EnumDecl<Self::Surface>,
        _: &Self::Bridge,
        _: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        Ok(Emitted::primary(""))
    }

    fn function(
        &self,
        declaration: &FunctionDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        if self
            .validate_function(declaration, bridge, context)
            .is_err()
        {
            return Ok(Emitted::primary(""));
        }
        self.host.render_function(declaration, bridge, context)
    }

    fn class(
        &self,
        _: &ClassDecl<Self::Surface>,
        _: &Self::Bridge,
        _: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        Ok(Emitted::primary(""))
    }

    fn callback(
        &self,
        _: &CallbackDecl<Self::Surface>,
        _: &Self::Bridge,
        _: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        Ok(Emitted::primary(""))
    }

    fn stream(
        &self,
        _: &StreamDecl<Self::Surface>,
        _: &Self::Bridge,
        _: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        Ok(Emitted::primary(""))
    }

    fn constant(
        &self,
        _: &ConstantDecl<Self::Surface>,
        _: &Self::Bridge,
        _: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        Ok(Emitted::primary(""))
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
        Module::new_graalvm(
            &self.host,
            bridge,
            context,
            declarations,
            self.library.clone(),
        )
        .render()
    }
}

impl sealed::HostBackend for GraalVmJavaHost {}
