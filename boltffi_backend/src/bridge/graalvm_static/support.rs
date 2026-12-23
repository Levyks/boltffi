//! Static C interop lowering for the GraalVM Java variant.
//!
//! Every downcall gets one typed C shim. Arguments travel in registers, and the
//! result uses the cheapest channel its shape allows (see [`ShimReturn`]):
//!
//! - a plain value, handle or `void` returns directly;
//! - a bare status returns its code;
//! - everything else fills a thread-local block of result words and returns its
//!   address, so Java neither allocates nor pins memory to receive a result.
//!
//! The result block is written only after the Rust call finishes, so nested
//! callbacks cannot clobber the results of an outer call. Java reads the words
//! before doing anything else. A Java stack block (`StackValue`) is not an
//! option here: Native Image rejects it on virtual threads.

use crate::bridge::{
    c::{self, Type, TypeFragment},
    jni::{JniType, NativeMethod, NativeParameter, NativeParameterKind, NativeReturn},
};

/// Header words of the thread-local result block: outcome plus one packed buffer.
pub(crate) const RESULT_HEADER_WORDS: usize = 8;

/// Largest direct record returned inline after the result header. Larger ones
/// travel through an owned buffer.
pub(crate) const INLINE_RECORD_BYTES: u64 = 1024;

/// Returns the static shim name for a direct stream batch function.
pub(crate) fn stream_batch_shim_name(library: &str, c_name: &str) -> String {
    format!("{}_stream_batch_{}", shim_prefix(library), c_name)
}

/// Renders the C shim for a direct stream batch method.
pub(crate) fn render_c_direct_batch(
    library: &str,
    method: &crate::bridge::jni::DirectStreamBatchMethod,
) -> Result<String, &'static str> {
    let shim = stream_batch_shim_name(library, method.c_function().name());
    let function = method.c_function().name();
    let subscription = method.subscription_type().to_string();
    Ok(format!(
        r#"int64_t {shim}(int64_t subscription, int64_t buffer, int64_t capacity) {{
    return (int64_t){function}(({subscription})subscription, boltffi_span_mut((uint8_t *)(uintptr_t)buffer, (uintptr_t)capacity));
}}"#
    ))
}

/// Largest encoded value copied through a C block instead of a Rust buffer.
pub(crate) const INLINE_BUFFER_BYTES: u64 = 256;

/// Returns the generated C helper preamble shared by all static shims.
pub(crate) fn c_prelude() -> String {
    // Helper definitions shared by downcall and upcall shims.
    let words = RESULT_HEADER_WORDS as u64 + INLINE_RECORD_BYTES / 8;
    format!(
        "#include <stdlib.h>\n#include <string.h>\n\n#if defined(_MSC_VER)\n#define BOLTFFI_GRAALVM_THREAD_LOCAL __declspec(thread)\n#else\n#define BOLTFFI_GRAALVM_THREAD_LOCAL __thread\n#endif\n\n#define BOLTFFI_GRAALVM_INLINE_BYTES {INLINE_BUFFER_BYTES}\nstatic BOLTFFI_GRAALVM_THREAD_LOCAL uint64_t boltffi_graalvm_result[{words}];\n{C_HELPERS}"
    )
}

const C_HELPERS: &str = r#"

static float boltffi_graalvm_f32_bits(uint64_t bits) {
    uint32_t raw = (uint32_t)bits;
    float value;
    memcpy(&value, &raw, sizeof(value));
    return value;
}

static double boltffi_graalvm_f64_bits(uint64_t bits) {
    double value;
    memcpy(&value, &bits, sizeof(value));
    return value;
}

static uint64_t boltffi_graalvm_f32_word(float value) {
    uint32_t bits;
    memcpy(&bits, &value, sizeof(bits));
    return (uint64_t)bits;
}

static uint64_t boltffi_graalvm_f64_word(double value) {
    uint64_t bits;
    memcpy(&bits, &value, sizeof(bits));
    return bits;
}

