//! Static C interop lowering for the GraalVM Java variant.
//!
//! Downcalls use a uniform two-pointer ABI (`args`, `out`) between the generated
//! Java wrapper and the generated C shim. Java passes machine words through a
//! pinned `long[]`; the C shim unpacks typed values, calls the exported C ABI,
//! and writes a fixed result block back.

use crate::bridge::{
    c::{self, Type, TypeFragment},
    jni::{JniType, NativeMethod, NativeParameter, NativeParameterKind, NativeReturn},
};

/// Number of 64-bit words in the result block written by every shim.
pub(crate) const OUT_WORDS: usize = 8;

/// Result code used when a shim rejects a direct-buffer record capacity.
pub(crate) const ERROR_CAPACITY: u64 = 0x1001;

/// Result code used when a direct stream batch returns more items than requested.
pub(crate) const ERROR_STREAM_OVERFLOW: u64 = 0x1003;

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
        r#"void {shim}(const uint8_t *args_ptr, uint8_t *out_ptr) {{
    const uint64_t *args = (const uint64_t *)args_ptr;
    uint64_t *out = (uint64_t *)out_ptr;
    for (int boltffi_i = 0; boltffi_i < {OUT_WORDS}; ++boltffi_i) out[boltffi_i] = 0;
    uintptr_t __boltffi_capacity = (uintptr_t)args[1];
    uintptr_t __boltffi_count = (uintptr_t){function}(({subscription})args[0], boltffi_span_mut((uint8_t *)(uintptr_t)args[2], __boltffi_capacity));
    out[1] = (uint64_t)__boltffi_count;
    if (__boltffi_count > __boltffi_capacity) {{
        out[0] = UINT64_C({ERROR_STREAM_OVERFLOW});
    }}
}}"#
    ))
}

/// Returns the generated C helper preamble shared by all static shims.
pub(crate) fn c_prelude() -> &'static str {
    // Helper definitions shared by downcall and upcall shims.
    r#"#include <stdlib.h>
#include <string.h>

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
"#
}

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

/// Returns how many argument words a parameter consumes.
pub(crate) fn parameter_words(parameter: &NativeParameter) -> usize {
    match parameter.kind() {
        NativeParameterKind::Scalar(_)
        | NativeParameterKind::Callback(_)
        | NativeParameterKind::Closure(_)
        | NativeParameterKind::Continuation(_) => 1,
        NativeParameterKind::Option(_)
        | NativeParameterKind::Bytes(_)
        | NativeParameterKind::DirectVector(_)
        | NativeParameterKind::Record(_) => 2,
    }
}

