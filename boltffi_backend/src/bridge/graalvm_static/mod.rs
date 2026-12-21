//! GraalVM Native Image static C interop bridge.
//!
//! The bridge consumes the shared C ABI contract and produces the thin C
//! forwarding shims needed by the generated Java static variant. The public
//! Java API renderers consume the native-method metadata carried by
//! [`JniBridgeContract`]; only the private native owner and its `@CFunction`
//! calls differ from the JVM backend.

mod support;

use std::path::PathBuf;

use askama::Template as AskamaTemplate;
use boltffi_binding::Native;

use crate::{
    bridge::{
        c::{CBridgeContract, Identifier, TypeFragment},
        jni::{JniBridgeContract, JniHeaderStyle, JvmClassPath},
    },
    core::{
        BridgeCapabilities, BridgeCapability, BridgeContract, Emitted, Error, FileLayout, FilePath,
        GeneratedOutput, Result, bridge, contract::sealed,
    },
};

pub(crate) use support::{plan_scalar_method, shim_body, shim_return_type};

#[derive(AskamaTemplate)]
#[template(path = "bridge/graalvm_static/shims.c", escape = "none")]
struct ShimsTemplate<'shim> {
    header: &'shim str,
    shims: Vec<ShimView>,
}

struct ShimView {
    name: Identifier,
    return_type: TypeFragment,
    parameters: Vec<ParameterView>,
    body: Vec<String>,
}

struct ParameterView {
    ty: TypeFragment,
    name: String,
}

/// A GraalVM static interop bridge layered above the C ABI bridge.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub struct GraalVmStaticBridge {
    class: JvmClassPath,
    path: FilePath,
}

impl GraalVmStaticBridge {
    /// Creates a GraalVM static bridge writing generated shims to `path`.
    pub fn new(
        package: impl Into<String>,
        class: impl Into<String>,
        path: impl Into<PathBuf>,
    ) -> Result<Self> {
        Ok(Self {
            class: JvmClassPath::new(package, class)?,
            path: FilePath::new(path)?,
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
}

/// Contract produced by [`GraalVmStaticBridge`].
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct GraalVmStaticBridgeContract {
    jni: JniBridgeContract,
    capabilities: BridgeCapabilities,
}

impl GraalVmStaticBridgeContract {
    /// Returns the shared native-method metadata contract.
    pub fn jni(&self) -> &JniBridgeContract {
        &self.jni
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
        let source = render_shims(contract.jni())?;
        FileLayout::single(self.path.clone()).assemble([Emitted::primary(source)])
    }
}

impl sealed::BridgeBackend for GraalVmStaticBridge {}

fn render_shims(contract: &JniBridgeContract) -> Result<String> {
    let shims = contract
        .methods()
        .iter()
        .filter_map(|method| plan_scalar_method(method).ok())
        .map(|plan| -> Result<ShimView> {
            let parameters = plan
                .parameters()
                .iter()
                .map(|parameter| ParameterView {
                    ty: TypeFragment::new(parameter.carrier().shim_c_type()),
                    name: parameter.name().to_owned(),
                })
                .collect();
            let body = shim_body(&plan).map_err(|reason| Error::UnsupportedTarget {
                target: "java-graalvm",
                shape: reason,
            })?;
            Ok(ShimView {
                name: plan.shim_name().clone(),
                return_type: shim_return_type(&plan),
                parameters,
                body,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    ShimsTemplate {
        header: contract.c_header().as_str(),
        shims,
    }
    .render()
    .map_err(Error::from)
}