static void boltffi_graalvm_pack_buf(uint64_t *out, FfiBuf_u8 buf) {
    out[1] = (uint64_t)(uintptr_t)buf.ptr;
    out[2] = (uint64_t)buf.len;
    out[3] = (uint64_t)buf.cap;
    out[4] = (uint64_t)buf.align;
}

/* Small results are copied into the block and freed here, which saves Java a
   second native call. A zero capacity tells Java there is nothing to free.
   Measured slower than the second call on Windows, so it is off there. */
#if defined(_WIN32)
#define BOLTFFI_GRAALVM_COPIED_RESULT_BYTES 0
#else
#define BOLTFFI_GRAALVM_COPIED_RESULT_BYTES BOLTFFI_GRAALVM_INLINE_BYTES
#endif
static void boltffi_graalvm_lend_buf(uint64_t *out, FfiBuf_u8 buf) {
    if (buf.len == 0 || buf.len > BOLTFFI_GRAALVM_COPIED_RESULT_BYTES) {
        boltffi_graalvm_pack_buf(out, buf);
        return;
    }
    memcpy(out + 8, buf.ptr, buf.len);
    out[1] = (uint64_t)(uintptr_t)(out + 8);
    out[2] = (uint64_t)buf.len;
    out[3] = 0;
    out[4] = 1;
    boltffi_free_buf(buf);
}

static void boltffi_graalvm_pack_record(uint64_t *out, const void *record, size_t size) {
    if (size <= sizeof(boltffi_graalvm_result) - 8 * sizeof(uint64_t)) {
        memcpy(out + 8, record, size);
    } else {
        boltffi_graalvm_pack_buf(out, boltffi_buf_from_bytes((const uint8_t *)record, size));
    }
}

static void boltffi_graalvm_discard_buf(FfiBuf_u8 buf) {
    if (buf.ptr != NULL) boltffi_free_buf(buf);
}
"#;

pub(crate) fn sanitize_library(library: &str) -> String {
    let mut result = String::with_capacity(library.len());
    for character in library.chars() {
        if character.is_ascii_alphanumeric() || character == '_' {
            result.push(character);
        } else {
            result.push('_');
        }
    }
    result
}

pub(crate) fn shim_prefix(library: &str) -> String {
    format!("boltffi_graalvm_{}", sanitize_library(library))
}

/// Returns the C symbol of the static shim for one C bridge function.
pub(crate) fn shim_name(library: &str, c_name: &str) -> String {
    format!("{}_shim_{}", shim_prefix(library), c_name)
}

/// Returns the C symbol of the static free-buffer helper.
pub(crate) fn free_buf_shim_name(library: &str) -> String {
    format!("{}_free_buf", shim_prefix(library))
}

/// How a downcall shim hands its result back to Java.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ShimReturn {
    /// Nothing can fail and nothing is returned.
    Void,
    /// The value itself, in a register.
    Value(JniType),
    /// A status code in a register, zero on success.
    Code,
    /// The address of the thread-local result block. Word 0 is the outcome.
    Words,
}

impl ShimReturn {
    /// Selects the channel for `returns`. `checked` says the call can also
    /// fail through a status separate from its declared result.
    pub(crate) fn select(returns: &NativeReturn, checked: bool) -> Self {
        match returns {
            NativeReturn::Void | NativeReturn::Deferred(_) if checked => Self::Code,
            NativeReturn::Void | NativeReturn::Deferred(_) => Self::Void,
            NativeReturn::Status => Self::Code,
            NativeReturn::Value(scalar) if !checked => Self::Value(scalar.jni_type()),
            NativeReturn::Callback(_) if !checked => Self::Value(JniType::Long),
            _ => Self::Words,
        }
    }

    /// Selects the channel for one native method.
    pub(crate) fn for_method(method: &NativeMethod) -> Self {
        Self::select(method.returns(), method.checks_completion_status())
    }