/// Returns the number of argument words a native method needs.
pub(crate) fn method_args_words(method: &NativeMethod) -> usize {
    method
        .parameters()
        .iter()
        .map(parameter_words)
        .sum::<usize>()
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

fn decode_scalar_word_to_local(word: &str, jni: JniType, local_type: &str) -> String {
    match jni {
        JniType::Boolean => format!("(bool)(({word}) != 0)"),
        JniType::Float => format!("({local_type})boltffi_graalvm_f32_bits((uint32_t)({word}))"),
        JniType::Double => format!("({local_type})boltffi_graalvm_f64_bits({word})"),
        JniType::Byte | JniType::Short | JniType::Int | JniType::Long => {
            format!("({local_type})({word})")
        }
    }
}

fn decode_scalar_word_for_type(word: &str, value_type: &str, jni: JniType) -> String {
    let local = match jni {
        JniType::Boolean => "bool".to_owned(),
        JniType::Byte => "int8_t".to_owned(),
        JniType::Short => "int16_t".to_owned(),
        JniType::Int => "int32_t".to_owned(),
        JniType::Long => "int64_t".to_owned(),
        JniType::Float => "float".to_owned(),
        JniType::Double => "double".to_owned(),
    };
    let decoded = decode_scalar_word_to_local(word, jni, &local);
    format!("({value_type})({decoded})")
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
        method.parameters(),
        0,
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
    let prelude = vec![
        format!(
            "    BoltFFICallbackHandle *__boltffi_callback = {prefix}_callback_handle_ref(args[0]);"
        ),
        format!(
            "    const {vtable_type} *__boltffi_vtable = __boltffi_callback == NULL ? NULL : (const {vtable_type} *)__boltffi_callback->vtable;"
        ),
        format!(
            "    if (__boltffi_callback == NULL || __boltffi_callback->handle == 0 || __boltffi_vtable == NULL || __boltffi_vtable->{slot} == NULL) {{ out[0] = UINT64_C({ERROR_INVALID_CALLBACK}); return; }}"
        ),
    ];
    let completion_word = 1 + method
        .parameters()
        .iter()
        .map(parameter_words)
        .sum::<usize>();
    let completion = method.completion().cloned();
    render_shim_core(
        &shim,
        &prefix,
        method.parameters(),
        1,
        method.returns(),
        false,
        false,
        &prelude,
        None,
        |decoded| {
            let mut arguments = Vec::with_capacity(decoded.len() + 3);
            arguments.push("__boltffi_callback->handle".to_owned());
            arguments.extend(decoded.iter().cloned());
            if let Some(completion) = &completion {
                arguments.push(completion.function().as_str().to_owned());
                arguments.push(format!("(void *)(uintptr_t)args[{completion_word}]"));
            }
            format!("__boltffi_vtable->{slot}({})", arguments.join(", "))
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn render_shim_core(
    shim: &str,
    prefix: &str,
    parameters: &[NativeParameter],
    start_word: usize,
    returns: &NativeReturn,
    checks_completion_status: bool,
    has_status_out: bool,
    prelude: &[String],
    value_declaration: Option<&str>,
    call_builder: impl FnOnce(&[String]) -> String,
) -> Result<String, &'static str> {
    let mut lines = Vec::new();
    lines.push(format!(
        "void {shim}(const uint8_t *args_ptr, uint8_t *out_ptr) {{"
    ));
    lines.push("    const uint64_t *args = (const uint64_t *)args_ptr;".to_owned());
    lines.push("    uint64_t *out = (uint64_t *)out_ptr;".to_owned());
    lines.push(format!(
        "    for (int boltffi_i = 0; boltffi_i < {OUT_WORDS}; ++boltffi_i) out[boltffi_i] = 0;"
    ));
    lines.push("    (void)args;".to_owned());
    if has_status_out {
        lines.push("    FfiStatus __boltffi_status = {0};".to_owned());
    }
    lines.extend(prelude.iter().cloned());

    let mut args = Vec::new();
    let mut record_writebacks = Vec::new();
    let mut word = start_word;
    for parameter in parameters {
        let argument_word = word;
        match parameter.kind() {
            NativeParameterKind::Scalar(scalar) => {
                let c_type = scalar.c_type();
                let (local_type, decode_kind, _) = scalar_local_type(c_type)?;
                let name = scalar.name().to_string();
                let raw = format!("args[{argument_word}]");
                let expression = match decode_kind {
                    "bool" => format!("(bool)(({raw}) != 0)"),
                    "f32" => format!("boltffi_graalvm_f32_bits((uint32_t)({raw}))"),
                    "f64" => format!("boltffi_graalvm_f64_bits({raw})"),
                    "pointer" => format!("(uintptr_t)({raw})"),
                    _ => format!("({local_type})({raw})"),
                };
                lines.push(format!("    {local_type} {name} = {expression};"));
                let c_arguments = parameter
                    .c_arguments()
                    .map_err(|_| "scalar parameter cannot be lowered to the C ABI")?;
                args.extend(c_arguments.into_iter().map(|value| value.to_string()));
            }
            NativeParameterKind::Option(option) => {
                let name = option.name().to_string();
                let local = format!("__boltffi_option_{name}");
                let value = option.value();
                let value_type = value.value_type().to_string();
                let element = value.element();
                lines.push(format!("    {} {local} = {{0}};", value.c_type()));
                lines.push(format!("    if (args[{argument_word}] != 0) {{"));
                lines.push(format!("        {local}.is_some = true;"));
                let word = format!("args[{}]", argument_word + 1);
                lines.push(format!(
                    "        {local}.value = {};",
                    decode_scalar_word_for_type(&word, &value_type, element)
                ));
                lines.push("    }".to_owned());
                args.push(local);
            }
            NativeParameterKind::Bytes(bytes) => {
                let pointer = bytes.pointer().to_string();
                let length = bytes.length().to_string();
                lines.push(format!(
                    "    const uint8_t *{pointer} = (const uint8_t *)(uintptr_t)args[{argument_word}];"
                ));
                lines.push(format!(
                    "    uintptr_t {length} = (uintptr_t)args[{}];",
                    argument_word + 1
                ));
                if let Some(writeback) = bytes.writeback() {
                    let local = writeback.local().to_string();
                    lines.push(format!("    FfiWriteback {local} = {{0}};"));
                    lines.push(format!(
                        "    {local}.input = boltffi_span({pointer}, {length});"
                    ));
                }
                let c_arguments = parameter
                    .c_arguments()
                    .map_err(|_| "byte parameter cannot be lowered to the C ABI")?;
                args.extend(c_arguments.into_iter().map(|value| value.to_string()));
            }
            NativeParameterKind::DirectVector(vector) => {
                let pointer = vector.pointer().to_string();
                let length = vector.length().to_string();
                let pointer_type = vector.pointer_type().to_string();
                lines.push(format!(
                    "    {pointer_type} {pointer} = ({pointer_type})(uintptr_t)args[{argument_word}];"
                ));
                lines.push(format!(
                    "    uintptr_t {length} = (uintptr_t)args[{}];",
                    argument_word + 1
                ));
                let c_arguments = parameter
                    .c_arguments()
                    .map_err(|_| "direct vector parameter cannot be lowered to the C ABI")?;
                args.extend(c_arguments.into_iter().map(|value| value.to_string()));
            }
            NativeParameterKind::Record(record) => {
                let pointer = format!("__boltffi_record_ptr_{word}");
                let capacity = format!("__boltffi_record_cap_{word}");
                let c_type = record.c_type().to_string();
                lines.push(format!(
                    "    void *{pointer} = (void *)(uintptr_t)args[{argument_word}];"
                ));
                lines.push(format!(
                    "    uintptr_t {capacity} = (uintptr_t)args[{}];",
                    argument_word + 1
                ));
                lines.push(format!(
                    "    if ({capacity} < sizeof({c_type})) {{ out[0] = UINT64_C({ERROR_CAPACITY}); return; }}"
                ));
                lines.push(format!("    {c_type} {} = {{0}};", record.local()));
                lines.push(format!(
                    "    memcpy(&{}, {pointer}, sizeof({c_type}));",
                    record.local()
                ));
                if record.mutated() {
                    record_writebacks.push((pointer, record.local().to_string(), c_type));
                }
                args.push(record.c_argument().to_string());
            }
            NativeParameterKind::Callback(callback) => {
                let name = callback.name().to_string();
                lines.push(format!("    uint64_t {name} = args[{argument_word}];"));
                args.push(format!(
                    "{prefix}_callback_parameter({name}, {})",
                    callback.create_handle().as_str()
                ));
            }
            NativeParameterKind::Closure(closure) => {
                let name = closure.name().to_string();
                lines.push(format!("    uint64_t {name} = args[{argument_word}];"));
                let c_arguments = parameter
                    .c_arguments()
                    .map_err(|_| "closure parameter cannot be lowered to the C ABI")?;
                args.extend(c_arguments.into_iter().map(|value| value.to_string()));
            }
            NativeParameterKind::Continuation(continuation) => {
                let name = continuation.name().to_string();
                lines.push(format!("    uint64_t {name} = args[{argument_word}];"));
                let c_arguments = parameter
                    .c_arguments()
                    .map_err(|_| "continuation parameter cannot be lowered to the C ABI")?;
                args.extend(c_arguments.into_iter().map(|value| value.to_string()));
            }
        }
        word += parameter_words(parameter);
    }

    let call = call_builder(&args);
    match returns {
        NativeReturn::Void => {
            lines.push(format!("    {call};"));
            if checks_completion_status {
                lines.push(
                    "    if (__boltffi_status.code != 0) out[0] = (uint64_t)(uint32_t)__boltffi_status.code;"
                        .to_owned(),
                );
            }
        }
        NativeReturn::Deferred(_) => {
            lines.push(format!("    {call};"));
        }
        NativeReturn::Status => {
            lines.push(format!("    FfiStatus __boltffi_result = {call};"));
            lines.push("    out[0] = (uint64_t)(uint32_t)__boltffi_result.code;".to_owned());
        }
        NativeReturn::StatusWriteback(writeback) => {
            lines.push(format!("    FfiStatus __boltffi_result = {call};"));
            lines.push("    out[0] = (uint64_t)(uint32_t)__boltffi_result.code;".to_owned());
            lines.push(format!(
                "    boltffi_graalvm_pack_buf(out, {});",
                writeback.output()
            ));
        }
        NativeReturn::Bytes => {
            lines.push(format!("    FfiBuf_u8 __boltffi_result = {call};"));
            lines.push("    boltffi_graalvm_pack_buf(out, __boltffi_result);".to_owned());
            if checks_completion_status {
                lines.push(
                    "    if (__boltffi_status.code != 0) out[0] = (uint64_t)(uint32_t)__boltffi_status.code;"
                        .to_owned(),
                );
            }
        }
        NativeReturn::Record(record) => {
            let c_type = record.c_type().to_string();
            lines.push(format!("    {c_type} __boltffi_result = {call};"));
            lines.push(
                "    boltffi_graalvm_pack_buf(out, boltffi_buf_from_bytes((const uint8_t *)&__boltffi_result, sizeof(__boltffi_result)));"
                    .to_owned(),
            );
            if checks_completion_status {
                lines.push(
                    "    if (__boltffi_status.code != 0) out[0] = (uint64_t)(uint32_t)__boltffi_status.code;"
                        .to_owned(),
                );
            }
        }
        NativeReturn::Value(scalar) => {
            match value_declaration {
                Some(declaration) => lines.push(format!("    {declaration} = {call};")),
                None => {
                    let result_type = returns
                        .c_result_type()
                        .map_err(|_| "unsupported scalar return type")?;
                    lines.push(format!("    {result_type} __boltffi_result = {call};"));
                }
            }
            lines.push(format!(
                "    out[1] = {};",
                encode_scalar("__boltffi_result", scalar.jni_type())
            ));
            if checks_completion_status {
                lines.push(
                    "    if (__boltffi_status.code != 0) out[0] = (uint64_t)(uint32_t)__boltffi_status.code;"
                        .to_owned(),
                );
            }
        }
        NativeReturn::Option(option) => {
            let c_type = option.c_type().to_string();
            lines.push(format!("    {c_type} __boltffi_result = {call};"));
            lines.push("    if (__boltffi_result.is_some) {".to_owned());
            lines.push("        out[1] = 1;".to_owned());
            lines.push(format!(
                "        out[2] = {};",
                encode_scalar("__boltffi_result.value", option.element())
            ));
            lines.push("    }".to_owned());
            if checks_completion_status {
                lines.push(
                    "    if (__boltffi_status.code != 0) out[0] = (uint64_t)(uint32_t)__boltffi_status.code;"
                        .to_owned(),
                );
            }
        }
        NativeReturn::Fallible(fallible) => {
            let c_type = fallible.c_type().to_string();
            lines.push(format!("    {c_type} __boltffi_fallible = {call};"));
            lines.push("    out[0] = (uint64_t)__boltffi_fallible.outcome;".to_owned());
            lines.push("    if (__boltffi_fallible.outcome == 0) {".to_owned());
            lines.extend(lines_for_success(prefix, fallible.success())?);
            lines.push("    } else if (__boltffi_fallible.outcome == 1) {".to_owned());
            lines.push(
                "        boltffi_graalvm_pack_buf(out, __boltffi_fallible.error);".to_owned(),
            );
            lines.push("    }".to_owned());
        }
        NativeReturn::Callback(_) => {
            let result_type = returns
                .c_result_type()
                .map_err(|_| "unsupported callback handle return type")?;
            lines.push(format!("    {result_type} __boltffi_result = {call};"));
            lines.push(format!(
                "    out[1] = (uint64_t){prefix}_callback_handle_new_owned(__boltffi_result);"
            ));
            if checks_completion_status {
                lines.push(
                    "    if (__boltffi_status.code != 0) out[0] = (uint64_t)(uint32_t)__boltffi_status.code;"
                        .to_owned(),
                );
            }
        }
        NativeReturn::Closure(_) => return Err("closure returns are not supported yet"),
    }
    for (pointer, local, c_type) in record_writebacks {
        lines.push(format!(
            "    memcpy({pointer}, &{local}, sizeof({c_type}));"
        ));
    }

    lines.push("}".to_owned());
    Ok(lines.join("\n"))
}

fn lines_for_success(prefix: &str, success: &NativeReturn) -> Result<Vec<String>, &'static str> {
    Ok(match success {
        NativeReturn::Void => Vec::new(),
        NativeReturn::Value(scalar) => vec![format!(
            "        out[1] = {};",
            encode_scalar("__boltffi_fallible.success", scalar.jni_type())
        )],
        NativeReturn::Option(option) => vec![
            "        if (__boltffi_fallible.success.is_some) {".to_owned(),
            "            out[1] = 1;".to_owned(),
            format!(
                "            out[2] = {};",
                encode_scalar("__boltffi_fallible.success.value", option.element())
            ),
            "        }".to_owned(),
        ],
        NativeReturn::Bytes => {
            vec!["        boltffi_graalvm_pack_buf(out, __boltffi_fallible.success);".to_owned()]
        }
        NativeReturn::Record(_) => vec![
            "        boltffi_graalvm_pack_buf(out, boltffi_buf_from_bytes((const uint8_t *)&__boltffi_fallible.success, sizeof(__boltffi_fallible.success)));"
                .to_owned(),
        ],
        NativeReturn::StatusWriteback(_) => {
            return Err("fallible writeback returns are not supported");
        }
        NativeReturn::Fallible(_) => return Err("nested fallible returns are not supported"),
        NativeReturn::Status => {
            return Err("fallible status returns are not supported");
        }
        NativeReturn::Callback(_) => vec![format!(
            "        out[1] = (uint64_t){prefix}_callback_handle_new_owned(__boltffi_fallible.success);"
        )],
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
