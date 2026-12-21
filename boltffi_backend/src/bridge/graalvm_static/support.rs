//! Static C interop planning for the GraalVM Java variant.

use crate::bridge::{
    c::{self, Identifier, Type, TypeFragment},
    jni::{JniType, NativeMethod, NativeParameterKind, NativeReturn},
};

/// Java and C types for one scalar parameter or return value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ScalarCarrier {
    Boolean,
    Byte,
    Short,
    Int,
    Long,
    Float,
    Double,
}

impl ScalarCarrier {
    pub(crate) const fn from_jni(ty: JniType) -> Self {
        match ty {
            JniType::Boolean => Self::Boolean,
            JniType::Byte => Self::Byte,
            JniType::Short => Self::Short,
            JniType::Int => Self::Int,
            JniType::Long => Self::Long,
            JniType::Float => Self::Float,
            JniType::Double => Self::Double,
        }
    }

    pub(crate) const fn shim_c_type(self) -> &'static str {
        match self {
            Self::Boolean | Self::Byte => "int8_t",
            Self::Short => "int16_t",
            Self::Int => "int32_t",
            Self::Long => "int64_t",
            Self::Float => "float",
            Self::Double => "double",
        }
    }
}

/// One scalar parameter of a static shim.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ScalarParameter {
    name: String,
    carrier: ScalarCarrier,
    c_type: Type,
}

impl ScalarParameter {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn carrier(&self) -> ScalarCarrier {
        self.carrier
    }

    pub(crate) fn c_type(&self) -> &Type {
        &self.c_type
    }
}

/// A scalar-only native method that can be lowered to a thin static shim.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ScalarMethodPlan {
    c_name: String,
    shim_name: Identifier,
    parameters: Vec<ScalarParameter>,
    returns: Option<ScalarCarrier>,
    c_return: Type,
}

impl ScalarMethodPlan {
    pub(crate) fn c_name(&self) -> &str {
        &self.c_name
    }

    pub(crate) fn shim_name(&self) -> &Identifier {
        &self.shim_name
    }

    pub(crate) fn parameters(&self) -> &[ScalarParameter] {
        &self.parameters
    }

    pub(crate) fn returns(&self) -> Option<ScalarCarrier> {
        self.returns
    }

    pub(crate) fn c_return(&self) -> &Type {
        &self.c_return
    }
}

/// Builds the shared shim symbol name for a C bridge symbol.
pub(crate) fn shim_name(c_name: &str) -> String {
    format!("boltffi_graalvm_{c_name}")
}

/// Returns `true` when a C ABI type is a Phase 1 scalar primitive.
pub(crate) fn supported_c_type(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Bool
            | Type::Int8
            | Type::Uint8
            | Type::Int16
            | Type::Uint16
            | Type::Int32
            | Type::Uint32
            | Type::Int64
            | Type::Uint64
            | Type::SignedPointerWidth
            | Type::PointerWidth
            | Type::Float32
            | Type::Float64
    )
}

/// Returns the C spelling for a supported scalar C ABI type.
pub(crate) fn c_type_spelling(ty: &Type) -> Option<&'static str> {
    match ty {
        Type::Void => Some("void"),
        Type::Bool => Some("bool"),
        Type::Int8 => Some("int8_t"),
        Type::Uint8 => Some("uint8_t"),
        Type::Int16 => Some("int16_t"),
        Type::Uint16 => Some("uint16_t"),
        Type::Int32 => Some("int32_t"),
        Type::Uint32 => Some("uint32_t"),
        Type::Int64 => Some("int64_t"),
        Type::Uint64 => Some("uint64_t"),
        Type::SignedPointerWidth => Some("intptr_t"),
        Type::PointerWidth => Some("uintptr_t"),
        Type::Float32 => Some("float"),
        Type::Float64 => Some("double"),
        _ => None,
    }
}

/// Plans a scalar-only shim for one JNI native method, or returns a reason why
/// the method is outside the Phase 1 static subset.
pub(crate) fn plan_scalar_method(method: &NativeMethod) -> Result<ScalarMethodPlan, &'static str> {
    let c_function = method.c_function();
    if method.parameters().len() != c_function.params().len() {
        return Err("native parameter and C ABI parameter counts differ");
    }
    let mut parameters = Vec::with_capacity(method.parameters().len());
    for (parameter, c_parameter) in method.parameters().iter().zip(c_function.params()) {
        let NativeParameterKind::Scalar(scalar) = parameter.kind() else {
            return Err("non-scalar parameters are not supported yet");
        };
        let c::ParameterKind::Scalar(c_type) = c_parameter.kind() else {
            return Err("non-scalar C ABI parameters are not supported yet");
        };
        if !supported_c_type(c_type) {
            return Err("unsupported C ABI parameter type for static interop");
        }
        parameters.push(ScalarParameter {
            name: parameter.name().as_str().to_owned(),
            carrier: ScalarCarrier::from_jni(scalar.ty()),
            c_type: c_type.clone(),
        });
    }
    let (returns, c_return) = match method.returns() {
        NativeReturn::Void => (None, Type::Void),
        NativeReturn::Value(scalar) => {
            if !supported_c_type(c_function.returns()) {
                return Err("unsupported C ABI return type for static interop");
            }
            (
                Some(ScalarCarrier::from_jni(scalar.jni_type())),
                c_function.returns().clone(),
            )
        }
        NativeReturn::Status => return Err("status-returning functions are not supported yet"),
        _ => return Err("only scalar returns are supported yet"),
    };
    let shim = Identifier::parse(shim_name(c_function.name()))
        .map_err(|_| "generated shim name is not a valid C identifier")?;
    Ok(ScalarMethodPlan {
        c_name: c_function.name().to_owned(),
        shim_name: shim,
        parameters,
        returns,
        c_return,
    })
}

/// Renders the C-level return type of a shim.
pub(crate) fn shim_return_type(plan: &ScalarMethodPlan) -> TypeFragment {
    match plan.returns() {
        None => TypeFragment::new("void"),
        Some(carrier) => TypeFragment::new(carrier.shim_c_type()),
    }
}

/// Renders the C statement(s) that forward one shim call to the Rust C ABI.
pub(crate) fn shim_body(plan: &ScalarMethodPlan) -> Result<Vec<String>, &'static str> {
    let arguments = plan
        .parameters()
        .iter()
        .map(|parameter| {
            let actual = c_type_spelling(parameter.c_type())
                .ok_or("unsupported C ABI parameter type for static interop")?;
            Ok(format!("({actual}){}", parameter.name()))
        })
        .collect::<Result<Vec<_>, &'static str>>()?;
    let call = format!("{}({})", plan.c_name(), arguments.join(", "));
    let _actual_return = c_type_spelling(plan.c_return())
        .ok_or("unsupported C ABI return type for static interop")?;
    let body = match plan.returns() {
        None if matches!(plan.c_return(), Type::Void) => format!("{call};"),
        None => return Err("non-void C return for a void native method"),
        Some(carrier) => match carrier {
            ScalarCarrier::Boolean => {
                format!("return ({})({call} ? 1 : 0);", carrier.shim_c_type())
            }
            _ => format!("return ({}){call};", carrier.shim_c_type()),
        },
    };
    Ok(vec![body])
}