    fn c_type(self) -> &'static str {
        match self {
            Self::Void => "void",
            Self::Value(jni) => c_carrier(jni),
            Self::Code => "int32_t",
            Self::Words => "uint64_t *",
        }
    }
}

/// Returns the C register type carrying one Java primitive. Narrow integers
/// widen to 32 bits because C ABIs disagree on who extends the upper bits.
pub(crate) fn c_carrier(jni: JniType) -> &'static str {
    match jni {
        JniType::Boolean | JniType::Byte | JniType::Short | JniType::Int => "int32_t",
        JniType::Long => "int64_t",
        JniType::Float => "float",
        JniType::Double => "double",
    }
}

/// Validates that a native method is inside the static bridge subset.
pub(crate) fn validate_method(method: &NativeMethod) -> Result<(), &'static str> {
    for parameter in method.parameters() {
        match parameter.kind() {
            NativeParameterKind::Scalar(_)
            | NativeParameterKind::Option(_)
            | NativeParameterKind::Bytes(_)
            | NativeParameterKind::DirectVector(_)
            | NativeParameterKind::Record(_)
            | NativeParameterKind::Callback(_)
            | NativeParameterKind::Closure(_)
            | NativeParameterKind::Continuation(_) => {}
        }
    }
    validate_return(method.returns())
}

fn validate_return(returns: &NativeReturn) -> Result<(), &'static str> {
    match returns {
        NativeReturn::Void
        | NativeReturn::Status
        | NativeReturn::StatusWriteback(_)
        | NativeReturn::Bytes
        | NativeReturn::Record(_)
        | NativeReturn::Option(_) => Ok(()),
        NativeReturn::Value(_) => Ok(()),
        NativeReturn::Fallible(fallible) => validate_return(fallible.success()),
        NativeReturn::Callback(_) => Ok(()),
        NativeReturn::Closure(_) => Err("closure returns are not supported yet"),
        NativeReturn::Deferred(_) => Err("deferred callback returns are not supported yet"),
    }
}

fn c_declaration(ty: &Type, name: &str) -> Result<String, &'static str> {
    TypeFragment::declaration(ty, name)
        .map(|statement| statement.to_string())
        .map_err(|_| "unsupported C ABI type")
}

fn scalar_local_type(ty: &Type) -> Result<(&'static str, &'static str, bool), &'static str> {
    // (C type spelling for local, decoder kind, needs bit helper)
    match ty {
        Type::Bool => Ok(("bool", "bool", false)),
        Type::Int8 => Ok(("int8_t", "int", false)),
        Type::Uint8 => Ok(("uint8_t", "int", false)),
        Type::Int16 => Ok(("int16_t", "int", false)),
        Type::Uint16 => Ok(("uint16_t", "int", false)),
        Type::Int32 => Ok(("int32_t", "int", false)),
        Type::Uint32 => Ok(("uint32_t", "int", false)),
        Type::Int64 => Ok(("int64_t", "int", false)),
        Type::Uint64 => Ok(("uint64_t", "int", false)),
        Type::SignedPointerWidth => Ok(("intptr_t", "int", false)),
        Type::PointerWidth => Ok(("uintptr_t", "int", false)),
        Type::Float32 => Ok(("float", "f32", false)),
        Type::Float64 => Ok(("double", "f64", false)),
        Type::StreamPollResult => Ok(("int8_t", "int", false)),
        Type::WaitResult => Ok(("int32_t", "int", false)),
        Type::CStyleEnum { repr, .. } => scalar_local_type(repr),
        Type::FutureHandle
        | Type::ConstPointer(_)
        | Type::MutPointer(_)
        | Type::FunctionPointer { .. } => Ok(("uintptr_t", "pointer", false)),
        _ => Err("unsupported scalar C ABI type"),
    }
}

