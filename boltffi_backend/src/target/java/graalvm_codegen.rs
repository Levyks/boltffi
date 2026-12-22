//! Java-side generation for the GraalVM static variant.
//!
//! The public Java declarations are rendered by the shared Java renderers. This
//! module renders the private `Native` wrappers, the uniform `@CFunction`
//! declarations, and (in later phases) the static callback entry points.

use boltffi_binding::{CallbackId, SymbolId};

use crate::{
    bridge::{
        graalvm_static::{
            ERROR_CAPACITY, ERROR_INVALID_CALLBACK, ERROR_STREAM_OVERFLOW, OUT_WORDS,
            builtin_entry_name, callback_entry_name, callback_handle_clone_shim_name,
            callback_handle_completion_entry_name, callback_handle_method_shim_name,
            callback_handle_release_shim_name, closure_entry_name, completion_shim_name,
            continuation_entry_name, free_buf_shim_name, init_shim_name, method_args_words,
            parameter_words, render_c_callback_handle_shim, render_c_direct_batch, render_c_shim,
            shim_name, shim_prefix, stream_batch_shim_name, validate_callback_completion_invoker,
            validate_callback_handle_completion, validate_callback_method,
            validate_closure_registration, validate_method,
        },
        jni::{
            ByteSlots, CallbackCompletionInvoker, CallbackCompletionPayload,
            CallbackCompletionPayloadValue, ClosureRegistration, JniType, JvmMethodReturn,
            NativeMethod, NativeParameter, NativeParameterKind, NativeReturn, UpcallArgument,
            UpcallKind,
        },
    },
    core::{Error, Result},
    target::java::{
        JavaVersion, bridge::JavaBridge, primitive::Primitive,
        render::native::Method as NativeJavaMethod, syntax::Identifier,
    },
};

#[derive(Default)]
pub(crate) struct StaticJavaCode {
    pub native_methods: Vec<String>,
    pub static_calls: Vec<String>,
    pub ensure_initialized: String,
}

pub(crate) fn render_static_java(
    library: &str,
    bridge: &dyn JavaBridge,
    version: JavaVersion,
) -> Result<StaticJavaCode> {
    let mut code = StaticJavaCode::default();
    for method in bridge.native_methods() {
        if render_c_shim(library, method).is_err() {
            continue;
        }
        let body = render_native_body(library, method, version)?;
        let java_method = NativeJavaMethod::from_contract(method, version)?;
        code.native_methods
            .push(java_method.render_static_native_body(&body)?);
        let shim = shim_name(library, method.c_function().name());
        code.static_calls
            .push(NativeJavaMethod::render_static_uniform_declaration(&shim));
    }
    let prefix = shim_prefix(library);
    let init = init_shim_name(library);
    code.static_calls.push(format!(
        "    @org.graalvm.nativeimage.c.function.CFunction(\"{init}\") static native void {init}(org.graalvm.nativeimage.Isolate isolate);"
    ));
    code.ensure_initialized = format!(
        "    static {{\n        ensureInitialized();\n    }}\n\n    static void ensureInitialized() {{\n        StaticCalls.{init}(org.graalvm.nativeimage.CurrentIsolate.getIsolate());\n    }}"
    );
    let buf_from_bytes = format!("{prefix}_buf_from_bytes");
    let callback_error_buf = format!("{prefix}_callback_error_buf");
    code.static_calls.push(format!(
        "    @org.graalvm.nativeimage.c.function.CFunction(\"{buf_from_bytes}\") static native void {buf_from_bytes}(org.graalvm.nativeimage.c.type.CCharPointer data, long length, org.graalvm.nativeimage.c.type.CCharPointer out);"
    ));
    code.static_calls.push(format!(
        "    @org.graalvm.nativeimage.c.function.CFunction(\"{callback_error_buf}\") static native void {callback_error_buf}(org.graalvm.nativeimage.c.type.CCharPointer data, long length, org.graalvm.nativeimage.c.type.CCharPointer out);"
    ));
    let free = free_buf_shim_name(library);
    code.static_calls
        .push(NativeJavaMethod::render_static_typed_declaration(
            &free,
            "long pointer, long length, long capacity, long align",
        ));
    code.native_methods
        .push(render_encode_buffer_helper(&buf_from_bytes));
    if needs_callback_error_helper(bridge) {
        code.native_methods.push(render_callback_error_helper(
            &buf_from_bytes,
            &callback_error_buf,
        ));
    }

    render_builtins(library, &mut code)?;
    render_upcall_entries(library, bridge, version, &mut code)?;
    render_completion_natives(library, bridge, version, &mut code)?;
    render_direct_batches(library, bridge, version, &mut code)?;
    render_callback_handle_natives(library, bridge, version, &mut code)?;
    Ok(code)
}

fn render_callback_handle_natives(
    library: &str,
    bridge: &dyn JavaBridge,
    version: JavaVersion,
    code: &mut StaticJavaCode,
) -> Result<()> {
    let free = free_buf_shim_name(library);
    let free_lambda = format!(
        "(boltffiPtr, boltffiLen, boltffiCap, boltffiAlign) -> StaticCalls.{free}(boltffiPtr, boltffiLen, boltffiCap, boltffiAlign)"
    );
    for registration in bridge.callbacks() {
        for method in registration.handle_methods() {
            if render_c_callback_handle_shim(library, method).is_err() {
                continue;
            }
            let shim = callback_handle_method_shim_name(library, method.method().as_str());
            let body = render_callback_handle_body(library, method, &shim, &free_lambda, version)?;
            let java_method = NativeJavaMethod::from_callback_handle_method(method, version)?;
            code.native_methods
                .push(java_method.render_static_native_body(&body)?);
            code.static_calls
                .push(NativeJavaMethod::render_static_uniform_declaration(&shim));
        }
    }
    if let Some(lifecycle) = bridge.callback_handle_lifecycle() {
        let methods = NativeJavaMethod::from_callback_handle_lifecycle(lifecycle, version)?;
        let clone_shim = callback_handle_clone_shim_name(library);
        let release_shim = callback_handle_release_shim_name(library);
        for (index, method) in methods.into_iter().enumerate() {
            if index == 0 {
                code.native_methods
                    .push(method.render_static_native_body(&[format!(
                        "return StaticCalls.{clone_shim}(handle);"
                    )])?);
                code.static_calls.push(format!(
                    "    @org.graalvm.nativeimage.c.function.CFunction(\"{clone_shim}\") static native long {clone_shim}(long handle);"
                ));
            } else {
                code.native_methods
                    .push(method.render_static_native_body(&[format!(
                        "StaticCalls.{release_shim}(handle);"
                    )])?);
                code.static_calls.push(format!(
                    "    @org.graalvm.nativeimage.c.function.CFunction(\"{release_shim}\") static native void {release_shim}(long handle);"
                ));
            }
        }
    }
    Ok(())
}

