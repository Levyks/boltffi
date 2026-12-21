//! C trampolines for Java callbacks, closures, and continuations.

use crate::bridge::jni::{
    CallbackCompletionInvoker, CallbackCompletionPayload, CallbackCompletionPayloadValue,
    CallbackMethod, CallbackRegistration, ClosureRegistration, JniBridgeContract, JniType,
    JvmMethodReturn, UpcallArgument, UpcallKind,
};

use super::support::{encode_scalar, sanitize_library, shim_prefix};

pub(crate) const UPCALL_OUT_WORDS: usize = 12;

/// Number of 64-bit words one upcall argument occupies in the machine-word ABI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UpcallWordCount {
    One,
    Two,
}

pub(crate) fn upcall_word_count(kind: &UpcallKind) -> UpcallWordCount {
    match kind {
        UpcallKind::Scalar(_) | UpcallKind::Callback { .. } | UpcallKind::Closure { .. } => {
            UpcallWordCount::One
        }
        UpcallKind::Bytes { .. }
        | UpcallKind::Vector { .. }
        | UpcallKind::Record { .. }
        | UpcallKind::Option { .. }
        | UpcallKind::Completion(_) => UpcallWordCount::Two,
    }
}

pub(crate) fn init_shim_name(library: &str) -> String {
    format!("{}_init", shim_prefix(library))
}

pub(crate) fn builtin_entry_name(library: &str, operation: &str) -> String {
    format!("{}_java_{operation}", shim_prefix(library))
}

fn sanitize_stem(stem: &str) -> String {
    sanitize_library(stem)
}

pub(crate) fn callback_entry_name(
    library: &str,
    registration: &CallbackRegistration,
    suffix: &str,
) -> String {
    format!(
        "{}_entry_cb_{}_{}",
        shim_prefix(library),
        sanitize_stem(registration.class().class_name()),
        sanitize_stem(suffix)
    )
}

pub(crate) fn closure_entry_name(
    library: &str,
    registration: &ClosureRegistration,
    suffix: &str,
) -> String {
    format!(
        "{}_entry_closure_{}_{}",
        shim_prefix(library),
        sanitize_stem(registration.class().class_name()),
        sanitize_stem(suffix)
    )
}

pub(crate) fn continuation_entry_name(library: &str) -> String {
    format!("{}_entry_continuation", shim_prefix(library))
}

pub(crate) fn completion_shim_name(library: &str, method: &str) -> String {
    format!("{}_completion_{}", shim_prefix(library), method)
}

pub(crate) fn callback_handle_clone_shim_name(library: &str) -> String {
    format!("{}_callback_handle_clone_shim", shim_prefix(library))
}

pub(crate) fn callback_handle_release_shim_name(library: &str) -> String {
    format!("{}_callback_handle_release_shim", shim_prefix(library))
}

pub(crate) fn callback_handle_completion_entry_name(
    library: &str,
    registration: &CallbackRegistration,
    slot: &str,
) -> String {
    format!(
        "{}_entry_cb_handle_{}_{}",
        shim_prefix(library),
        sanitize_stem(registration.class().class_name()),
        sanitize_stem(slot)
    )
}

pub(crate) fn requires_continuation(contract: &JniBridgeContract) -> bool {
    contract.native_methods().any(|method| {
        method.parameters().iter().any(|parameter| {
            matches!(
                parameter.kind(),
                crate::bridge::jni::NativeParameterKind::Continuation(_)
            )
        })
    })
}

pub(crate) struct UpcallC {
    pub declarations: Vec<String>,
    pub definitions: Vec<String>,
}