pub(crate) fn encode_scalar(expr: &str, jni: JniType) -> String {
    match jni {
        JniType::Boolean => format!("(({expr}) ? 1 : 0)"),
        JniType::Float => format!("boltffi_graalvm_f32_word((float)({expr}))"),
        JniType::Double => format!("boltffi_graalvm_f64_word((double)({expr}))"),
        JniType::Byte | JniType::Short | JniType::Int | JniType::Long => {
            format!("(uint64_t)(uintptr_t)({expr})")
        }
    }
}

pub(crate) fn render_c_shim(library: &str, method: &NativeMethod) -> Result<String, &'static str> {
    validate_method(method)?;
    let shim = shim_name(library, method.c_function().name());
    let prefix = shim_prefix(library);
    let c_function = method.c_function();
    let non_status = c_function
        .params()
        .iter()
        .filter(|parameter| !matches!(parameter.kind(), c::ParameterKind::StatusOut))
        .count();
    if non_status != method.parameters().len() {
        return Err("native parameter and C ABI parameter counts differ");
    }
    let has_status_out = c_function
        .params()
        .iter()
        .any(|parameter| matches!(parameter.kind(), c::ParameterKind::StatusOut));
    let value_declaration = c_declaration(c_function.returns(), "__boltffi_result")?;
    let c_name = c_function.name().to_owned();
    render_shim_core(
        &shim,
        &prefix,
        Vec::new(),
        method.parameters(),
        method.returns(),
        method.checks_completion_status(),
        has_status_out,
        &[],
        Some(&value_declaration),
        |decoded| {
            let args = if has_status_out {
                build_status_args(c_function, decoded)
            } else {
                decoded.to_vec()
            };
            format!("{c_name}({})", args.join(", "))
        },
    )
}

/// Result code used when a callback handle token refers to no live vtable.
pub(crate) const ERROR_INVALID_CALLBACK: u64 = 0x1002;

/// Returns the shim name for a Rust-owned callback handle method.
pub(crate) fn callback_handle_method_shim_name(library: &str, method: &str) -> String {
    format!("{}_callback_handle_{}", shim_prefix(library), method)
}