fn render_callback_handle_body(
    library: &str,
    method: &crate::bridge::jni::CallbackHandleMethod,
    shim: &str,
    free_lambda: &str,
    version: JavaVersion,
) -> Result<Vec<String>> {
    let _ = library;
    let mut parameter_words_total = 0usize;
    for parameter in method.parameters() {
        parameter_words_total += parameter_words(parameter);
    }
    let completion_word = 1 + parameter_words_total;
    let args_words = completion_word + usize::from(method.completion().is_some());
    let mut lines = vec![
        format!("long[] __boltffiArgs = new long[{args_words}];"),
        format!("long[] __boltffiOut = new long[{OUT_WORDS}];"),
        "java.util.ArrayList<org.graalvm.nativeimage.PinnedObject> __boltffiPins = new java.util.ArrayList<>();".to_owned(),
        "try {".to_owned(),
        "    org.graalvm.nativeimage.PinnedObject __boltffiArgsPin = org.graalvm.nativeimage.PinnedObject.create(__boltffiArgs);".to_owned(),
        "    __boltffiPins.add(__boltffiArgsPin);".to_owned(),
        "    org.graalvm.nativeimage.PinnedObject __boltffiOutPin = org.graalvm.nativeimage.PinnedObject.create(__boltffiOut);".to_owned(),
        "    __boltffiPins.add(__boltffiOutPin);".to_owned(),
    ];
    let handle_name = escape("handle", version)?;
    lines.push(format!("    __boltffiArgs[0] = {handle_name};"));
    let mut post_call = Vec::new();
    let mut word = 1usize;
    for (index, parameter) in method.parameters().iter().enumerate() {
        render_parameter(parameter, index, word, version, &mut lines, &mut post_call)?;
        word += parameter_words(parameter);
    }
    if let Some(completion) = method.completion() {
        let name = escape(completion.context().as_str(), version)?;
        lines.push(format!("    __boltffiArgs[{completion_word}] = {name};"));
    }
    lines.push(format!(
        "    StaticCalls.{shim}(BoltFfiStatic.pointer(__boltffiArgsPin), BoltFfiStatic.pointer(__boltffiOutPin));"
    ));
    for statement in post_call {
        lines.push(format!("    {statement}"));
    }
    lines.push(format!(
        "    if (__boltffiOut[0] == {ERROR_INVALID_CALLBACK}L) throw new RuntimeException(\"BoltFFI callback handle was null or invalid\");"
    ));
    let mut result_lines = Vec::new();
    render_result(method.returns(), free_lambda, &mut result_lines)?;
    for line in result_lines {
        lines.push(format!("    {line}"));
    }
    lines.push("} finally {".to_owned());
    lines.push("    for (org.graalvm.nativeimage.PinnedObject __boltffiPin : __boltffiPins) __boltffiPin.close();".to_owned());
    lines.push("}".to_owned());
    Ok(lines)
}

fn render_direct_batches(
    library: &str,
    bridge: &dyn JavaBridge,
    version: JavaVersion,
    code: &mut StaticJavaCode,
) -> Result<()> {
    for batch in bridge.direct_batches() {
        if render_c_direct_batch(library, batch).is_err() {
            continue;
        }
        let shim = stream_batch_shim_name(library, batch.c_function().name());
        let item_size = batch.item_size();
        let body = vec![
            "if (maxCount < 0L) throw new IllegalArgumentException(\"BoltFFI stream batch size was negative\");".to_owned(),
            format!(
                "if (maxCount != 0L && maxCount > (java.lang.Long.MAX_VALUE / {item_size}L)) throw new RuntimeException(\"BoltFFI stream batch allocation is too large\");"
            ),
            format!("long __boltffiByteCapacity = maxCount * {item_size}L;"),
            "if (__boltffiByteCapacity > (long) Integer.MAX_VALUE) throw new RuntimeException(\"BoltFFI stream batch allocation is too large\");".to_owned(),
            "long __boltffiBuffer = 0L;".to_owned(),
            "if (__boltffiByteCapacity != 0L) {".to_owned(),
            "    org.graalvm.nativeimage.c.type.CCharPointer __boltffiRaw = org.graalvm.nativeimage.UnmanagedMemory.malloc((int) __boltffiByteCapacity);".to_owned(),
            "    if (__boltffiRaw.isNull()) throw new RuntimeException(\"failed to allocate BoltFFI stream batch buffer\");".to_owned(),
            "    __boltffiBuffer = __boltffiRaw.rawValue();".to_owned(),
            "}".to_owned(),
            "try {".to_owned(),
            "    long[] __boltffiArgs = new long[3];".to_owned(),
            "    long[] __boltffiOut = new long[8];".to_owned(),
            "    java.util.ArrayList<org.graalvm.nativeimage.PinnedObject> __boltffiPins = new java.util.ArrayList<>();".to_owned(),
            "    try {".to_owned(),
            "        org.graalvm.nativeimage.PinnedObject __boltffiArgsPin = org.graalvm.nativeimage.PinnedObject.create(__boltffiArgs);".to_owned(),
            "        __boltffiPins.add(__boltffiArgsPin);".to_owned(),
            "        org.graalvm.nativeimage.PinnedObject __boltffiOutPin = org.graalvm.nativeimage.PinnedObject.create(__boltffiOut);".to_owned(),
            "        __boltffiPins.add(__boltffiOutPin);".to_owned(),
            "        __boltffiArgs[0] = subscription;".to_owned(),
            "        __boltffiArgs[1] = maxCount;".to_owned(),
            "        __boltffiArgs[2] = __boltffiBuffer;".to_owned(),
            format!("        StaticCalls.{shim}(BoltFfiStatic.pointer(__boltffiArgsPin), BoltFfiStatic.pointer(__boltffiOutPin));"),
            format!("        if (__boltffiOut[0] == {ERROR_STREAM_OVERFLOW}L) throw new RuntimeException(\"BoltFFI stream returned more items than requested\");"),
            "        long __boltffiCount = __boltffiOut[1];".to_owned(),
            format!("        long __boltffiByteLen = __boltffiCount * {item_size}L;"),
            "        return BoltFfiStatic.readNativeBytes(__boltffiBuffer, __boltffiByteLen);".to_owned(),
            "    } finally {".to_owned(),
            "        for (org.graalvm.nativeimage.PinnedObject __boltffiPin : __boltffiPins) __boltffiPin.close();".to_owned(),
            "    }".to_owned(),
            "} finally {".to_owned(),
            "    if (__boltffiBuffer != 0L) org.graalvm.nativeimage.UnmanagedMemory.free(org.graalvm.word.WordFactory.pointer(__boltffiBuffer));".to_owned(),
            "}".to_owned(),
        ];
        let java_method = NativeJavaMethod::from_direct_stream_batch(batch, version)?;
        code.native_methods
            .push(java_method.render_static_native_body(&body)?);
        code.static_calls
            .push(NativeJavaMethod::render_static_uniform_declaration(&shim));
    }
    Ok(())
}

fn render_completion_natives(
    library: &str,
    bridge: &dyn JavaBridge,
    version: JavaVersion,
    code: &mut StaticJavaCode,
) -> Result<()> {
    for invoker in bridge.callback_completions() {
        if validate_callback_completion_invoker(library, invoker).is_err() {
            continue;
        }
        let methods = NativeJavaMethod::from_callback_completion(invoker, version)?;
        let mut methods = methods.into_iter();
        let success = methods.next().ok_or(Error::UnsupportedTarget {
            target: "java-graalvm",
            shape: "callback completion invoker has no success method",
        })?;
        let failure = methods.next().ok_or(Error::UnsupportedTarget {
            target: "java-graalvm",
            shape: "callback completion invoker has no failure method",
        })?;
        let success_shim = completion_shim_name(library, invoker.success_method().as_str());
        let success_body = render_completion_success_body(invoker, &success_shim)?;
        code.native_methods
            .push(success.render_static_native_body(&success_body)?);
        code.static_calls
            .push(NativeJavaMethod::render_static_uniform_declaration(
                &success_shim,
            ));
        let failure_shim = completion_shim_name(library, invoker.failure_method().as_str());
        let failure_body = render_completion_failure_body(invoker, &failure_shim);
        code.native_methods
            .push(failure.render_static_native_body(&failure_body)?);
        code.static_calls
            .push(NativeJavaMethod::render_static_uniform_declaration(
                &failure_shim,
            ));
    }
    Ok(())
}

fn completion_payload_words(payload: &CallbackCompletionPayload) -> usize {
    match payload.value() {
        CallbackCompletionPayloadValue::Scalar(_)
        | CallbackCompletionPayloadValue::CallbackHandle => 1,
        CallbackCompletionPayloadValue::Option(_)
        | CallbackCompletionPayloadValue::Bytes
        | CallbackCompletionPayloadValue::Record => 2,
    }
}