pub(crate) fn render_upcalls(
    library: &str,
    contract: &JniBridgeContract,
) -> std::result::Result<UpcallC, &'static str> {
    let prefix = shim_prefix(library);
    let get_thread = builtin_entry_name(library, "get_current_thread");
    let attach_thread = builtin_entry_name(library, "attach_thread");
    let detach_thread = builtin_entry_name(library, "detach_thread");

    let mut declarations = vec![format!(
        "extern void *{get_thread}(void *isolate);\nextern void *{attach_thread}(void *isolate);\nextern int {detach_thread}(void *thread);"
    )];
    let mut definitions = vec![format!(
        r#"static void *{prefix}_isolate = NULL;

static int {prefix}_enter_java(void **thread, int *owned) {{
    *owned = 0;
    if ({prefix}_isolate == NULL) {{
        *thread = NULL;
        return 0;
    }}
    *thread = {get_thread}({prefix}_isolate);
    if (*thread != NULL) {{
        return 1;
    }}
    *thread = {attach_thread}({prefix}_isolate);
    if (*thread == NULL) {{
        return 0;
    }}
    *owned = 1;
    return 1;
}}

static void {prefix}_leave_java(void *thread, int owned) {{
    if (owned && thread != NULL) {{
        {detach_thread}(thread);
    }}
}}

typedef struct {{
    void (*free)(uint64_t handle);
    uint64_t (*clone)(uint64_t handle);
}} {prefix}_CallbackVTablePrefix;

typedef BoltFFICallbackHandle (*{prefix}_CallbackCreate)(uint64_t handle);

static const {prefix}_CallbackVTablePrefix *{prefix}_callback_vtable_prefix(const BoltFFICallbackHandle *callback) {{
    return callback == NULL ? NULL : (const {prefix}_CallbackVTablePrefix *)callback->vtable;
}}

static void {prefix}_callback_release_value(BoltFFICallbackHandle callback) {{
    const {prefix}_CallbackVTablePrefix *vtable = {prefix}_callback_vtable_prefix(&callback);
    if (callback.handle != 0 && vtable != NULL && vtable->free != NULL) {{
        vtable->free(callback.handle);
    }}
}}

static uint64_t {prefix}_callback_handle_new_owned(BoltFFICallbackHandle callback) {{
    if (callback.handle == 0 || callback.vtable == NULL) {{
        return 0;
    }}
    BoltFFICallbackHandle *stored = (BoltFFICallbackHandle *)malloc(sizeof(BoltFFICallbackHandle));
    if (stored == NULL) {{
        {prefix}_callback_release_value(callback);
        return 0;
    }}
    *stored = callback;
    return (uint64_t)(uintptr_t)stored;
}}

static BoltFFICallbackHandle *{prefix}_callback_handle_ref(uint64_t token) {{
    return token == 0 ? NULL : (BoltFFICallbackHandle *)(uintptr_t)token;
}}

static BoltFFICallbackHandle {prefix}_callback_parameter(uint64_t handle, {prefix}_CallbackCreate create) {{
    if ((handle & 1u) != 0u) {{
        return create(handle);
    }}
    const BoltFFICallbackHandle *stored = {prefix}_callback_handle_ref(handle);
    const {prefix}_CallbackVTablePrefix *vtable = {prefix}_callback_vtable_prefix(stored);
    if (stored == NULL || stored->handle == 0 || vtable == NULL || vtable->clone == NULL) {{
        return (BoltFFICallbackHandle){{0}};
    }}
    return (BoltFFICallbackHandle){{
        .handle = vtable->clone(stored->handle),
        .vtable = stored->vtable,
    }};
}}

static void {prefix}_callback_handle_release_token(uint64_t token) {{
    BoltFFICallbackHandle *callback = {prefix}_callback_handle_ref(token);
    if (callback == NULL) {{
        return;
    }}
    {prefix}_callback_release_value(*callback);
    free(callback);
}}

static uint64_t {prefix}_callback_handle_clone_token(uint64_t token) {{
    BoltFFICallbackHandle *callback = {prefix}_callback_handle_ref(token);
    const {prefix}_CallbackVTablePrefix *vtable = callback == NULL ? NULL : {prefix}_callback_vtable_prefix(callback);
    if (callback == NULL || callback->handle == 0 || vtable == NULL || vtable->clone == NULL) {{
        return 0;
    }}
    BoltFFICallbackHandle cloned = {{
        .handle = vtable->clone(callback->handle),
        .vtable = callback->vtable,
    }};
    if (cloned.handle == 0) {{
        return 0;
    }}
    return {prefix}_callback_handle_new_owned(cloned);
}}

void {prefix}_buf_from_bytes(const uint8_t *data, int64_t len, uint64_t *out) {{
    FfiBuf_u8 buf = boltffi_buf_from_bytes(data, (uintptr_t)len);
    out[0] = (uint64_t)(uintptr_t)buf.ptr;
    out[1] = (uint64_t)buf.len;
    out[2] = (uint64_t)buf.cap;
    out[3] = (uint64_t)buf.align;
}}

void {prefix}_callback_error_buf(const uint8_t *data, int64_t len, uint64_t *out) {{
    FfiBuf_u8 buf = boltffi_callback_error(data, (uintptr_t)len);
    out[0] = (uint64_t)(uintptr_t)buf.ptr;
    out[1] = (uint64_t)buf.len;
    out[2] = (uint64_t)buf.cap;
    out[3] = (uint64_t)buf.align;
}}

int64_t {prefix}_callback_handle_clone_shim(int64_t handle) {{
    return (int64_t){prefix}_callback_handle_clone_token((uint64_t)handle);
}}

void {prefix}_callback_handle_release_shim(int64_t handle) {{
    {prefix}_callback_handle_release_token((uint64_t)handle);
}}"#,
        prefix = prefix
    )];

    let mut registrations = Vec::new();
    for registration in contract.callbacks() {
        registrations.extend(render_callback_registration(
            library,
            registration,
            &prefix,
            &mut declarations,
        )?);
    }
    definitions.extend(registrations);

    for registration in contract.callbacks() {
        for method in registration.handle_methods() {
            if method.completion().is_some()
                && validate_callback_handle_completion(library, registration, method).is_ok()
            {
                definitions.push(render_callback_handle_completion(
                    library,
                    registration,
                    method,
                    &prefix,
                    &mut declarations,
                )?);
            }
        }
    }

    for closure in contract.closures() {
        if validate_closure_registration(closure).is_err() {
            continue;
        }
        definitions.extend(render_closure_registration(
            library,
            closure,
            &prefix,
            &mut declarations,
        )?);
    }

    if requires_continuation(contract) {
        let entry = continuation_entry_name(library);
        declarations.push(format!(
            "extern void {entry}(void *thread, const uint64_t *args, uint64_t *out);"
        ));
        definitions.push(format!(
            r#"static void boltffi_jni_continuation_callback(uint64_t callback_data, int8_t poll_result) {{
    uint64_t args[2];
    uint64_t out[{UPCALL_OUT_WORDS}] = {{0}};
    void *thread = NULL;
    int owned = 0;
    args[0] = callback_data;
    args[1] = (uint64_t)(uint8_t)poll_result;
    if (!{prefix}_enter_java(&thread, &owned)) {{
        return;
    }}
    {entry}(thread, args, out);
    {prefix}_leave_java(thread, owned);
}}"#
        ));
    }

    // The initialization shim stores the isolate and registers callback vtables.
    let mut register_lines = String::new();
    for registration in contract.callbacks() {
        let stem = sanitize_stem(registration.vtable_type().as_str());
        let vtable = format!("{prefix}_vtable_{stem}");
        register_lines.push_str(&format!(
            "        {}(&{vtable});\n",
            registration.register().as_str()
        ));
    }
    definitions.push(format!(
        r#"void {}(void *isolate) {{
    if ({prefix}_isolate == NULL) {{
        {prefix}_isolate = isolate;
{register_lines}    }}
}}"#,
        init_shim_name(library)
    ));

    Ok(UpcallC {
        declarations,
        definitions,
    })
}