pub(crate) fn render_c_callback_handle_shim(
    library: &str,
    method: &crate::bridge::jni::CallbackHandleMethod,
) -> Result<String, &'static str> {
    if matches!(method.returns(), NativeReturn::Closure(_)) {
        return Err("closure returns from callback handle methods are not supported yet");
    }
    let prefix = shim_prefix(library);
    let shim = callback_handle_method_shim_name(library, method.method().as_str());
    let vtable_type = method.vtable_type().as_str();
    let slot = method.slot().as_str();
    let channel = ShimReturn::select(method.returns(), true);
    let rejected = match channel {
        ShimReturn::Code => format!("return (int32_t){ERROR_INVALID_CALLBACK};"),
        _ => format!(
            "boltffi_graalvm_result[0] = UINT64_C({ERROR_INVALID_CALLBACK}); return boltffi_graalvm_result;"
        ),
    };
    let prelude = vec![
        format!(
            "    BoltFFICallbackHandle *__boltffi_callback = {prefix}_callback_handle_ref((uint64_t)__boltffi_handle);"
        ),
        format!(
            "    const {vtable_type} *__boltffi_vtable = __boltffi_callback == NULL ? NULL : (const {vtable_type} *)__boltffi_callback->vtable;"
        ),
        format!(
            "    if (__boltffi_callback == NULL || __boltffi_callback->handle == 0 || __boltffi_vtable == NULL || __boltffi_vtable->{slot} == NULL) {{ {rejected} }}"
        ),
    ];
    let completion = method.completion().cloned();
    let mut leading = vec!["int64_t __boltffi_handle".to_owned()];
    if completion.is_some() {
        leading.push("int64_t __boltffi_completion".to_owned());
    }
    render_shim_core(
        &shim,
        &prefix,
        leading,
        method.parameters(),
        method.returns(),
        true,
        false,
        &prelude,
        None,
        |decoded| {
            let mut arguments = Vec::with_capacity(decoded.len() + 3);
            arguments.push("__boltffi_callback->handle".to_owned());
            arguments.extend(decoded.iter().cloned());
            if let Some(completion) = &completion {
                arguments.push(completion.function().as_str().to_owned());
                arguments.push("(void *)(uintptr_t)__boltffi_completion".to_owned());
            }
            format!("__boltffi_vtable->{slot}({})", arguments.join(", "))
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn render_shim_core(
    shim: &str,
    prefix: &str,
    mut signature: Vec<String>,
    parameters: &[NativeParameter],
    returns: &NativeReturn,
    checked: bool,
    has_status_out: bool,
    prelude: &[String],
    value_declaration: Option<&str>,
    call_builder: impl FnOnce(&[String]) -> String,
) -> Result<String, &'static str> {
    let channel = ShimReturn::select(returns, checked);
    let mut lines = Vec::new();
    if has_status_out {
        lines.push("    FfiStatus __boltffi_status = {0};".to_owned());
    }
    lines.extend(prelude.iter().cloned());

    let mut args = Vec::new();
    let mut record_writebacks = Vec::new();
    for (index, parameter) in parameters.iter().enumerate() {
        let first = format!("__boltffi_a{index}");
        let second = format!("__boltffi_b{index}");
        match parameter.kind() {
            NativeParameterKind::Scalar(scalar) => {
                let (local_type, decode_kind, _) = scalar_local_type(scalar.c_type())?;
                let name = scalar.name().to_string();
                signature.push(format!("{} {first}", c_carrier(scalar.ty())));
                let expression = match decode_kind {
                    "bool" => format!("(bool)({first} != 0)"),
                    _ => format!("({local_type}){first}"),
                };
                lines.push(format!("    {local_type} {name} = {expression};"));
                extend_c_arguments(&mut args, parameter)?;
            }
            NativeParameterKind::Option(option) => {
                let local = format!("__boltffi_option_{}", option.name());
                let value = option.value();
                signature.push(format!("int32_t {first}"));
                signature.push(format!("{} {second}", c_carrier(value.element())));
                let expression = match value.element() {
                    JniType::Boolean => format!("(bool)({second} != 0)"),
                    _ => format!("({}){second}", value.value_type()),
                };
                lines.push(format!("    {} {local} = {{0}};", value.c_type()));
                lines.push(format!("    if ({first} != 0) {{"));
                lines.push(format!("        {local}.is_some = true;"));
                lines.push(format!("        {local}.value = {expression};"));
                lines.push("    }".to_owned());
                args.push(local);
            }
            NativeParameterKind::Bytes(bytes) => {
                let pointer = bytes.pointer().to_string();
                let length = bytes.length().to_string();
                signature.push(format!("int64_t {first}"));
                signature.push(format!("int64_t {second}"));
                lines.push(format!(
                    "    const uint8_t *{pointer} = (const uint8_t *)(uintptr_t){first};"
                ));
                lines.push(format!("    uintptr_t {length} = (uintptr_t){second};"));
                if let Some(writeback) = bytes.writeback() {
                    let local = writeback.local().to_string();
                    lines.push(format!("    FfiWriteback {local} = {{0}};"));
                    lines.push(format!(
                        "    {local}.input = boltffi_span({pointer}, {length});"
                    ));
                }
                extend_c_arguments(&mut args, parameter)?;
            }
            NativeParameterKind::DirectVector(vector) => {
                let pointer = vector.pointer().to_string();
                let length = vector.length().to_string();
                let pointer_type = vector.pointer_type().to_string();
                signature.push(format!("int64_t {first}"));
                signature.push(format!("int64_t {second}"));
                lines.push(format!(
                    "    {pointer_type} {pointer} = ({pointer_type})(uintptr_t){first};"
                ));
                lines.push(format!("    uintptr_t {length} = (uintptr_t){second};"));
                extend_c_arguments(&mut args, parameter)?;
            }
            NativeParameterKind::Record(record) => {
                let c_type = record.c_type().to_string();
                let local = record.local().to_string();
                signature.push(format!("int64_t {first}"));
                lines.push(format!("    {c_type} {local};"));
                lines.push(format!(
                    "    memcpy(&{local}, (const void *)(uintptr_t){first}, sizeof({local}));"
                ));
                if record.mutated() {
                    record_writebacks.push(format!(
                        "    memcpy((void *)(uintptr_t){first}, &{local}, sizeof({local}));"
                    ));
                }
                args.push(record.c_argument().to_string());
            }
            NativeParameterKind::Callback(callback) => {
                signature.push(format!("int64_t {first}"));
                args.push(format!(
                    "{prefix}_callback_parameter((uint64_t){first}, {})",
                    callback.create_handle().as_str()
                ));
            }
            NativeParameterKind::Closure(closure) => {
                signature.push(format!("int64_t {first}"));
                lines.push(format!(
                    "    uint64_t {} = (uint64_t){first};",
                    closure.name()
                ));
                extend_c_arguments(&mut args, parameter)?;
            }
            NativeParameterKind::Continuation(continuation) => {
                signature.push(format!("int64_t {first}"));
                lines.push(format!(
                    "    uint64_t {} = (uint64_t){first};",
                    continuation.name()
                ));
                extend_c_arguments(&mut args, parameter)?;
            }
        }
    }

    let call = call_builder(&args);
    let checks_status = checked && has_status_out;
    let status = if checks_status {
        "(uint32_t)__boltffi_status.code"
    } else {
        "0"
    };
    match returns {
        NativeReturn::Void | NativeReturn::Deferred(_) => {
            lines.push(format!("    {call};"));
        }
        NativeReturn::Status | NativeReturn::StatusWriteback(_) => {
            lines.push(format!("    FfiStatus __boltffi_result = {call};"));
        }
        NativeReturn::Fallible(fallible) => {
            lines.push(format!(
                "    {} __boltffi_fallible = {call};",
                fallible.c_type()
            ));
        }
        NativeReturn::Closure(_) => return Err("closure returns are not supported yet"),
        _ => match value_declaration {
            Some(declaration) => lines.push(format!("    {declaration} = {call};")),
            None => {
                let result_type = returns
                    .c_result_type()
                    .map_err(|_| "unsupported C result type")?;
                lines.push(format!("    {result_type} __boltffi_result = {call};"));
            }
        },
    }
    lines.extend(record_writebacks);
    match channel {
        ShimReturn::Void => {}
        ShimReturn::Value(jni) => lines.push(match (returns, jni) {
            (NativeReturn::Callback(_), _) => {
                format!("    return (int64_t){prefix}_callback_handle_new_owned(__boltffi_result);")
            }
            (_, JniType::Boolean) => "    return __boltffi_result ? 1 : 0;".to_owned(),
            (_, JniType::Long) => {
                "    return (int64_t)(uint64_t)(uintptr_t)__boltffi_result;".to_owned()
            }
            _ => format!("    return ({})__boltffi_result;", c_carrier(jni)),
        }),
        ShimReturn::Code => lines.push(match returns {
            NativeReturn::Status => "    return (int32_t)__boltffi_result.code;".to_owned(),
            _ => format!("    return (int32_t){status};"),
        }),
        ShimReturn::Words => {
            lines.push("    uint64_t *out = boltffi_graalvm_result;".to_owned());
            match returns {
                NativeReturn::Fallible(fallible) => {
                    lines.push("    out[0] = (uint64_t)__boltffi_fallible.outcome;".to_owned());
                    lines.push("    if (__boltffi_fallible.outcome == 0) {".to_owned());
                    lines.extend(
                        lines_for_success(
                            prefix,
                            fallible.success(),
                            "__boltffi_fallible.success",
                        )?
                        .into_iter()
                        .map(|line| format!("    {line}")),
                    );
                    lines.push("    } else if (__boltffi_fallible.outcome == 1) {".to_owned());
                    lines.push(
                        "        boltffi_graalvm_pack_buf(out, __boltffi_fallible.error);"
                            .to_owned(),
                    );
                    lines.push("    }".to_owned());
                }
                NativeReturn::StatusWriteback(writeback) => {
                    let output = writeback.output();
                    lines.push("    out[0] = (uint32_t)__boltffi_result.code;".to_owned());
                    lines.push(format!(
                        "    if (__boltffi_result.code != 0) {{ boltffi_graalvm_discard_buf({output}); return out; }}"
                    ));
                    lines.push(format!("    boltffi_graalvm_lend_buf(out, {output});"));
                }
                _ => {
                    lines.push(format!("    out[0] = {status};"));
                    if checks_status {
                        let discard = match returns {
                            NativeReturn::Bytes => {
                                "boltffi_graalvm_discard_buf(__boltffi_result); "
                            }
                            _ => "",
                        };
                        lines.push(format!("    if (out[0] != 0) {{ {discard}return out; }}"));
                    }
                    lines.extend(lines_for_success(prefix, returns, "__boltffi_result")?);
                }
            }
            lines.push("    return out;".to_owned());
        }
    }

    let signature = if signature.is_empty() {
        "void".to_owned()
    } else {
        signature.join(", ")
    };
    Ok(format!(
        "{} {shim}({signature}) {{\n{}\n}}",
        channel.c_type(),
        lines.join("\n")
    ))
}

fn extend_c_arguments(
    args: &mut Vec<String>,
    parameter: &NativeParameter,
) -> Result<(), &'static str> {
    let arguments = parameter
        .c_arguments()
        .map_err(|_| "parameter cannot be lowered to the C ABI")?;
    args.extend(arguments.into_iter().map(|value| value.to_string()));
    Ok(())
}