fn render_completion_success_body(
    invoker: &CallbackCompletionInvoker,
    shim: &str,
) -> Result<Vec<String>> {
    let payload = invoker.payload();
    let args_words = 2 + payload.map(completion_payload_words).unwrap_or(0);
    let mut lines = vec![
        format!("long[] __boltffiArgs = new long[{args_words}];"),
        "long[] __boltffiOut = new long[8];".to_owned(),
        "java.util.ArrayList<org.graalvm.nativeimage.PinnedObject> __boltffiPins = new java.util.ArrayList<>();".to_owned(),
        "try {".to_owned(),
        "    org.graalvm.nativeimage.PinnedObject __boltffiArgsPin = org.graalvm.nativeimage.PinnedObject.create(__boltffiArgs);".to_owned(),
        "    __boltffiPins.add(__boltffiArgsPin);".to_owned(),
        "    org.graalvm.nativeimage.PinnedObject __boltffiOutPin = org.graalvm.nativeimage.PinnedObject.create(__boltffiOut);".to_owned(),
        "    __boltffiPins.add(__boltffiOutPin);".to_owned(),
        "    __boltffiArgs[0] = callback;".to_owned(),
        "    __boltffiArgs[1] = context;".to_owned(),
    ];
    if let Some(payload) = payload {
        match payload.value() {
            CallbackCompletionPayloadValue::Scalar(jni) => {
                lines.push(format!(
                    "    __boltffiArgs[2] = {};",
                    encode_java_scalar("result", jni)
                ));
            }
            CallbackCompletionPayloadValue::Option(element) => {
                lines.push("    if (result != null) {".to_owned());
                lines.push("        __boltffiArgs[2] = 1L;".to_owned());
                lines.push(format!(
                    "        __boltffiArgs[3] = {};",
                    encode_java_scalar("result[0]", element)
                ));
                lines.push("    }".to_owned());
            }
            CallbackCompletionPayloadValue::Bytes | CallbackCompletionPayloadValue::Record => {
                lines.push(
                    "    if (result == null) throw new RuntimeException(\"BoltFFI byte array return was null\");"
                        .to_owned(),
                );
                lines.push("    if (result.length != 0) {".to_owned());
                lines.push(
                    "        org.graalvm.nativeimage.PinnedObject __boltffiResultPin = org.graalvm.nativeimage.PinnedObject.create(result);"
                        .to_owned(),
                );
                lines.push("        __boltffiPins.add(__boltffiResultPin);".to_owned());
                lines.push(
                    "        __boltffiArgs[2] = BoltFfiStatic.address(__boltffiResultPin);"
                        .to_owned(),
                );
                lines.push("    } else {".to_owned());
                lines.push("        __boltffiArgs[2] = 0L;".to_owned());
                lines.push("    }".to_owned());
                lines.push("    __boltffiArgs[3] = (long) result.length;".to_owned());
            }
            CallbackCompletionPayloadValue::CallbackHandle => {
                lines.push("    __boltffiArgs[2] = result;".to_owned());
            }
        }
    }
    lines.push(format!(
        "    StaticCalls.{shim}(BoltFfiStatic.pointer(__boltffiArgsPin), BoltFfiStatic.pointer(__boltffiOutPin));"
    ));
    lines.push("} finally {".to_owned());
    lines.push("    for (org.graalvm.nativeimage.PinnedObject __boltffiPin : __boltffiPins) __boltffiPin.close();".to_owned());
    lines.push("}".to_owned());
    Ok(lines)
}

fn render_completion_failure_body(invoker: &CallbackCompletionInvoker, shim: &str) -> Vec<String> {
    let needs_error = invoker.fallible().is_some()
        || invoker
            .payload()
            .is_some_and(CallbackCompletionPayload::is_bytes);
    let mut lines = vec![
        "long[] __boltffiArgs = new long[6];".to_owned(),
        "long[] __boltffiOut = new long[8];".to_owned(),
        "java.util.ArrayList<org.graalvm.nativeimage.PinnedObject> __boltffiPins = new java.util.ArrayList<>();".to_owned(),
        "try {".to_owned(),
        "    org.graalvm.nativeimage.PinnedObject __boltffiArgsPin = org.graalvm.nativeimage.PinnedObject.create(__boltffiArgs);".to_owned(),
        "    __boltffiPins.add(__boltffiArgsPin);".to_owned(),
        "    org.graalvm.nativeimage.PinnedObject __boltffiOutPin = org.graalvm.nativeimage.PinnedObject.create(__boltffiOut);".to_owned(),
        "    __boltffiPins.add(__boltffiOutPin);".to_owned(),
        "    __boltffiArgs[0] = callback;".to_owned(),
        "    __boltffiArgs[1] = context;".to_owned(),
    ];
    if needs_error {
        lines.push(
            "    long[] __boltffiErrorFields = __boltffiCallbackError(exception);".to_owned(),
        );
        lines.push("    __boltffiArgs[2] = __boltffiErrorFields[0];".to_owned());
        lines.push("    __boltffiArgs[3] = __boltffiErrorFields[1];".to_owned());
        lines.push("    __boltffiArgs[4] = __boltffiErrorFields[2];".to_owned());
        lines.push("    __boltffiArgs[5] = __boltffiErrorFields[3];".to_owned());
    }
    lines.push(format!(
        "    StaticCalls.{shim}(BoltFfiStatic.pointer(__boltffiArgsPin), BoltFfiStatic.pointer(__boltffiOutPin));"
    ));
    lines.push("} finally {".to_owned());
    lines.push("    for (org.graalvm.nativeimage.PinnedObject __boltffiPin : __boltffiPins) __boltffiPin.close();".to_owned());
    lines.push("}".to_owned());
    lines
}

fn needs_callback_error_helper(bridge: &dyn JavaBridge) -> bool {
    bridge.callbacks().iter().any(|registration| {
        registration
            .methods()
            .iter()
            .any(|method| method.fallible().is_some())
    }) || bridge
        .closures()
        .iter()
        .any(|closure| closure.fallible().is_some())
        || bridge.callback_completions().iter().any(|invoker| {
            invoker.fallible().is_some()
                || invoker.payload().is_some_and(|payload| payload.is_bytes())
        })
}

fn render_encode_buffer_helper(shim: &str) -> String {
    format!(
        r#"    private static long[] __boltffiEncodeBuffer(byte[] bytes) {{
        return BoltFfiStatic.encodeBuffer(bytes, (data, length, out) -> StaticCalls.{shim}(data, length, out));
    }}"#
    )
}

fn render_callback_error_helper(buf_from_bytes: &str, callback_error_buf: &str) -> String {
    format!(
        r#"    private static long[] __boltffiCallbackError(Throwable error) {{
        if (error instanceof BoltFfiErrorBufferException) {{
            byte[] bytes = ((BoltFfiErrorBufferException) error).bytes();
            return BoltFfiStatic.encodeBuffer(bytes, (data, length, out) -> StaticCalls.{buf_from_bytes}(data, length, out));
        }}
        byte[] message;
        try {{
            message = error == null
                ? new byte[0]
                : error.toString().getBytes(java.nio.charset.StandardCharsets.UTF_8);
        }} catch (Throwable ignored) {{
            message = "foreign callback failed".getBytes(java.nio.charset.StandardCharsets.UTF_8);
        }}
        return BoltFfiStatic.encodeBuffer(message, (data, length, out) -> StaticCalls.{callback_error_buf}(data, length, out));
    }}"#
    )
}