fn argument_count_upcall(arguments: &[UpcallArgument]) -> usize {
    arguments
        .iter()
        .map(|argument| match upcall_word_count(argument.kind()) {
            UpcallWordCount::One => 1usize,
            UpcallWordCount::Two => 2usize,
        })
        .sum()
}

fn render_callback_registration(
    library: &str,
    registration: &CallbackRegistration,
    prefix: &str,
    declarations: &mut Vec<String>,
) -> std::result::Result<Vec<String>, &'static str> {
    let stem = sanitize_stem(registration.vtable_type().as_str());
    let free_entry = callback_entry_name(library, registration, "free");
    let clone_entry = callback_entry_name(library, registration, "clone");
    declarations.push(format!(
        "extern void {free_entry}(void *thread, const uint64_t *args, uint64_t *out);"
    ));
    declarations.push(format!(
        "extern void {clone_entry}(void *thread, const uint64_t *args, uint64_t *out);"
    ));

    let free_fn = format!("{prefix}_{stem}_free");
    let clone_fn = format!("{prefix}_{stem}_clone");
    let mut definitions = Vec::new();
    definitions.push(format!(
        r#"static void {free_fn}(uint64_t handle) {{
    uint64_t args[1];
    uint64_t out[{UPCALL_OUT_WORDS}] = {{0}};
    void *thread = NULL;
    int owned = 0;
    args[0] = handle;
    if (!{prefix}_enter_java(&thread, &owned)) {{
        return;
    }}
    {free_entry}(thread, args, out);
    {prefix}_leave_java(thread, owned);
}}

static uint64_t {clone_fn}(uint64_t handle) {{
    uint64_t args[1];
    uint64_t out[{UPCALL_OUT_WORDS}] = {{0}};
    void *thread = NULL;
    int owned = 0;
    args[0] = handle;
    if (!{prefix}_enter_java(&thread, &owned)) {{
        return 0;
    }}
    {clone_entry}(thread, args, out);
    {prefix}_leave_java(thread, owned);
    return out[0];
}}"#
    ));

    let mut vtable_fields = vec![
        format!("    .free = {free_fn},"),
        format!("    .clone = {clone_fn},"),
    ];
    for method in registration.methods() {
        if validate_callback_method(method).is_err() {
            continue;
        }
        let slot_stem = sanitize_stem(method.method().as_str());
        let entry = callback_entry_name(library, registration, method.method().as_str());
        declarations.push(format!(
            "extern void {entry}(void *thread, const uint64_t *args, uint64_t *out);"
        ));
        let function_name = format!("{prefix}_{stem}_{slot_stem}");
        let parameters = method
            .c_parameters()
            .map(|parameter| parameter.declaration().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let args_words = argument_count_upcall(method.arguments());
        let (pack_lines, cleanup_lines) = pack_upcall_arguments(prefix, method.arguments())?;
        let mut body = Vec::new();
        body.push(format!("    uint64_t args[{}] = {{0}};", args_words.max(1)));
        let out_declaration = recorded_out_declaration(method.returns());
        body.push(format!("    {out_declaration} = {{0}};"));
        body.push("    (void)args;".to_owned());
        body.push("    (void)out;".to_owned());
        body.extend(pack_lines.into_iter().map(|line| format!("    {line}")));
        body.push("    void *thread = NULL;".to_owned());
        body.push("    int owned = 0;".to_owned());
        let failure = c_failure_return(
            method.returns(),
            method.fallible().map(|value| value.to_string()).as_deref(),
        )?;
        body.push(format!(
            "    if (!{prefix}_enter_java(&thread, &owned)) {{ {} }}",
            failure.trim()
        ));
        body.push(format!("    {entry}(thread, args, out);"));
        for line in cleanup_lines {
            body.push(format!("    {line}"));
        }
        if method.transfers_classes() {
            for parameter in method.c_parameters() {
                if let Some(release) = parameter.class_release() {
                    body.push(format!(
                        "    if ((out[0] & 2) == 0) {{ {}({}); }}",
                        release.as_str(),
                        parameter.name().as_str()
                    ));
                }
            }
        }
        if !method.completions().is_empty() {
            body.push("    if ((out[0] & 1) != 0) {".to_owned());
            for completion in method.completions() {
                body.push(format!(
                    "        {}({});",
                    completion.callback().as_str(),
                    completion.failure_arguments()
                ));
            }
            body.push("    }".to_owned());
        }
        body.push(format!("    {prefix}_leave_java(thread, owned);"));
        let success_return = c_success_return(
            method.returns(),
            method.fallible().map(|value| value.to_string()).as_deref(),
        )?;
        body.extend(success_return.into_iter().map(|line| format!("    {line}")));
        definitions.push(format!(
            "static {} {function_name}({parameters}) {{\n{}\n}}",
            method.c_return_type(),
            body.join("\n")
        ));
        vtable_fields.push(format!(
            "    .{} = {function_name},",
            method.method().as_str()
        ));
    }
    let vtable_type = registration.vtable_type().as_str();
    let vtable_name = format!("{prefix}_vtable_{stem}");
    definitions.push(format!(
        "static {vtable_type} {vtable_name} = {{\n{}\n}};",
        vtable_fields.join("\n")
    ));
    Ok(definitions)
}

