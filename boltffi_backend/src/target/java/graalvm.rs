//! Java target variant that links statically into GraalVM Native Image.

use std::collections::{HashMap, HashSet};

use boltffi_binding::{
    Bindings, CallbackDecl, CallbackId, ClassDecl, ConstantDecl, ConstantValueDecl, CustomTypeDecl,
    DeclarationRef, EnumDecl, FunctionDecl, Native, RecordDecl, StreamDecl, SymbolId,
};

use crate::{
    bridge::{
        c::CBridge,
        graalvm_static::{
            GraalVmStaticBridge, GraalVmStaticBridgeContract, render_c_shim, validate_method,
        },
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
            self.library.clone(),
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
        let mut symbol_labels: HashMap<SymbolId, DeclarationLabel> = HashMap::new();
        let mut callback_labels: HashMap<CallbackId, DeclarationLabel> = HashMap::new();
        for declaration in bindings.decls() {
            let declaration_ref = DeclarationRef::from(declaration);
            let label = DeclarationLabel::from_ref(declaration_ref);
            match declaration_ref {
                DeclarationRef::Function(function) => {
                    symbol_labels.insert(function.symbol().id(), label);
                }
                DeclarationRef::Record(record) => {
                    for initializer in record.initializers() {
                        symbol_labels.insert(initializer.symbol().id(), label.clone());
                    }
                    for method in record.methods() {
                        symbol_labels.insert(method.target().id(), label.clone());
                    }
                }
                DeclarationRef::Enum(enumeration) => {
                    for initializer in enumeration.initializers() {
                        symbol_labels.insert(initializer.symbol().id(), label.clone());
                    }
                    for method in enumeration.methods() {
                        symbol_labels.insert(method.target().id(), label.clone());
                    }
                }
                DeclarationRef::Class(class) => {
                    symbol_labels.insert(class.release().id(), label.clone());
                    for initializer in class.initializers() {
                        symbol_labels.insert(initializer.symbol().id(), label.clone());
                    }
                    for method in class.methods() {
                        symbol_labels.insert(method.target().id(), label.clone());
                    }
                }
                DeclarationRef::Stream(stream) => {
                    let protocol = stream.protocol();
                    for symbol in [
                        protocol.subscribe(),
                        protocol.pop_batch(),
                        protocol.wait(),
                        protocol.poll(),
                        protocol.unsubscribe(),
                        protocol.free(),
                    ] {
                        symbol_labels.insert(symbol.id(), label.clone());
                    }
                }
                DeclarationRef::Callback(callback) => {
                    callback_labels.insert(callback.id(), label);
                }
                DeclarationRef::Constant(constant) => {
                    if let ConstantValueDecl::Accessor { symbol, .. } = constant.value() {
                        symbol_labels.insert(symbol.id(), label);
                    }
                }
                DeclarationRef::CustomType(_) => {}
            }
        }

        let complete = matches!(context.coverage_mode(), CoverageMode::Complete);
        let contract_diagnostics = super::graalvm_codegen::collect_contract_unsupported(
            bridge,
            &self.library,
            self.host.java_version(),
        );
        let contract_callback_ids: HashSet<CallbackId> = contract_diagnostics
            .iter()
            .filter_map(|unsupported| unsupported.callback_id)
            .collect();
        let mut handled_symbols: HashSet<SymbolId> = HashSet::new();
        let mut failed_callbacks: HashSet<CallbackId> = HashSet::new();
        for declaration in bindings.decls() {
            let declaration_ref = DeclarationRef::from(declaration);
            let label = DeclarationLabel::from_ref(declaration_ref);
            match declaration_ref {
                DeclarationRef::Function(function) => {
                    let source_method = bridge.jni().source_method(function.symbol().id());
                    let rendered = source_method
                        .ok_or_else(|| "native symbol has no static C bridge entry".to_owned())
                        .and_then(|_| {
                            let native_owner =
                                TypeIdentifier::known(Self::NATIVE_CLASS, self.host.java_version());
                            Call::from_function(
                                function,
                                bridge,
                                &native_owner,
                                self.host.java_version(),
                                context,
                            )
                            .map(|_| ())
                            .map_err(|error| error.to_string())
                        });
                    if let Err(reason) = rendered {
                        handled_symbols.insert(function.symbol().id());
                        if complete {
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
                        continue;
                    }
                    if let Some(method) = source_method
                        && let Err(reason) = validate_method(method)
                            .map_err(str::to_owned)
                            .and_then(|_| {
                                render_c_shim(&self.library, method).map_err(str::to_owned)
                            })
                    {
                        let signature = self.function_signature(function, bridge, context);
                        coverage.push(UnsupportedDeclaration::new(
                            label,
                            format!(
                                "Rust symbol `{}`, Java `{}`: {reason}",
                                function.symbol().name().as_str(),
                                signature
                            ),
                        ));
                        handled_symbols.insert(function.symbol().id());
                    }
                }
                DeclarationRef::Record(declaration) => {
                    if complete
                        && let Err(error) = self.host.render_record(declaration, bridge, context)
                    {
                        coverage.push(UnsupportedDeclaration::new(label, format!("{error}")));
                    }
                }
                DeclarationRef::Enum(declaration) => {
                    if complete
                        && let Err(error) =
                            self.host.render_enumeration(declaration, bridge, context)
                    {
                        coverage.push(UnsupportedDeclaration::new(label, format!("{error}")));
                    }
                }
                DeclarationRef::Class(declaration) => {
                    if complete
                        && let Err(error) = self.host.render_class(declaration, bridge, context)
                    {
                        coverage.push(UnsupportedDeclaration::new(label, format!("{error}")));
                    }
                }
                DeclarationRef::Callback(declaration) => {
                    if let Err(error) = self.host.render_callback(declaration, bridge, context) {
                        failed_callbacks.insert(declaration.id());
                        if complete && !contract_callback_ids.contains(&declaration.id()) {
                            coverage.push(UnsupportedDeclaration::new(label, format!("{error}")));
                        }
                    }
                }
                DeclarationRef::Stream(declaration) => {
                    if complete && let Err(error) = self.host.render_stream(declaration) {
                        coverage.push(UnsupportedDeclaration::new(label, format!("{error}")));
                    }
                }
                DeclarationRef::Constant(declaration) => {
                    if complete
                        && let Err(error) = self.host.render_constant(declaration, bridge, context)
                    {
                        coverage.push(UnsupportedDeclaration::new(label, format!("{error}")));
                    }
                }
                DeclarationRef::CustomType(_) => {}
            }
        }
        for unsupported in contract_diagnostics {
            if let Some(symbol) = unsupported.source_symbol
                && handled_symbols.contains(&symbol)
            {
                continue;
            }
            if let Some(callback) = unsupported.callback_id
                && !complete
                && failed_callbacks.contains(&callback)
            {
                continue;
            }
            let label = unsupported
                .source_symbol
                .and_then(|symbol| symbol_labels.get(&symbol).cloned())
                .or_else(|| {
                    unsupported
                        .callback_id
                        .and_then(|callback| callback_labels.get(&callback).cloned())
                })
                .unwrap_or_else(|| {
                    DeclarationLabel::new(
                        "contract",
                        &boltffi_binding::CanonicalName::single("static-bridge"),
                    )
                });
            coverage.push(UnsupportedDeclaration::new(
                label,
                format!(
                    "Rust symbol `{}`, Java `{}`: {}",
                    unsupported.rust_symbol, unsupported.java_signature, unsupported.reason
                ),
            ));
        }
        if complete && !coverage.is_complete() {
            let unsupported = &coverage.unsupported()[0];
            return Err(unsupported
                .declaration()
                .coverage_error(Self::TARGET, unsupported.reason()));
        }
        if coverage.is_complete() {
            self.host.validate_signatures(bindings, bridge, context)?;
        }
        Ok(coverage)
    }

    fn record(
        &self,
        declaration: &RecordDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.host.render_record(declaration, bridge, context)
    }

    fn enumeration(
        &self,
        declaration: &EnumDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.host.render_enumeration(declaration, bridge, context)
    }

    fn function(
        &self,
        declaration: &FunctionDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.host.render_function(declaration, bridge, context)
    }

    fn class(
        &self,
        declaration: &ClassDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.host.render_class(declaration, bridge, context)
    }

    fn callback(
        &self,
        declaration: &CallbackDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.host.render_callback(declaration, bridge, context)
    }

    fn stream(
        &self,
        declaration: &StreamDecl<Self::Surface>,
        _: &Self::Bridge,
        _: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.host.render_stream(declaration)
    }

    fn constant(
        &self,
        declaration: &ConstantDecl<Self::Surface>,
        bridge: &Self::Bridge,
        context: &RenderContext<Self::Surface>,
    ) -> Result<Emitted> {
        self.host.render_constant(declaration, bridge, context)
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