/// Writes a successful `value` into the result words after the outcome.
fn lines_for_success(
    prefix: &str,
    success: &NativeReturn,
    value: &str,
) -> Result<Vec<String>, &'static str> {
    Ok(match success {
        NativeReturn::Void => Vec::new(),
        NativeReturn::Value(scalar) => vec![format!(
            "    out[1] = {};",
            encode_scalar(value, scalar.jni_type())
        )],
        NativeReturn::Option(option) => vec![
            format!("    out[1] = {value}.is_some ? 1 : 0;"),
            format!(
                "    if ({value}.is_some) out[2] = {};",
                encode_scalar(&format!("{value}.value"), option.element())
            ),
        ],
        NativeReturn::Bytes => vec![format!("    boltffi_graalvm_lend_buf(out, {value});")],
        NativeReturn::Record(_) => vec![format!(
            "    boltffi_graalvm_pack_record(out, &{value}, sizeof({value}));"
        )],
        NativeReturn::Callback(_) => vec![format!(
            "    out[1] = {prefix}_callback_handle_new_owned({value});"
        )],
        NativeReturn::StatusWriteback(_) => {
            return Err("fallible writeback returns are not supported");
        }
        NativeReturn::Fallible(_) => return Err("nested fallible returns are not supported"),
        NativeReturn::Status => return Err("fallible status returns are not supported"),
        NativeReturn::Closure(_) => return Err("closure returns are not supported yet"),
        NativeReturn::Deferred(_) => return Err("deferred callback returns are not supported yet"),
    })
}

fn build_status_args(c_function: &c::Function, existing: &[String]) -> Vec<String> {
    // The shim currently expects StatusOut in its declared position; rebuild the
    // list by walking the C parameters and threading the existing non-status
    // arguments in order.
    let mut result = Vec::new();
    let mut existing = existing.iter();
    for parameter in c_function.params() {
        if matches!(parameter.kind(), c::ParameterKind::StatusOut) {
            result.push("&__boltffi_status".to_owned());
        } else if let Some(argument) = existing.next() {
            result.push(argument.clone());
        }
    }
    result
}