fn recorded_out_declaration(returns: &JvmMethodReturn) -> String {
    match returns {
        JvmMethodReturn::Record { c_type } => {
            format!("uint64_t out[8 + ((sizeof({}) + 7) / 8)]", c_type)
        }
        _ => format!("uint64_t out[{UPCALL_OUT_WORDS}]"),
    }
}

fn render_callback_handle_completion(
    library: &str,
    registration: &CallbackRegistration,
    method: &crate::bridge::jni::CallbackHandleMethod,
    prefix: &str,
    declarations: &mut Vec<String>,
) -> std::result::Result<String, &'static str> {
    let completion = method
        .completion()
        .ok_or("callback handle method has no completion")?;
    let entry =
        callback_handle_completion_entry_name(library, registration, method.slot().as_str());
    declarations.push(format!(
        "extern void {entry}(void *thread, const uint64_t *args, uint64_t *out);"
    ));
    let payload = completion.payload();
    let fallible = completion.fallible().map(|value| value.to_string());
    let signature = match (&fallible, payload) {
        (Some(fallible), _) => {
            format!("void *context, FfiStatus status, {fallible} __boltffi_completed")
        }
        (None, Some(payload)) => format!(
            "void *context, FfiStatus status, {} result",
            payload.c_type()
        ),
        (None, None) => "void *context, FfiStatus status".to_owned(),
    };
    let mut lines = vec![format!(
        "static void {}({signature}) {{",
        completion.function().as_str()
    )];
    if let Some(fallible) = &fallible {
        lines.push("    (void)__boltffi_completed;".to_owned());
        lines.push("    if (status.code == 0 && __boltffi_completed.outcome != 0) {".to_owned());
        lines.push("        boltffi_free_buf(__boltffi_completed.error);".to_owned());
        lines.push("        status.code = 1;".to_owned());
        lines.push("    }".to_owned());
        let _ = fallible;
    }
    lines.push("    uint64_t args[8] = {0};".to_owned());
    lines.push("    uint64_t out[12] = {0};".to_owned());
    lines.push("    void *thread = NULL;".to_owned());
    lines.push("    int owned = 0;".to_owned());
    let payload_expression = if fallible.is_some() {
        payload.map(|_| "__boltffi_completed.success".to_owned())
    } else {
        payload.map(|_| "result".to_owned())
    };
    lines.push(format!("    if (!{prefix}_enter_java(&thread, &owned)) {{"));
    if let Some(payload) = payload {
        if let (true, Some(expression)) = (payload.is_bytes(), &payload_expression) {
            lines.push(format!(
                "        if (status.code == 0) boltffi_free_buf({expression});"
            ));
        } else if let (true, Some(expression)) = (
            !payload.is_bytes() && payload.callback_handle_constructor().is_some(),
            &payload_expression,
        ) {
            lines.push(format!(
                "        if (status.code == 0) {prefix}_callback_release_value({expression});"
            ));
        }
    }
    lines.push("        return;".to_owned());
    lines.push("    }".to_owned());
    lines.push("    args[0] = (uint64_t)(uintptr_t)context;".to_owned());
    lines.push("    args[1] = (status.code != 0) ? 1 : 0;".to_owned());
    lines.push("    if (status.code == 0) {".to_owned());
    if let (Some(payload), Some(expression)) = (payload, &payload_expression) {
        match payload.value() {
            CallbackCompletionPayloadValue::Scalar(jni) => {
                lines.push(format!(
                    "        args[2] = {};",
                    encode_scalar(expression, jni)
                ));
            }
            CallbackCompletionPayloadValue::Option(_) => {
                let option = payload
                    .option()
                    .ok_or("option payload has no option array")?;
                lines.push(format!(
                    "        args[2] = ((({expression}).is_some) ? 1 : 0);"
                ));
                lines.push(format!(
                    "        args[3] = {};",
                    encode_scalar(&format!("(({expression}).value)"), option.element())
                ));
            }
            CallbackCompletionPayloadValue::Bytes => {
                lines.push(format!(
                    "        args[2] = (uint64_t)(uintptr_t)(({expression}).ptr);"
                ));
                lines.push(format!("        args[3] = (uint64_t)(({expression}).len);"));
                lines.push(format!("        args[4] = (uint64_t)(({expression}).cap);"));
                lines.push(format!(
                    "        args[5] = (uint64_t)(({expression}).align);"
                ));
            }
            CallbackCompletionPayloadValue::Record => {
                lines.push(format!(
                    "        args[2] = (uint64_t)(uintptr_t)&({expression});"
                ));
                lines.push(format!(
                    "        args[3] = (uint64_t)sizeof({});",
                    payload.c_type()
                ));
            }
            CallbackCompletionPayloadValue::CallbackHandle => {
                lines.push(format!(
                    "        uint64_t __boltffi_token = {prefix}_callback_handle_new_owned({expression});"
                ));
                lines.push("        if (__boltffi_token == 0) { args[1] = 1; } else { args[2] = __boltffi_token; }".to_owned());
            }
        }
    }
    lines.push("    }".to_owned());
    lines.push(format!("    {entry}(thread, args, out);"));
    lines.push(format!("    {prefix}_leave_java(thread, owned);"));
    lines.push("}".to_owned());
    Ok(lines.join("\n"))
}