fn render_builtins(library: &str, code: &mut StaticJavaCode) -> Result<()> {
    let get_thread = builtin_entry_name(library, "get_current_thread");
    let attach_thread = builtin_entry_name(library, "attach_thread");
    let detach_thread = builtin_entry_name(library, "detach_thread");
    code.native_methods.push(format!(
        r#"    @org.graalvm.nativeimage.c.function.CEntryPoint(name = "{get_thread}", builtin = org.graalvm.nativeimage.c.function.CEntryPoint.Builtin.GET_CURRENT_THREAD)
    private static native org.graalvm.nativeimage.IsolateThread __boltffiGetCurrentThread(org.graalvm.nativeimage.Isolate isolate);

    @org.graalvm.nativeimage.c.function.CEntryPoint(name = "{attach_thread}", builtin = org.graalvm.nativeimage.c.function.CEntryPoint.Builtin.ATTACH_THREAD)
    private static native org.graalvm.nativeimage.IsolateThread __boltffiAttachThread(org.graalvm.nativeimage.Isolate isolate);

    @org.graalvm.nativeimage.c.function.CEntryPoint(name = "{detach_thread}", builtin = org.graalvm.nativeimage.c.function.CEntryPoint.Builtin.DETACH_THREAD)
    private static native int __boltffiDetachThread(org.graalvm.nativeimage.IsolateThread thread);"#
    ));
    Ok(())
}

fn render_upcall_entries(
    library: &str,
    bridge: &dyn JavaBridge,
    version: JavaVersion,
    code: &mut StaticJavaCode,
) -> Result<()> {
    for registration in bridge.callbacks() {
        let class = registration.class().class_name();
        let free_entry = callback_entry_name(library, registration, "free");
        code.native_methods.push(render_entrypoint(
            &free_entry,
            &[
                "long __boltffiHandle = BoltFfiStatic.readWord(__boltffiArgsPtr, 0);".to_owned(),
                format!("{class}.free(__boltffiHandle);"),
            ],
        ));
        let clone_entry = callback_entry_name(library, registration, "clone");
        code.native_methods.push(render_entrypoint(
            &clone_entry,
            &[
                "long __boltffiHandle = BoltFfiStatic.readWord(__boltffiArgsPtr, 0);".to_owned(),
                format!("long __boltffiClone = {class}.clone(__boltffiHandle);"),
                "BoltFfiStatic.writeWord(__boltffiOutPtr, 0, __boltffiClone);".to_owned(),
            ],
        ));
        for method in registration.methods() {
            if validate_callback_method(method).is_err() {
                continue;
            }
            let entry = callback_entry_name(library, registration, method.method().as_str());
            let body = render_upcall_slot_body(
                class,
                method.method().as_str(),
                method.arguments(),
                0,
                method.returns(),
                method.fallible().is_some(),
                method.transfers_classes(),
                version,
                false,
            )?;
            code.native_methods.push(render_entrypoint(&entry, &body));
        }
        for method in registration.handle_methods() {
            if let Some(completion) = method.completion() {
                if validate_callback_handle_completion(library, registration, method).is_err() {
                    continue;
                }
                let entry = callback_handle_completion_entry_name(
                    library,
                    registration,
                    method.slot().as_str(),
                );
                let body = render_callback_handle_completion_body(class, completion, library)?;
                code.native_methods.push(render_entrypoint(&entry, &body));
            }
        }
    }
    for closure in bridge.closures() {
        if validate_closure_registration(closure).is_err() {
            continue;
        }
        let class = closure.class().class_name();
        let call_entry = closure_entry_name(library, closure, "call");
        let body = render_closure_call_body(class, closure, version)?;
        code.native_methods
            .push(render_entrypoint(&call_entry, &body));
        let free_entry = closure_entry_name(library, closure, "free");
        code.native_methods.push(render_entrypoint(
            &free_entry,
            &[
                "long __boltffiHandle = BoltFfiStatic.readWord(__boltffiArgsPtr, 0);".to_owned(),
                format!("{class}.free(__boltffiHandle);"),
            ],
        ));
    }
    if bridge.native_methods().iter().any(|method| {
        method
            .parameters()
            .iter()
            .any(|parameter| matches!(parameter.kind(), NativeParameterKind::Continuation(_)))
    }) {
        let entry = continuation_entry_name(library);
        code.native_methods.push(render_entrypoint(
            &entry,
            &[
                "long __boltffiHandle = BoltFfiStatic.readWord(__boltffiArgsPtr, 0);".to_owned(),
                "byte __boltffiResult = (byte) BoltFfiStatic.readWord(__boltffiArgsPtr, 1);"
                    .to_owned(),
                "boltffiFutureContinuationCallback(__boltffiHandle, __boltffiResult);".to_owned(),
            ],
        ));
    }
    Ok(())
}