fn render_closure_registration(
    library: &str,
    closure: &ClosureRegistration,
    prefix: &str,
    declarations: &mut Vec<String>,
) -> std::result::Result<Vec<String>, &'static str> {
    let stem = sanitize_stem(closure.class().class_name());
    let call_entry = closure_entry_name(library, closure, "call");
    let free_entry = closure_entry_name(library, closure, "free");
    declarations.push(format!(
        "extern void {call_entry}(void *thread, const uint64_t *args, uint64_t *out);"
    ));
    declarations.push(format!(
        "extern void {free_entry}(void *thread, const uint64_t *args, uint64_t *out);"
    ));
    let arg_words = argument_count_upcall(closure.arguments()) + 1;
    let (pack_lines, cleanup_lines) = pack_upcall_arguments_at(prefix, closure.arguments(), 1)?;
    let parameters = closure
        .c_parameters()
        .map(|parameter| parameter.declaration().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let mut body = Vec::new();
    body.push(format!("    uint64_t args[{}] = {{0}};", arg_words.max(1)));
    body.push(format!(
        "    {} = {{0}};",
        recorded_out_declaration(closure.returns())
    ));
    body.push("    (void)args;".to_owned());
    body.push("    (void)out;".to_owned());
    body.push("    args[0] = (uint64_t)(uintptr_t)user_data;".to_owned());
    body.extend(pack_lines.into_iter().map(|line| format!("    {line}")));
    body.push("    void *thread = NULL;".to_owned());
    body.push("    int owned = 0;".to_owned());
    let failure = c_failure_return(
        closure.returns(),
        closure.fallible().map(|value| value.to_string()).as_deref(),
    )?;
    body.push(format!(
        "    if (!{prefix}_enter_java(&thread, &owned)) {{ {} }}",
        failure.trim()
    ));
    body.push(format!("    {call_entry}(thread, args, out);"));
    body.extend(cleanup_lines.into_iter().map(|line| format!("    {line}")));
    body.push(format!("    {prefix}_leave_java(thread, owned);"));
    let success_return = c_success_return(
        closure.returns(),
        closure.fallible().map(|value| value.to_string()).as_deref(),
    )?;
    body.extend(success_return.into_iter().map(|line| format!("    {line}")));
    let mut definitions = vec![format!(
        "static {} {}(void *user_data{}{}) {{\n{}\n}}",
        closure.c_return_type(),
        closure.call().as_str(),
        if parameters.is_empty() { "" } else { ", " },
        parameters,
        body.join("\n")
    )];
    definitions.push(format!(
        r#"static void {}(void *user_data) {{
    uint64_t args[1];
    uint64_t out[{UPCALL_OUT_WORDS}] = {{0}};
    void *thread = NULL;
    int owned = 0;
    args[0] = (uint64_t)(uintptr_t)user_data;
    if (!{prefix}_enter_java(&thread, &owned)) {{
        return;
    }}
    {free_entry}(thread, args, out);
    {prefix}_leave_java(thread, owned);
}}"#,
        closure.release().as_str()
    ));
    let _ = stem;
    Ok(definitions)
}

fn pack_upcall_arguments(
    prefix: &str,
    arguments: &[UpcallArgument],
) -> std::result::Result<(Vec<String>, Vec<String>), &'static str> {
    pack_upcall_arguments_at(prefix, arguments, 0)
}

fn pack_upcall_arguments_at(
    prefix: &str,
    arguments: &[UpcallArgument],
    start_word: usize,
) -> std::result::Result<(Vec<String>, Vec<String>), &'static str> {
    let mut lines = Vec::new();
    let mut cleanup = Vec::new();
    let mut word = start_word;
    for (index, argument) in arguments.iter().enumerate() {
        let (packed, cleanup_line) = pack_argument_at_and_cleanup(prefix, argument, index, word)?;
        lines.extend(packed);
        cleanup.extend(cleanup_line);
        word += match upcall_word_count(argument.kind()) {
            UpcallWordCount::One => 1,
            UpcallWordCount::Two => 2,
        };
    }
    Ok((lines, cleanup))
}

fn pack_argument_at_and_cleanup(
    prefix: &str,
    argument: &UpcallArgument,
    index: usize,
    word: usize,
) -> std::result::Result<(Vec<String>, Vec<String>), &'static str> {
    let mut lines = Vec::new();
    let mut cleanup = Vec::new();
    match argument.kind() {
        UpcallKind::Scalar(jni_type) => {
            let expression = encode_scalar(&argument.span().to_string(), *jni_type);
            lines.push(format!("args[{word}] = {expression};"));
        }
        UpcallKind::Bytes { .. } | UpcallKind::Vector { .. } => {
            lines.push(format!(
                "args[{word}] = (uint64_t)(uintptr_t)({});",
                argument.pointer()
            ));
            lines.push(format!(
                "args[{}] = (uint64_t)({});",
                word + 1,
                argument.length()
            ));
        }
        UpcallKind::Record { .. } => {
            lines.push(format!(
                "args[{word}] = (uint64_t)(uintptr_t)&{};",
                argument.span()
            ));
            lines.push(format!(
                "args[{}] = (uint64_t)sizeof({});",
                word + 1,
                argument.span()
            ));
        }
        UpcallKind::Option { option, .. } => {
            lines.push(format!(
                "args[{word}] = ((({}).is_some) ? 1 : 0);",
                argument.span()
            ));
            let value = format!("(({}).value)", argument.span());
            lines.push(format!(
                "args[{}] = {};",
                word + 1,
                encode_scalar(&value, option.element())
            ));
        }
        UpcallKind::Callback { .. } => {
            let name = format!("__boltffi_callback_token_{index}");
            lines.push(format!(
                "uint64_t {name} = {prefix}_callback_handle_new_owned({});",
                argument.span()
            ));
            lines.push(format!("args[{word}] = {name};"));
            cleanup.push(format!("{prefix}_callback_handle_release_token({name});"));
        }
        UpcallKind::Closure { .. } => {
            return Err("closure callback arguments are not supported by the Java target");
        }
        UpcallKind::Completion(_) => {
            let parameters = argument.parameters();
            let callback = parameters
                .first()
                .ok_or("completion argument has no callback pointer")?;
            let context = parameters
                .get(1)
                .ok_or("completion argument has no context pointer")?;
            lines.push(format!(
                "args[{word}] = (uint64_t)(uintptr_t)({});",
                callback.name()
            ));
            lines.push(format!(
                "args[{}] = (uint64_t)(uintptr_t)({});",
                word + 1,
                context.name()
            ));
        }
    }
    Ok((lines, cleanup))
}

fn c_failure_return(
    returns: &JvmMethodReturn,
    fallible: Option<&str>,
) -> std::result::Result<String, &'static str> {
    if let Some(fallible) = fallible {
        return Ok(format!(
            "return ({fallible}){{ .outcome = 1, .error = boltffi_callback_error(NULL, 0) }};"
        ));
    }
    match returns {
        JvmMethodReturn::Void { .. } => Ok("return;".to_owned()),
        JvmMethodReturn::Value { c_type, .. } => Ok(format!("return ({c_type})0;")),
        JvmMethodReturn::Bytes { c_type }
        | JvmMethodReturn::Record { c_type }
        | JvmMethodReturn::Option { c_type, .. }
        | JvmMethodReturn::CallbackHandle { c_type, .. }
        | JvmMethodReturn::Closure { c_type, .. } => Ok(format!(
            "{c_type} __boltffi_failed = {{0}}; return __boltffi_failed;"
        )),
    }
}

fn c_success_return(
    returns: &JvmMethodReturn,
    fallible: Option<&str>,
) -> std::result::Result<Vec<String>, &'static str> {
    let mut lines = Vec::new();
    if let Some(fallible) = fallible {
        lines.push("if ((out[0] & 1) != 0) {".to_owned());
        lines.push("    FfiBuf_u8 __boltffi_error;".to_owned());
        lines.push("    __boltffi_error.ptr = (uint8_t *)(uintptr_t)out[4];".to_owned());
        lines.push("    __boltffi_error.len = (uintptr_t)out[5];".to_owned());
        lines.push("    __boltffi_error.cap = (uintptr_t)out[6];".to_owned());
        lines.push("    __boltffi_error.align = (uintptr_t)out[7];".to_owned());
        lines.push(format!(
            "    {fallible} __boltffi_fallible = {{ .outcome = 1, .error = __boltffi_error }};"
        ));
        lines.push("    return __boltffi_fallible;".to_owned());
        lines.push("}".to_owned());
    } else {
        let failure = c_failure_return(returns, None)?;
        lines.push(format!("if ((out[0] & 1) != 0) {{ {} }}", failure));
    }
    match returns {
        JvmMethodReturn::Void { .. } => {
            if let Some(fallible) = fallible {
                lines.push(format!(
                    "{} __boltffi_fallible = {{ .outcome = 0 }};",
                    fallible
                ));
                lines.push("return __boltffi_fallible;".to_owned());
            } else {
                lines.push("return;".to_owned());
            }
        }
        JvmMethodReturn::Value { c_type, jni_type } => {
            let decoded = decode_word_to_c_type("out[1]", &c_type.to_string(), *jni_type);
            lines.push(wrap_result_return(&decoded, fallible)?);
        }
        JvmMethodReturn::Option { c_type, value } => {
            lines.push(format!("{c_type} __boltffi_result = {{0}};"));
            lines.push("if (out[1] != 0) {".to_owned());
            lines.push("    __boltffi_result.is_some = true;".to_owned());
            lines.push(format!(
                "    __boltffi_result.value = {};",
                decode_word_to_c_type("out[2]", &value.value_type().to_string(), value.element())
            ));
            lines.push("}".to_owned());
            lines.push(wrap_result_return("__boltffi_result", fallible)?);
        }
        JvmMethodReturn::Bytes { c_type } => {
            lines.push(format!("{c_type} __boltffi_result;"));
            lines.push("__boltffi_result.ptr = (uint8_t *)(uintptr_t)out[1];".to_owned());
            lines.push("__boltffi_result.len = (uintptr_t)out[2];".to_owned());
            lines.push("__boltffi_result.cap = (uintptr_t)out[3];".to_owned());
            lines.push("__boltffi_result.align = (uintptr_t)out[4];".to_owned());
            lines.push(wrap_result_return("__boltffi_result", fallible)?);
        }
        JvmMethodReturn::Record { c_type } => {
            lines.push(format!("{c_type} __boltffi_result = {{0}};"));
            lines.push(
                "memcpy(&__boltffi_result, (const uint8_t *)out + 32, sizeof(__boltffi_result));"
                    .to_owned(),
            );
            lines.push(wrap_result_return("__boltffi_result", fallible)?);
        }
        JvmMethodReturn::CallbackHandle {
            c_type,
            create_handle,
        } => {
            lines.push(format!(
                "{c_type} __boltffi_result = {}((uint64_t)out[1]);",
                create_handle.as_str()
            ));
            lines.push(wrap_result_return("__boltffi_result", fallible)?);
        }
        JvmMethodReturn::Closure { .. } => {
            return Err("closure returns are not supported by the Java target");
        }
    }
    Ok(lines)
}