fn render_entrypoint(entry: &str, body: &[String]) -> String {
    let method_name = format!("__boltffiEntry_{entry}");
    let body = body
        .iter()
        .map(|line| format!("        {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        r#"    @org.graalvm.nativeimage.c.function.CEntryPoint(name = "{entry}")
    private static void {method_name}(
        org.graalvm.nativeimage.IsolateThread __boltffiThread,
        long __boltffiArgsPtr,
        long __boltffiOutPtr
    ) {{
{body}
    }}"#
    )
}

fn render_callback_handle_completion_body(
    class: &str,
    completion: &crate::bridge::jni::CallbackHandleCompletion,
    library: &str,
) -> Result<Vec<String>> {
    let success = completion.success_method().as_str();
    let failure = completion.failure_method().as_str();
    let mut lines = vec![
        "long __boltffiContext = BoltFfiStatic.readWord(__boltffiArgsPtr, 0);".to_owned(),
        "boolean __boltffiFailed = BoltFfiStatic.readWord(__boltffiArgsPtr, 1) != 0L;".to_owned(),
        "try {".to_owned(),
        "    if (__boltffiFailed) {".to_owned(),
        format!("        {class}.{failure}(__boltffiContext);"),
        "        return;".to_owned(),
        "    }".to_owned(),
    ];
    let call = match completion.payload() {
        None => format!("{class}.{success}(__boltffiContext);"),
        Some(payload) => match payload.value() {
            CallbackCompletionPayloadValue::Scalar(jni) => {
                let ty = primitive_name(jni);
                let value = decode_java_scalar("BoltFfiStatic.readWord(__boltffiArgsPtr, 2)", jni);
                lines.push(format!("    {ty} __boltffiResult = {value};"));
                format!("{class}.{success}(__boltffiContext, __boltffiResult);")
            }
            CallbackCompletionPayloadValue::Option(element) => {
                let primitive = primitive_name(element);
                let value =
                    decode_java_scalar("BoltFfiStatic.readWord(__boltffiArgsPtr, 3)", element);
                lines.push(format!("    {primitive}[] __boltffiResult = null;"));
                lines.push(
                    "    if (BoltFfiStatic.readWord(__boltffiArgsPtr, 2) != 0L) {".to_owned(),
                );
                lines.push(format!(
                    "        __boltffiResult = new {primitive}[] {{ {value} }};"
                ));
                lines.push("    }".to_owned());
                format!("{class}.{success}(__boltffiContext, __boltffiResult);")
            }
            CallbackCompletionPayloadValue::Bytes => {
                let free = free_buf_shim_name(library);
                lines.push(
                    "    long __boltffiPointer = BoltFfiStatic.readWord(__boltffiArgsPtr, 2);"
                        .to_owned(),
                );
                lines.push(
                    "    long __boltffiLength = BoltFfiStatic.readWord(__boltffiArgsPtr, 3);"
                        .to_owned(),
                );
                lines.push(
                    "    long __boltffiCapacity = BoltFfiStatic.readWord(__boltffiArgsPtr, 4);"
                        .to_owned(),
                );
                lines.push(
                    "    long __boltffiAlign = BoltFfiStatic.readWord(__boltffiArgsPtr, 5);"
                        .to_owned(),
                );
                lines.push(format!(
                    "    byte[] __boltffiResult = BoltFfiStatic.readBuffer(__boltffiPointer, __boltffiLength, __boltffiCapacity, __boltffiAlign, (p, l, c, a) -> StaticCalls.{free}(p, l, c, a));"
                ));
                format!("{class}.{success}(__boltffiContext, __boltffiResult);")
            }
            CallbackCompletionPayloadValue::Record => {
                lines.push(
                    "    long __boltffiPointer = BoltFfiStatic.readWord(__boltffiArgsPtr, 2);"
                        .to_owned(),
                );
                lines.push(
                    "    long __boltffiLength = BoltFfiStatic.readWord(__boltffiArgsPtr, 3);"
                        .to_owned(),
                );
                lines.push("    byte[] __boltffiResult = BoltFfiStatic.readNativeBytes(__boltffiPointer, __boltffiLength);".to_owned());
                format!("{class}.{success}(__boltffiContext, __boltffiResult);")
            }
            CallbackCompletionPayloadValue::CallbackHandle => {
                lines.push(
                    "    long __boltffiResult = BoltFfiStatic.readWord(__boltffiArgsPtr, 2);"
                        .to_owned(),
                );
                format!("{class}.{success}(__boltffiContext, __boltffiResult);")
            }
        },
    };
    lines.push(format!("    {call}"));
    lines.push("} catch (Throwable __boltffiFailure) {".to_owned());
    lines.push("    if (!__boltffiFailed) {".to_owned());
    lines.push("        try {".to_owned());
    lines.push(format!("            {class}.{failure}(__boltffiContext);"));
    lines.push("        } catch (Throwable ignored) {}".to_owned());
    lines.push("    }".to_owned());
    lines.push("}".to_owned());
    Ok(lines)
}

fn render_closure_call_body(
    class: &str,
    closure: &ClosureRegistration,
    version: JavaVersion,
) -> Result<Vec<String>> {
    let mut statements = Vec::new();
    let mut arguments = Vec::new();
    statements
        .push("long __boltffiHandle = BoltFfiStatic.readWord(__boltffiArgsPtr, 0);".to_owned());
    arguments.push("__boltffiHandle".to_owned());
    let mut word = 1usize;
    let mut local_index = 0usize;
    convert_upcall_arguments(
        closure.arguments(),
        &mut word,
        &mut local_index,
        &mut statements,
        &mut arguments,
        version,
    )?;
    render_upcall_call_body(
        class,
        "call",
        statements,
        arguments,
        closure.returns(),
        closure.fallible().is_some(),
        false,
        version,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_upcall_slot_body(
    class: &str,
    method: &str,
    arguments_spec: &[UpcallArgument],
    start_word: usize,
    returns: &JvmMethodReturn,
    fallible: bool,
    transfers_classes: bool,
    version: JavaVersion,
    _closure: bool,
) -> Result<Vec<String>> {
    let mut statements = Vec::new();
    let mut arguments = Vec::new();
    let mut word = start_word;
    let mut local_index = 0usize;
    convert_upcall_arguments(
        arguments_spec,
        &mut word,
        &mut local_index,
        &mut statements,
        &mut arguments,
        version,
    )?;
    render_upcall_call_body(
        class,
        method,
        statements,
        arguments,
        returns,
        fallible,
        transfers_classes,
        version,
    )
}

fn convert_upcall_arguments(
    arguments_spec: &[UpcallArgument],
    word: &mut usize,
    local_index: &mut usize,
    statements: &mut Vec<String>,
    arguments: &mut Vec<String>,
    version: JavaVersion,
) -> Result<()> {
    for argument in arguments_spec {
        let index = *local_index;
        *local_index += 1;
        match argument.kind() {
            UpcallKind::Scalar(jni_type) => {
                let name = format!("__boltffiArg{index}");
                let ty = primitive_name(*jni_type);
                let word_expr = format!("BoltFfiStatic.readWord(__boltffiArgsPtr, {})", *word);
                statements.push(format!(
                    "{ty} {name} = {};",
                    decode_java_scalar(&word_expr, *jni_type)
                ));
                arguments.push(name);
                *word += 1;
            }
            UpcallKind::Bytes { .. } => {
                let pointer = format!("__boltffiPointer{index}");
                let length = format!("__boltffiLength{index}");
                let name = format!("__boltffiArg{index}");
                statements.push(format!(
                    "long {pointer} = BoltFfiStatic.readWord(__boltffiArgsPtr, {});",
                    *word
                ));
                statements.push(format!(
                    "long {length} = BoltFfiStatic.readWord(__boltffiArgsPtr, {});",
                    *word + 1
                ));
                statements.push(format!(
                    "byte[] {name} = BoltFfiStatic.readNativeBytes({pointer}, {length});"
                ));
                arguments.push(name);
                *word += 2;
            }
            UpcallKind::Vector { vector, .. } => {
                let pointer = format!("__boltffiPointer{index}");
                let length = format!("__boltffiLength{index}");
                let name = format!("__boltffiArg{index}");
                statements.push(format!(
                    "long {pointer} = BoltFfiStatic.readWord(__boltffiArgsPtr, {});",
                    *word
                ));
                statements.push(format!(
                    "long {length} = BoltFfiStatic.readWord(__boltffiArgsPtr, {});",
                    *word + 1
                ));
                let jni = vector.jni_type();
                statements.push(format!(
                    "{} {name} = {};",
                    java_array_type(jni),
                    read_native_array(jni, &pointer, &length)
                ));
                arguments.push(name);
                *word += 2;
            }
            UpcallKind::Record { .. } => {
                let pointer = format!("__boltffiPointer{index}");
                let length = format!("__boltffiLength{index}");
                let name = format!("__boltffiArg{index}");
                statements.push(format!(
                    "long {pointer} = BoltFfiStatic.readWord(__boltffiArgsPtr, {});",
                    *word
                ));
                statements.push(format!(
                    "long {length} = BoltFfiStatic.readWord(__boltffiArgsPtr, {});",
                    *word + 1
                ));
                statements.push(format!(
                    "byte[] {name} = BoltFfiStatic.readNativeBytes({pointer}, {length});"
                ));
                arguments.push(name);
                *word += 2;
            }
            UpcallKind::Option { option, .. } => {
                let present = format!("__boltffiPresent{index}");
                let value_word = format!("__boltffiValueWord{index}");
                let name = format!("__boltffiArg{index}");
                let element = option.element();
                let primitive = primitive_name(element);
                statements.push(format!(
                    "boolean {present} = BoltFfiStatic.readWord(__boltffiArgsPtr, {}) != 0L;",
                    *word
                ));
                statements.push(format!(
                    "long {value_word} = BoltFfiStatic.readWord(__boltffiArgsPtr, {});",
                    *word + 1
                ));
                statements.push(format!("{primitive}[] {name} = null;"));
                statements.push(format!("if ({present}) {{"));
                statements.push(format!(
                    "    {name} = new {primitive}[] {{ {} }};",
                    decode_java_scalar(&value_word, element)
                ));
                statements.push("}".to_owned());
                arguments.push(name);
                *word += 2;
            }
            UpcallKind::Callback { .. } => {
                let name = format!("__boltffiArg{index}");
                statements.push(format!(
                    "long {name} = BoltFfiStatic.readWord(__boltffiArgsPtr, {});",
                    *word
                ));
                arguments.push(name);
                *word += 1;
            }
            UpcallKind::Closure { .. } => {
                return Err(Error::UnsupportedTarget {
                    target: "java-graalvm",
                    shape: "closure callback arguments are not supported by the Java target",
                });
            }
            UpcallKind::Completion(_) => {
                let callback = format!("__boltffiArg{index}");
                let context = format!("__boltffiArg{}", index + 1);
                statements.push(format!(
                    "long {callback} = BoltFfiStatic.readWord(__boltffiArgsPtr, {});",
                    *word
                ));
                statements.push(format!(
                    "long {context} = BoltFfiStatic.readWord(__boltffiArgsPtr, {});",
                    *word + 1
                ));
                arguments.push(callback);
                arguments.push(context);
                *local_index += 1;
                *word += 2;
            }
        }
    }
    let _ = version;
    Ok(())
}

fn java_array_type(jni: JniType) -> String {
    format!("{}[]", primitive_name(jni))
}

fn read_native_array(jni: JniType, pointer: &str, length: &str) -> String {
    let method = match jni {
        JniType::Boolean => "readNativeBooleans",
        JniType::Byte => "readNativeBytes",
        JniType::Short => "readNativeShorts",
        JniType::Int => "readNativeInts",
        JniType::Long => "readNativeLongs",
        JniType::Float => "readNativeFloats",
        JniType::Double => "readNativeDoubles",
    };
    format!("BoltFfiStatic.{method}({pointer}, (int) {length})")
}

#[allow(clippy::too_many_arguments)]
fn render_upcall_call_body(
    class: &str,
    method: &str,
    mut statements: Vec<String>,
    arguments: Vec<String>,
    returns: &JvmMethodReturn,
    fallible: bool,
    transfers_classes: bool,
    _version: JavaVersion,
) -> Result<Vec<String>> {
    let return_type = java_jvm_return_type(returns)?;
    let mut call_args = arguments;
    let mut lines = Vec::new();
    lines.append(&mut statements);
    if transfers_classes {
        lines.push(
            "java.nio.ByteBuffer __boltffiClassDelivery = java.nio.ByteBuffer.allocateDirect(1);"
                .to_owned(),
        );
        call_args.push("__boltffiClassDelivery".to_owned());
    }
    lines.push("try {".to_owned());
    let call = format!("{class}.{method}({})", call_args.join(", "));
    let mut success = Vec::new();
    if matches!(returns, JvmMethodReturn::Void { .. }) {
        success.push(format!("    {call};"));
    } else {
        success.push(format!("    {return_type} __boltffiResult = {call};"));
        write_java_success(returns, "__boltffiResult", &mut success)?;
    }
    if transfers_classes {
        success.push(
            "    BoltFfiStatic.writeWord(__boltffiOutPtr, 0, __boltffiClassDelivery.get(0) != 0 ? 2L : 0L);"
                .to_owned(),
        );
    } else {
        success.push("    BoltFfiStatic.writeWord(__boltffiOutPtr, 0, 0L);".to_owned());
    }
    lines.extend(success);
    lines.push("} catch (Throwable __boltffiFailure) {".to_owned());
    if transfers_classes {
        lines.push(
            "    BoltFfiStatic.writeWord(__boltffiOutPtr, 0, 1L | (__boltffiClassDelivery.get(0) != 0 ? 2L : 0L));"
                .to_owned(),
        );
    } else {
        lines.push("    BoltFfiStatic.writeWord(__boltffiOutPtr, 0, 1L);".to_owned());
    }
    if fallible {
        lines.push(
            "    long[] __boltffiErrorFields = __boltffiCallbackError(__boltffiFailure);"
                .to_owned(),
        );
        lines.push(
            "    BoltFfiStatic.writeWord(__boltffiOutPtr, 4, __boltffiErrorFields[0]);".to_owned(),
        );
        lines.push(
            "    BoltFfiStatic.writeWord(__boltffiOutPtr, 5, __boltffiErrorFields[1]);".to_owned(),
        );
        lines.push(
            "    BoltFfiStatic.writeWord(__boltffiOutPtr, 6, __boltffiErrorFields[2]);".to_owned(),
        );
        lines.push(
            "    BoltFfiStatic.writeWord(__boltffiOutPtr, 7, __boltffiErrorFields[3]);".to_owned(),
        );
    }
    lines.push("}".to_owned());
    Ok(lines)
}

fn java_jvm_return_type(returns: &JvmMethodReturn) -> Result<String> {
    Ok(match returns {
        JvmMethodReturn::Void { .. } => "void".to_owned(),
        JvmMethodReturn::Value { jni_type, .. } => primitive_name(*jni_type).to_owned(),
        JvmMethodReturn::Bytes { .. } | JvmMethodReturn::Record { .. } => "byte[]".to_owned(),
        JvmMethodReturn::Option { value, .. } => java_array_type(value.element()),
        JvmMethodReturn::CallbackHandle { .. } => "long".to_owned(),
        JvmMethodReturn::Closure { .. } => {
            return Err(Error::UnsupportedTarget {
                target: "java-graalvm",
                shape: "closure returns are not supported by the Java target",
            });
        }
    })
}

fn write_java_success(
    returns: &JvmMethodReturn,
    result: &str,
    lines: &mut Vec<String>,
) -> Result<()> {
    match returns {
        JvmMethodReturn::Void { .. } => {}
        JvmMethodReturn::Value { jni_type, .. } => {
            lines.push(format!(
                "    BoltFfiStatic.writeWord(__boltffiOutPtr, 1, {});",
                encode_java_scalar(result, *jni_type)
            ));
        }
        JvmMethodReturn::Option { value, .. } => {
            let element = value.element();
            let primitive = primitive_name(element);
            lines.push(format!("    if ({result} == null) {{"));
            lines.push("        BoltFfiStatic.writeWord(__boltffiOutPtr, 1, 0L);".to_owned());
            lines.push("    } else {".to_owned());
            lines.push("        BoltFfiStatic.writeWord(__boltffiOutPtr, 1, 1L);".to_owned());
            lines.push(format!(
                "        BoltFfiStatic.writeWord(__boltffiOutPtr, 2, {});",
                encode_java_scalar(&format!("{result}[0]"), element)
            ));
            lines.push("    }".to_owned());
            let _ = primitive;
        }
        JvmMethodReturn::Bytes { .. } => {
            lines.push(format!(
                "    long[] __boltffiBuffer = __boltffiEncodeBuffer({result});"
            ));
            for index in 0..4 {
                lines.push(format!(
                    "    BoltFfiStatic.writeWord(__boltffiOutPtr, {}, __boltffiBuffer[{index}]);",
                    index + 1
                ));
            }
        }
        JvmMethodReturn::Record { .. } => {
            lines.push(format!(
                "    BoltFfiStatic.writeNativeBytes(__boltffiOutPtr + 32L, {result});"
            ));
        }
        JvmMethodReturn::CallbackHandle { .. } => {
            lines.push(format!(
                "    BoltFfiStatic.writeWord(__boltffiOutPtr, 1, {result});"
            ));
        }
        JvmMethodReturn::Closure { .. } => {
            return Err(Error::UnsupportedTarget {
                target: "java-graalvm",
                shape: "closure returns are not supported by the Java target",
            });
        }
    }
    Ok(())
}

/// One static-bridge operation that the generated Java variant cannot support.
pub(crate) struct ContractUnsupported {
    pub(crate) source_symbol: Option<SymbolId>,
    pub(crate) callback_id: Option<CallbackId>,
    pub(crate) rust_symbol: String,
    pub(crate) java_signature: String,
    pub(crate) reason: String,
}

pub(crate) fn collect_contract_unsupported(
    bridge: &dyn JavaBridge,
    library: &str,
    version: JavaVersion,
) -> Vec<ContractUnsupported> {
    let mut unsupported = Vec::new();
    for method in bridge.native_methods() {
        if let Err(reason) = render_c_shim(library, method) {
            let java_signature = NativeJavaMethod::from_contract(method, version)
                .map(|method| method.signature_for_diagnostic())
                .unwrap_or_else(|_| method.c_function().name().to_owned());
            unsupported.push(ContractUnsupported {
                source_symbol: Some(method.source_symbol()),
                callback_id: None,
                rust_symbol: method.c_function().name().to_owned(),
                java_signature,
                reason: reason.to_owned(),
            });
        }
    }
    for batch in bridge.direct_batches() {
        if let Err(reason) = render_c_direct_batch(library, batch) {
            let java_signature = NativeJavaMethod::from_direct_stream_batch(batch, version)
                .map(|method| method.signature_for_diagnostic())
                .unwrap_or_else(|_| batch.c_function().name().to_owned());
            unsupported.push(ContractUnsupported {
                source_symbol: Some(batch.source_symbol()),
                callback_id: None,
                rust_symbol: batch.c_function().name().to_owned(),
                java_signature,
                reason: reason.to_owned(),
            });
        }
    }
    for registration in bridge.callbacks() {
        for method in registration.methods() {
            if let Err(reason) = validate_callback_method(method) {
                unsupported.push(ContractUnsupported {
                    source_symbol: None,
                    callback_id: Some(registration.id()),
                    rust_symbol: method.function().as_str().to_owned(),
                    java_signature: format!(
                        "{}.{}{}",
                        registration.class().class_name(),
                        method.method().as_str(),
                        method.signature()
                    ),
                    reason: reason.to_owned(),
                });
            }
        }
        for method in registration.handle_methods() {
            if let Err(reason) = render_c_callback_handle_shim(library, method) {
                let java_signature = NativeJavaMethod::from_callback_handle_method(method, version)
                    .map(|method| method.signature_for_diagnostic())
                    .unwrap_or_else(|_| method.method().as_str().to_owned());
                unsupported.push(ContractUnsupported {
                    source_symbol: None,
                    callback_id: Some(registration.id()),
                    rust_symbol: method.method().as_str().to_owned(),
                    java_signature,
                    reason: reason.to_owned(),
                });
            } else if method.completion().is_some()
                && let Err(reason) =
                    validate_callback_handle_completion(library, registration, method)
            {
                let java_signature = NativeJavaMethod::from_callback_handle_method(method, version)
                    .map(|method| method.signature_for_diagnostic())
                    .unwrap_or_else(|_| method.method().as_str().to_owned());
                unsupported.push(ContractUnsupported {
                    source_symbol: None,
                    callback_id: Some(registration.id()),
                    rust_symbol: method.method().as_str().to_owned(),
                    java_signature,
                    reason: reason.to_owned(),
                });
            }
        }
    }
    for invoker in bridge.callback_completions() {
        if let Err(reason) = validate_callback_completion_invoker(library, invoker) {
            let java_signature = NativeJavaMethod::from_callback_completion(invoker, version)
                .ok()
                .and_then(|methods| methods.into_iter().next())
                .map(|method| method.signature_for_diagnostic())
                .unwrap_or_else(|| invoker.success_method().as_str().to_owned());
            unsupported.push(ContractUnsupported {
                source_symbol: None,
                callback_id: None,
                rust_symbol: invoker.success_method().as_str().to_owned(),
                java_signature,
                reason: reason.to_owned(),
            });
        }
    }
    for closure in bridge.closures() {
        if let Err(reason) = validate_closure_registration(closure) {
            unsupported.push(ContractUnsupported {
                source_symbol: None,
                callback_id: None,
                rust_symbol: closure.class().class_name().to_owned(),
                java_signature: format!(
                    "{}.call{}",
                    closure.class().class_name(),
                    closure.method_signature()
                ),
                reason: reason.to_owned(),
            });
        }
    }
    unsupported
}

fn escape(name: &str, version: JavaVersion) -> Result<String> {
    Identifier::escape_for(name, version).map(|identifier| identifier.as_str().to_owned())
}

fn encode_java_scalar(name: &str, jni: JniType) -> String {
    match jni {
        JniType::Boolean => format!("({name} ? 1L : 0L)"),
        JniType::Byte | JniType::Short | JniType::Int | JniType::Long => {
            format!("((long) {name})")
        }
        JniType::Float => format!("((long) Float.floatToRawIntBits({name}))"),
        JniType::Double => format!("Double.doubleToRawLongBits({name})"),
    }
}

fn decode_java_scalar(word: &str, jni: JniType) -> String {
    match jni {
        JniType::Boolean => format!("({word} != 0L)"),
        JniType::Byte => format!("(byte) {word}"),
        JniType::Short => format!("(short) {word}"),
        JniType::Int => format!("(int) {word}"),
        JniType::Long => word.to_owned(),
        JniType::Float => format!("Float.intBitsToFloat((int) {word})"),
        JniType::Double => format!("Double.longBitsToDouble({word})"),
    }
}

fn primitive_name(jni: JniType) -> &'static str {
    match Primitive::from(jni) {
        Primitive::Boolean => "boolean",
        Primitive::Byte => "byte",
        Primitive::Short => "short",
        Primitive::Int => "int",
        Primitive::Long => "long",
        Primitive::Float => "float",
        Primitive::Double => "double",
    }
}

fn render_native_body(
    library: &str,
    method: &NativeMethod,
    version: JavaVersion,
) -> Result<Vec<String>> {
    validate_method(method).map_err(|reason| Error::UnsupportedTarget {
        target: "java-graalvm",
        shape: reason,
    })?;
    let free = free_buf_shim_name(library);
    let shim = shim_name(library, method.c_function().name());
    let args_words = method_args_words(method);
    let mut lines = Vec::new();
    lines.push(format!("long[] __boltffiArgs = new long[{args_words}];"));
    lines.push(format!("long[] __boltffiOut = new long[{OUT_WORDS}];"));
    lines.push(
        "java.util.ArrayList<org.graalvm.nativeimage.PinnedObject> __boltffiPins = new java.util.ArrayList<>();"
            .to_owned(),
    );
    lines.push("try {".to_owned());
    lines.push(
        "    org.graalvm.nativeimage.PinnedObject __boltffiArgsPin = org.graalvm.nativeimage.PinnedObject.create(__boltffiArgs);"
            .to_owned(),
    );
    lines.push("    __boltffiPins.add(__boltffiArgsPin);".to_owned());
    lines.push(
        "    org.graalvm.nativeimage.PinnedObject __boltffiOutPin = org.graalvm.nativeimage.PinnedObject.create(__boltffiOut);"
            .to_owned(),
    );
    lines.push("    __boltffiPins.add(__boltffiOutPin);".to_owned());

    let mut word = 0usize;
    let mut post_call = Vec::new();
    for (index, parameter) in method.parameters().iter().enumerate() {
        render_parameter(parameter, index, word, version, &mut lines, &mut post_call)?;
        word += parameter_words(parameter);
    }
    lines.push(format!(
        "    StaticCalls.{shim}(BoltFfiStatic.pointer(__boltffiArgsPin), BoltFfiStatic.pointer(__boltffiOutPin));"
    ));
    for statement in post_call {
        lines.push(format!("    {statement}"));
    }
    let free_lambda = format!(
        "(boltffiPtr, boltffiLen, boltffiCap, boltffiAlign) -> StaticCalls.{free}(boltffiPtr, boltffiLen, boltffiCap, boltffiAlign)"
    );
    let mut result_lines = Vec::new();
    render_result(method.returns(), &free_lambda, &mut result_lines)?;
    for line in result_lines {
        lines.push(format!("    {line}"));
    }
    lines.push("} finally {".to_owned());
    lines.push(
        "    for (org.graalvm.nativeimage.PinnedObject __boltffiPin : __boltffiPins) __boltffiPin.close();"
            .to_owned(),
    );
    lines.push("}".to_owned());
    Ok(lines)
}

fn render_parameter(
    parameter: &NativeParameter,
    index: usize,
    word: usize,
    version: JavaVersion,
    lines: &mut Vec<String>,
    post_call: &mut Vec<String>,
) -> Result<()> {
    match parameter.kind() {
        NativeParameterKind::Scalar(scalar) => {
            let name = escape(parameter.name().as_str(), version)?;
            let expression = encode_java_scalar(&name, scalar.ty());
            lines.push(format!("    __boltffiArgs[{word}] = {expression};"));
        }
        NativeParameterKind::Option(option) => {
            let name = escape(option.name().as_str(), version)?;
            let element = option.value().element();
            let encoded = encode_java_scalar(&format!("{name}[0]"), element);
            lines.push(format!("    if ({name} != null) {{"));
            lines.push(format!("        __boltffiArgs[{word}] = 1L;"));
            lines.push(format!("        __boltffiArgs[{}] = {encoded};", word + 1));
            lines.push("    }".to_owned());
        }
        NativeParameterKind::Bytes(bytes) => {
            let name = escape(bytes.name().as_str(), version)?;
            let length = escape(bytes.length().as_str(), version)?;
            let copy = format!("__boltffiBytes{index}");
            let pin = format!("__boltffiBytesPin{index}");
            lines.push(format!(
                "    byte[] {copy} = BoltFfiStatic.readDirect({name}, {length});"
            ));
            lines.push(format!("    if ({copy}.length != 0) {{"));
            lines.push(format!(
                "        org.graalvm.nativeimage.PinnedObject {pin} = org.graalvm.nativeimage.PinnedObject.create({copy});"
            ));
            lines.push(format!("        __boltffiPins.add({pin});"));
            lines.push(format!(
                "        __boltffiArgs[{word}] = BoltFfiStatic.address({pin});"
            ));
            lines.push("    } else {".to_owned());
            lines.push(format!("        __boltffiArgs[{word}] = 0L;"));
            lines.push("    }".to_owned());
            lines.push(format!(
                "    __boltffiArgs[{}] = (long) {copy}.length;",
                word + 1
            ));
            if matches!(bytes.slots(), ByteSlots::SpanMut) {
                post_call.push(format!(
                    "BoltFfiStatic.writeDirect({name}, {length}, {copy});"
                ));
            }
        }
        NativeParameterKind::DirectVector(vector) => {
            let name = escape(vector.name().as_str(), version)?;
            let pin = format!("__boltffiVectorPin{index}");
            lines.push(format!(
                "    if ({name} == null) throw new IllegalArgumentException(\"BoltFFI array argument was null\");"
            ));
            lines.push(format!("    if ({name}.length != 0) {{"));
            lines.push(format!(
                "        org.graalvm.nativeimage.PinnedObject {pin} = org.graalvm.nativeimage.PinnedObject.create({name});"
            ));
            lines.push(format!("        __boltffiPins.add({pin});"));
            lines.push(format!(
                "        __boltffiArgs[{word}] = BoltFfiStatic.address({pin});"
            ));
            lines.push("    } else {".to_owned());
            lines.push(format!("        __boltffiArgs[{word}] = 0L;"));
            lines.push("    }".to_owned());
            lines.push(format!(
                "    __boltffiArgs[{}] = (long) {name}.length;",
                word + 1
            ));
        }
        NativeParameterKind::Record(record) => {
            let name = escape(record.name().as_str(), version)?;
            let copy = format!("__boltffiRecord{index}");
            let pin = format!("__boltffiRecordPin{index}");
            lines.push(format!(
                "    byte[] {copy} = BoltFfiStatic.copyDirectAll({name});"
            ));
            lines.push(format!("    if ({copy}.length != 0) {{"));
            lines.push(format!(
                "        org.graalvm.nativeimage.PinnedObject {pin} = org.graalvm.nativeimage.PinnedObject.create({copy});"
            ));
            lines.push(format!("        __boltffiPins.add({pin});"));
            lines.push(format!(
                "        __boltffiArgs[{word}] = BoltFfiStatic.address({pin});"
            ));
            lines.push("    } else {".to_owned());
            lines.push(format!("        __boltffiArgs[{word}] = 0L;"));
            lines.push("    }".to_owned());
            lines.push(format!(
                "    __boltffiArgs[{}] = (long) {copy}.length;",
                word + 1
            ));
            if record.mutated() {
                post_call.push(format!("BoltFfiStatic.writeDirect({name}, {copy});"));
            }
        }
        NativeParameterKind::Callback(_)
        | NativeParameterKind::Closure(_)
        | NativeParameterKind::Continuation(_) => {
            let name = escape(parameter.name().as_str(), version)?;
            lines.push(format!("    __boltffiArgs[{word}] = {name};"));
        }
    }
    Ok(())
}

fn render_result(returns: &NativeReturn, free_lambda: &str, lines: &mut Vec<String>) -> Result<()> {
    match returns {
        NativeReturn::Fallible(fallible) => {
            lines.push("long __boltffiOutcome = __boltffiOut[0];".to_owned());
            lines.push("if (__boltffiOutcome == 1L) {".to_owned());
            lines.push(format!(
                "    byte[] __boltffiError = BoltFfiStatic.readBuffer(__boltffiOut[1], __boltffiOut[2], __boltffiOut[3], __boltffiOut[4], {free_lambda});"
            ));
            lines.push("    throw new BoltFfiErrorBufferException(__boltffiError);".to_owned());
            lines.push("}".to_owned());
            lines.push("if (__boltffiOutcome != 0L) {".to_owned());
            lines.push(
                "    throw new RuntimeException(\"BoltFFI rejected the call arguments\");"
                    .to_owned(),
            );
            lines.push("}".to_owned());
            render_success(fallible.success(), free_lambda, lines)
        }
        _ => {
            lines.push(format!(
                "if (__boltffiOut[0] == {ERROR_CAPACITY}L) throw new IllegalArgumentException(\"BoltFFI direct buffer capacity was too small\");"
            ));
            let has_packed_buffer = matches!(
                returns,
                NativeReturn::Bytes | NativeReturn::Record(_) | NativeReturn::StatusWriteback(_)
            );
            lines.push("if (__boltffiOut[0] != 0L) {".to_owned());
            if has_packed_buffer {
                lines.push("    if (__boltffiOut[1] != 0L) {".to_owned());
                lines.push(format!(
                    "        BoltFfiStatic.readBuffer(__boltffiOut[1], __boltffiOut[2], __boltffiOut[3], __boltffiOut[4], {free_lambda});"
                ));
                lines.push("    }".to_owned());
            }
            lines.push("    throw new RuntimeException(\"BoltFFI call failed\");".to_owned());
            lines.push("}".to_owned());
            render_success(returns, free_lambda, lines)
        }
    }
}

fn render_success(
    returns: &NativeReturn,
    free_lambda: &str,
    lines: &mut Vec<String>,
) -> Result<()> {
    match returns {
        NativeReturn::Void | NativeReturn::Status | NativeReturn::Deferred(_) => {}
        NativeReturn::Value(scalar) => {
            lines.push(format!(
                "return {};",
                decode_java_scalar("__boltffiOut[1]", scalar.jni_type())
            ));
        }
        NativeReturn::Option(option) => {
            let element = option.element();
            let primitive = primitive_name(element);
            lines.push("if (__boltffiOut[1] == 0L) return null;".to_owned());
            lines.push(format!(
                "{primitive}[] __boltffiOptional = new {primitive}[1];"
            ));
            lines.push(format!(
                "__boltffiOptional[0] = {};",
                decode_java_scalar("__boltffiOut[2]", element)
            ));
            lines.push("return __boltffiOptional;".to_owned());
        }
        NativeReturn::Bytes | NativeReturn::Record(_) | NativeReturn::StatusWriteback(_) => {
            lines.push(format!(
                "return BoltFfiStatic.readBuffer(__boltffiOut[1], __boltffiOut[2], __boltffiOut[3], __boltffiOut[4], {free_lambda});"
            ));
        }
        NativeReturn::Fallible(fallible) => {
            return render_success(fallible.success(), free_lambda, lines);
        }
        NativeReturn::Callback(_) => {
            lines.push("return __boltffiOut[1];".to_owned());
        }
        NativeReturn::Closure(_) => {
            return Err(Error::UnsupportedTarget {
                target: "java-graalvm",
                shape: "closure returns are not supported yet",
            });
        }
    }
    Ok(())
}