fn wrap_result_return(
    expression: &str,
    fallible: Option<&str>,
) -> std::result::Result<String, &'static str> {
    Ok(match fallible {
        Some(fallible) => format!(
            "{{ {fallible} __boltffi_fallible = {{ .outcome = 0, .success = {expression} }}; return __boltffi_fallible; }}"
        ),
        None => format!("return {expression};"),
    })
}

fn decode_word_to_c_type(word: &str, c_type: &str, jni: JniType) -> String {
    match jni {
        JniType::Boolean => format!("(bool)(({word}) != 0)"),
        JniType::Float => format!("boltffi_graalvm_f32_bits((uint32_t)({word}))"),
        JniType::Double => format!("boltffi_graalvm_f64_bits({word})"),
        JniType::Byte | JniType::Short | JniType::Int | JniType::Long => {
            format!("({c_type})(uintptr_t)({word})")
        }
    }
}

pub(crate) fn validate_callback_method(method: &CallbackMethod) -> Result<(), &'static str> {
    pack_upcall_arguments("boltffi_validate", method.arguments())?;
    let fallible = method.fallible().map(|value| value.to_string());
    c_failure_return(method.returns(), fallible.as_deref())?;
    c_success_return(method.returns(), fallible.as_deref())?;
    Ok(())
}

pub(crate) fn validate_closure_registration(
    closure: &ClosureRegistration,
) -> Result<(), &'static str> {
    pack_upcall_arguments_at("boltffi_validate", closure.arguments(), 1)?;
    let fallible = closure.fallible().map(|value| value.to_string());
    c_failure_return(closure.returns(), fallible.as_deref())?;
    c_success_return(closure.returns(), fallible.as_deref())?;
    Ok(())
}

pub(crate) fn validate_callback_handle_completion(
    library: &str,
    registration: &CallbackRegistration,
    method: &crate::bridge::jni::CallbackHandleMethod,
) -> Result<(), &'static str> {
    let prefix = shim_prefix(library);
    let mut declarations = Vec::new();
    render_callback_handle_completion(library, registration, method, &prefix, &mut declarations)?;
    Ok(())
}

pub(crate) fn validate_callback_completion_invoker(
    library: &str,
    invoker: &CallbackCompletionInvoker,
) -> Result<(), &'static str> {
    render_completion_success_shim(library, invoker)?;
    render_completion_failure_shim(library, invoker)?;
    Ok(())
}

pub(crate) fn render_callback_completion_shims(
    library: &str,
    contract: &JniBridgeContract,
) -> std::result::Result<Vec<String>, &'static str> {
    let mut shims = Vec::new();
    for invoker in contract.callback_completions() {
        if validate_callback_completion_invoker(library, invoker).is_err() {
            continue;
        }
        shims.push(render_completion_success_shim(library, invoker)?);
        shims.push(render_completion_failure_shim(library, invoker)?);
    }
    Ok(shims)
}

fn completion_payload_expression(
    payload: &CallbackCompletionPayload,
    word: usize,
    lines: &mut Vec<String>,
) -> std::result::Result<String, &'static str> {
    let c_type = payload.c_type().to_string();
    match payload.value() {
        CallbackCompletionPayloadValue::Scalar(jni) => {
            let expression = decode_word_to_c_type(&format!("args[{word}]"), &c_type, jni);
            Ok(expression)
        }
        CallbackCompletionPayloadValue::Option(_) => {
            let option = payload
                .option()
                .ok_or("option payload has no option array")?;
            let variable = "__boltffi_payload_option".to_owned();
            lines.push(format!("    {c_type} {variable} = {{0}};"));
            lines.push(format!("    if (args[{word}] != 0) {{"));
            lines.push(format!("        {variable}.is_some = true;"));
            let value = decode_word_to_c_type(
                &format!("args[{}]", word + 1),
                &option.value_type().to_string(),
                option.element(),
            );
            lines.push(format!("        {variable}.value = {value};"));
            lines.push("    }".to_owned());
            Ok(variable)
        }
        CallbackCompletionPayloadValue::Bytes => {
            let variable = "__boltffi_payload_bytes".to_owned();
            lines.push(format!(
                "    {c_type} {variable} = boltffi_buf_from_bytes((const uint8_t *)(uintptr_t)args[{word}], (uintptr_t)args[{}]);",
                word + 1
            ));
            Ok(variable)
        }
        CallbackCompletionPayloadValue::Record => {
            let variable = "__boltffi_payload_record".to_owned();
            lines.push(format!("    {c_type} {variable} = {{0}};"));
            lines.push(format!(
                "    if (args[{word}] != 0 && args[{}] == sizeof({variable})) memcpy(&{variable}, (const void *)(uintptr_t)args[{word}], sizeof({variable}));",
                word + 1
            ));
            Ok(variable)
        }
        CallbackCompletionPayloadValue::CallbackHandle => {
            let create = payload
                .callback_handle_constructor()
                .ok_or("callback handle payload has no constructor")?;
            Ok(format!("{}((uint64_t)args[{word}])", create.as_str()))
        }
    }
}

fn render_completion_success_shim(
    library: &str,
    invoker: &CallbackCompletionInvoker,
) -> std::result::Result<String, &'static str> {
    let shim = completion_shim_name(library, invoker.success_method().as_str());
    let payload = invoker.payload();
    let complete_args = match invoker.fallible() {
        Some(fallible) => format!("void *, FfiStatus, {fallible}"),
        None => match payload {
            Some(payload) => format!("void *, FfiStatus, {}", payload.c_type()),
            None => "void *, FfiStatus".to_owned(),
        },
    };
    let mut lines = vec![
        format!("void {shim}(const uint8_t *args_ptr, uint8_t *out_ptr) {{"),
        "    const uint64_t *args = (const uint64_t *)args_ptr;".to_owned(),
        "    (void)args;".to_owned(),
        "    (void)out_ptr;".to_owned(),
        format!("    typedef void (*__boltffi_complete_type)({complete_args});"),
        "    __boltffi_complete_type __boltffi_complete = (__boltffi_complete_type)(uintptr_t)args[0];".to_owned(),
    ];
    if let Some(payload) = payload {
        let mut payload_lines = Vec::new();
        let expression = completion_payload_expression(payload, 2, &mut payload_lines)?;
        lines.extend(payload_lines);
        let value = match invoker.fallible() {
            Some(fallible) => {
                format!("({fallible}){{ .outcome = 0, .success = {expression} }}")
            }
            None => expression,
        };
        lines.push(format!(
            "    __boltffi_complete((void *)(uintptr_t)args[1], (FfiStatus){{ .code = 0 }}, {value});"
        ));
    } else if let Some(fallible) = invoker.fallible() {
        lines.push(format!(
            "    __boltffi_complete((void *)(uintptr_t)args[1], (FfiStatus){{ .code = 0 }}, ({fallible}){{ .outcome = 0 }});"
        ));
    } else {
        lines.push(
            "    __boltffi_complete((void *)(uintptr_t)args[1], (FfiStatus){ .code = 0 });"
                .to_owned(),
        );
    }
    lines.push("}".to_owned());
    Ok(lines.join("\n"))
}

fn render_completion_failure_shim(
    library: &str,
    invoker: &CallbackCompletionInvoker,
) -> std::result::Result<String, &'static str> {
    let shim = completion_shim_name(library, invoker.failure_method().as_str());
    let complete_args = match invoker.fallible() {
        Some(fallible) => format!("void *, FfiStatus, {fallible}"),
        None => match invoker.payload() {
            Some(payload) => format!("void *, FfiStatus, {}", payload.c_type()),
            None => "void *, FfiStatus".to_owned(),
        },
    };
    let mut lines = vec![
        format!("void {shim}(const uint8_t *args_ptr, uint8_t *out_ptr) {{"),
        "    const uint64_t *args = (const uint64_t *)args_ptr;".to_owned(),
        "    (void)args;".to_owned(),
        "    (void)out_ptr;".to_owned(),
        format!("    typedef void (*__boltffi_complete_type)({complete_args});"),
        "    __boltffi_complete_type __boltffi_complete = (__boltffi_complete_type)(uintptr_t)args[0];".to_owned(),
        "    FfiBuf_u8 __boltffi_error;".to_owned(),
        "    __boltffi_error.ptr = (uint8_t *)(uintptr_t)args[2];".to_owned(),
        "    __boltffi_error.len = (uintptr_t)args[3];".to_owned(),
        "    __boltffi_error.cap = (uintptr_t)args[4];".to_owned(),
        "    __boltffi_error.align = (uintptr_t)args[5];".to_owned(),
    ];
    if let Some(fallible) = invoker.fallible() {
        lines.push(format!(
            "    __boltffi_complete((void *)(uintptr_t)args[1], (FfiStatus){{ .code = 0 }}, ({fallible}){{ .outcome = 1, .error = __boltffi_error }});"
        ));
    } else if let Some(payload) = invoker.payload() {
        if payload.is_bytes() {
            lines.push(
                "    __boltffi_complete((void *)(uintptr_t)args[1], (FfiStatus){ .code = 1 }, __boltffi_error);"
                    .to_owned(),
            );
        } else {
            let c_type = payload.c_type().to_string();
            lines.push(format!("    {c_type} __boltffi_failed = {{0}};"));
            lines.push(
                "    __boltffi_complete((void *)(uintptr_t)args[1], (FfiStatus){ .code = 1 }, __boltffi_failed);"
                    .to_owned(),
            );
        }
    } else {
        lines.push(
            "    __boltffi_complete((void *)(uintptr_t)args[1], (FfiStatus){ .code = 1 });"
                .to_owned(),
        );
    }
    lines.push("}".to_owned());
    Ok(lines.join("\n"))
}
