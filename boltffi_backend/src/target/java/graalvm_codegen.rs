//! Java-side generation for the GraalVM static variant.
//!
//! The public Java declarations are rendered by the shared Java renderers. This
//! module renders the private `Native` wrappers, their typed `@CFunction`
//! declarations, and the static callback entry points.
//!
//! A wrapper costs one native transition plus whatever its shape requires:
//! direct buffers cross by address, heap arrays are pinned for the call, and
//! results arrive in a register or in a thread-local block owned by the shim
//! (see [`ShimReturn`]).

use std::collections::BTreeMap;

use boltffi_binding::{CallbackId, SymbolId};

use crate::{
    bridge::{
        graalvm_static::{
            ERROR_INVALID_CALLBACK, INLINE_BUFFER_BYTES, INLINE_RECORD_BYTES, RESULT_HEADER_WORDS,
            ShimReturn, builtin_entry_name, callback_entry_name, callback_handle_clone_shim_name,
            callback_handle_completion_entry_name, callback_handle_method_shim_name,
            callback_handle_release_shim_name, closure_entry_name,
            completion_failure_carries_error, completion_shim_name, continuation_entry_name,
            free_buf_shim_name, init_shim_name, render_c_callback_handle_shim,
            render_c_direct_batch, render_c_shim, shim_name, shim_prefix, stream_batch_shim_name,
            validate_callback_completion_invoker, validate_callback_handle_completion,
            validate_callback_method, validate_closure_registration,
        },
        jni::{
            CallbackCompletionInvoker, CallbackCompletionPayload, CallbackCompletionPayloadValue,
            ClosureRegistration, JniType, JvmMethodReturn, NativeParameter, NativeParameterKind,
            NativeReturn, UpcallArgument, UpcallKind,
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

/// Direct record sizes keyed by C typedef name.
pub(crate) type RecordSizes = BTreeMap<String, u64>;

pub(crate) fn render_static_java(
    library: &str,
    bridge: &dyn JavaBridge,
    records: &RecordSizes,
    version: JavaVersion,
) -> Result<StaticJavaCode> {
    let mut code = StaticJavaCode::default();
    for method in bridge.native_methods() {
        if render_c_shim(library, method).is_err() {
            continue;
        }
        let shim = shim_name(library, method.c_function().name());
        let mut call = Downcall::new(shim, ShimReturn::for_method(method));
        for (index, parameter) in method.parameters().iter().enumerate() {
            call.parameter(index, parameter, records, version)?;
        }
        let java_method = NativeJavaMethod::from_contract(method, version)?;
        call.push_wrappers(&java_method, method.returns(), records, &mut code)?;
    }
    let prefix = shim_prefix(library);
    let init = init_shim_name(library);
    code.static_calls.push(cfunction(
        &init,
        "void",
        &["org.graalvm.nativeimage.Isolate"],
    ));
    code.ensure_initialized = format!(
        "    static {{\n        ensureInitialized();\n    }}\n\n    static void ensureInitialized() {{\n        StaticCalls.{init}(org.graalvm.nativeimage.CurrentIsolate.getIsolate());\n    }}"
    );
    let free = free_buf_shim_name(library);
    // Fixed Java name: the shared support classes release buffers through it.
    code.static_calls.push(format!(
        "    @org.graalvm.nativeimage.c.function.CFunction(\"{free}\") static native void freeBuffer(long pointer, long length, long capacity, long align);"
    ));
    let alloc = format!("{prefix}_buf_alloc");
    code.static_calls
        .push(cfunction(&alloc, POINTER, &["long"]));
    code.native_methods.push(render_buffer_helper(&alloc));
    if needs_callback_error_helper(bridge) {
        let callback_error_buf = format!("{prefix}_callback_error_buf");
        code.static_calls.push(cfunction(
            &callback_error_buf,
            "void",
            &["long", "long", "long"],
        ));
        code.native_methods
            .push(render_callback_error_helper(&callback_error_buf));
    }

    render_builtins(library, &mut code)?;
    render_upcall_entries(library, bridge, version, &mut code)?;
    render_completion_natives(library, bridge, version, &mut code)?;
    render_direct_batches(library, bridge, version, &mut code)?;
    render_callback_handle_natives(library, bridge, records, version, &mut code)?;
    Ok(code)
}

const POINTER: &str = "org.graalvm.word.Pointer";
const PINNED: &str = "org.graalvm.nativeimage.PinnedObject";

/// Renders one private typed `@CFunction` declaration.
fn cfunction<T: AsRef<str>>(name: &str, returns: &str, parameters: &[T]) -> String {
    let parameters = parameters
        .iter()
        .enumerate()
        .map(|(index, ty)| format!("{} a{index}", ty.as_ref()))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "    @org.graalvm.nativeimage.c.function.CFunction(\"{name}\") static native {returns} {name}({parameters});"
    )
}

/// Java type matching [`crate::bridge::graalvm_static::ShimReturn`] registers.
fn java_carrier(jni: JniType) -> &'static str {
    match jni {
        JniType::Boolean | JniType::Byte | JniType::Short | JniType::Int => "int",
        JniType::Long => "long",
        JniType::Float => "float",
        JniType::Double => "double",
    }
}

fn to_carrier(value: &str, jni: JniType) -> String {
    match jni {
        JniType::Boolean => format!("{value} ? 1 : 0"),
        _ => value.to_owned(),
    }
}

fn from_carrier(value: &str, jni: JniType) -> String {
    match jni {
        JniType::Boolean => format!("{value} != 0"),
        JniType::Byte => format!("(byte) {value}"),
        JniType::Short => format!("(short) {value}"),
        _ => value.to_owned(),
    }
}

/// Reads one word of the thread-local result block.
fn result_word(index: usize) -> String {
    format!("__boltffiOut.readLong({})", index * 8)
}

/// One typed call from Java into a generated C shim.
struct Downcall {
    shim: String,
    channel: ShimReturn,
    rejects_callback: bool,
    /// Statements that validate and convert arguments before the call.
    setup: Vec<String>,
    /// Heap arrays pinned for the duration of the call: (pin, array).
    pins: Vec<(String, String)>,
    types: Vec<&'static str>,
    arguments: Vec<String>,
    /// Buffers whose memory must outlive the call.
    buffers: Vec<String>,
}

impl Downcall {
    fn new(shim: String, channel: ShimReturn) -> Self {
        Self {
            shim,
            channel,
            rejects_callback: false,
            setup: Vec::new(),
            pins: Vec::new(),
            types: Vec::new(),
            arguments: Vec::new(),
            buffers: Vec::new(),
        }
    }

    fn argument(&mut self, ty: &'static str, value: String) {
        self.types.push(ty);
        self.arguments.push(value);
    }

    /// Passes a heap array as a pinned address and a length.
    fn pinned(&mut self, index: usize, array: &str) {
        let pin = format!("__boltffiPin{index}");
        self.argument("long", format!("BoltFfiStatic.address({pin})"));
        self.argument("long", format!("{array}.length"));
        self.pins.push((pin, array.to_owned()));
    }

    fn parameter(
        &mut self,
        index: usize,
        parameter: &NativeParameter,
        records: &RecordSizes,
        version: JavaVersion,
    ) -> Result<()> {
        match parameter.kind() {
            NativeParameterKind::Scalar(scalar) => {
                let name = escape(parameter.name().as_str(), version)?;
                self.argument(java_carrier(scalar.ty()), to_carrier(&name, scalar.ty()));
            }
            NativeParameterKind::Option(option) => {
                let name = escape(option.name().as_str(), version)?;
                let element = option.value().element();
                self.argument("int", format!("{name} != null ? 1 : 0"));
                let (value, absent) = match element {
                    JniType::Boolean => (format!("({name}[0] ? 1 : 0)"), "0"),
                    _ => (format!("{name}[0]"), "0"),
                };
                self.argument(
                    java_carrier(element),
                    format!("{name} != null ? {value} : {absent}"),
                );
            }
            NativeParameterKind::Bytes(bytes) => {
                let name = escape(bytes.name().as_str(), version)?;
                let length = escape(bytes.length().as_str(), version)?;
                self.setup.push(format!(
                    "long __boltffiAddress{index} = BoltFfiStatic.address({name}, {length});"
                ));
                self.argument("long", format!("__boltffiAddress{index}"));
                self.argument("long", length);
                self.buffers.push(name);
            }
            NativeParameterKind::DirectVector(vector) => {
                let name = escape(vector.name().as_str(), version)?;
                self.setup.push(format!(
                    "if ({name} == null) throw new IllegalArgumentException(\"BoltFFI array argument was null\");"
                ));
                self.pinned(index, &name);
            }
            NativeParameterKind::Record(record) => {
                let name = escape(record.name().as_str(), version)?;
                let size = record_size(record.c_type().as_str(), records)?;
                self.setup.push(format!(
                    "long __boltffiAddress{index} = BoltFfiStatic.address({name}, {size});"
                ));
                self.argument("long", format!("__boltffiAddress{index}"));
                self.buffers.push(name);
            }
            NativeParameterKind::Callback(_)
            | NativeParameterKind::Closure(_)
            | NativeParameterKind::Continuation(_) => {
                self.argument("long", escape(parameter.name().as_str(), version)?);
            }
        }
        Ok(())
    }

    fn declaration(&self) -> String {
        let returns = match self.channel {
            ShimReturn::Void => "void",
            ShimReturn::Value(jni) => java_carrier(jni),
            ShimReturn::Code => "int",
            ShimReturn::Words => POINTER,
        };
        cfunction(&self.shim, returns, &self.types)
    }

    /// Renders the call and leaves its result in `result`, when it has one.
    fn render_call(&self, result: &str) -> Vec<String> {
        let call = format!("StaticCalls.{}({});", self.shim, self.arguments.join(", "));
        let ty = match self.channel {
            ShimReturn::Void => None,
            ShimReturn::Value(jni) => Some(java_carrier(jni)),
            ShimReturn::Code => Some("int"),
            ShimReturn::Words => Some(POINTER),
        };
        let mut lines = self.setup.clone();
        if self.pins.is_empty() {
            lines.push(match ty {
                Some(ty) => format!("{ty} {result} = {call}"),
                None => call,
            });
        } else {
            if let Some(ty) = ty {
                lines.push(format!("{ty} {result};"));
            }
            let pins = self
                .pins
                .iter()
                .map(|(pin, array)| format!("{PINNED} {pin} = BoltFfiStatic.pin({array})"))
                .collect::<Vec<_>>()
                .join("; ");
            lines.push(format!("try ({pins}) {{"));
            lines.push(match ty {
                Some(_) => format!("    {result} = {call}"),
                None => format!("    {call}"),
            });
            lines.push("}".to_owned());
        }
        lines.extend(
            self.buffers
                .iter()
                .map(|buffer| format!("BoltFfiStatic.keepAlive({buffer});")),
        );
        lines
    }

    /// Adds the native owner methods and the `@CFunction` behind them.
    fn push_wrappers(
        &self,
        method: &NativeJavaMethod,
        returns: &NativeReturn,
        records: &RecordSizes,
        code: &mut StaticJavaCode,
    ) -> Result<()> {
        code.native_methods
            .push(method.render_static_native_body(&self.render(returns, records, false)?)?);
        if matches!(success_of(returns), NativeReturn::Bytes) {
            code.native_methods
                .push(method.render_borrowed_native_body(&self.render(returns, records, true)?)?);
        }
        code.static_calls.push(self.declaration());
        Ok(())
    }

    fn render(
        &self,
        returns: &NativeReturn,
        records: &RecordSizes,
        borrowed: bool,
    ) -> Result<Vec<String>> {
        let mut lines = Vec::new();
        let success = success_of(returns);
        // Allocated up front: nothing may allocate between the call and the
        // copy out of the thread-local result block.
        if let Some(size) = inline_record_size(success, records)? {
            lines.push(format!("byte[] __boltffiRecord = new byte[{size}];"));
        }
        match self.channel {
            ShimReturn::Void => lines.extend(self.render_call("")),
            ShimReturn::Value(jni) => {
                lines.extend(self.render_call("__boltffiResult"));
                lines.push(format!("return {};", from_carrier("__boltffiResult", jni)));
            }
            ShimReturn::Code => {
                lines.extend(self.render_call("__boltffiOutcome"));
                self.render_failures(returns, &mut lines);
            }
            ShimReturn::Words => {
                lines.extend(self.render_call("__boltffiOut"));
                lines.push(format!("long __boltffiOutcome = {};", result_word(0)));
                self.render_failures(returns, &mut lines);
                if borrowed {
                    lines.push("return BoltFfiBuffer.receive(__boltffiOut);".to_owned());
                } else {
                    render_success(success, records, &mut lines)?;
                }
            }
        }
        Ok(lines)
    }

    fn render_failures(&self, returns: &NativeReturn, lines: &mut Vec<String>) {
        lines.push("if (__boltffiOutcome != 0) {".to_owned());
        if self.rejects_callback {
            lines.push(format!(
                "    if (__boltffiOutcome == {ERROR_INVALID_CALLBACK}) throw new RuntimeException(\"BoltFFI callback handle was null or invalid\");"
            ));
        }
        if matches!(returns, NativeReturn::Fallible(_)) {
            lines.push(
                "    if (__boltffiOutcome == 1) throw new BoltFfiErrorBufferException(BoltFfiBuffer.take(__boltffiOut));"
                    .to_owned(),
            );
            lines.push(
                "    throw new RuntimeException(\"BoltFFI rejected the call arguments\");"
                    .to_owned(),
            );
        } else {
            lines.push("    throw new RuntimeException(\"BoltFFI call failed\");".to_owned());
        }
        lines.push("}".to_owned());
    }
}

fn success_of(returns: &NativeReturn) -> &NativeReturn {
    match returns {
        NativeReturn::Fallible(fallible) => fallible.success(),
        _ => returns,
    }
}

fn record_size(c_type: &str, records: &RecordSizes) -> Result<u64> {
    records
        .get(c_type)
        .copied()
        .ok_or(Error::BrokenBridgeContract {
            bridge: "java-graalvm",
            invariant: "direct record type has no known size",
        })
}

/// Size of a record returned inside the thread-local result block.
fn inline_record_size(returns: &NativeReturn, records: &RecordSizes) -> Result<Option<u64>> {
    match returns {
        NativeReturn::Record(record) => record_size(record.c_type().as_str(), records)
            .map(|size| (size <= INLINE_RECORD_BYTES).then_some(size)),
        _ => Ok(None),
    }
}

fn render_success(
    returns: &NativeReturn,
    records: &RecordSizes,
    lines: &mut Vec<String>,
) -> Result<()> {
    match returns {
        NativeReturn::Void | NativeReturn::Status | NativeReturn::Deferred(_) => {}
        NativeReturn::Value(scalar) => lines.push(format!(
            "return {};",
            decode_java_scalar(&result_word(1), scalar.jni_type())
        )),
        NativeReturn::Option(option) => {
            let element = option.element();
            lines.push(format!("if ({} == 0L) return null;", result_word(1)));
            lines.push(format!("long __boltffiValue = {};", result_word(2)));
            lines.push(format!(
                "return new {}[] {{ {} }};",
                primitive_name(element),
                decode_java_scalar("__boltffiValue", element)
            ));
        }
        NativeReturn::Record(_) if inline_record_size(returns, records)?.is_some() => {
            lines.push(format!(
                "BoltFfiStatic.copyFromNative(__boltffiOut.rawValue() + {}L, __boltffiRecord);",
                RESULT_HEADER_WORDS * 8
            ));
            lines.push("return __boltffiRecord;".to_owned());
        }
        NativeReturn::Bytes | NativeReturn::Record(_) | NativeReturn::StatusWriteback(_) => {
            lines.push("return BoltFfiBuffer.take(__boltffiOut);".to_owned());
        }
        NativeReturn::Callback(_) => lines.push(format!("return {};", result_word(1))),
        NativeReturn::Fallible(_) | NativeReturn::Closure(_) => {
            return Err(Error::UnsupportedTarget {
                target: "java-graalvm",
                shape: "closure returns are not supported yet",
            });
        }
    }
    Ok(())
}

fn render_callback_handle_natives(
    library: &str,
    bridge: &dyn JavaBridge,
    records: &RecordSizes,
    version: JavaVersion,
    code: &mut StaticJavaCode,
) -> Result<()> {
    for registration in bridge.callbacks() {
        for method in registration.handle_methods() {
            if render_c_callback_handle_shim(library, method).is_err() {
                continue;
            }
            let shim = callback_handle_method_shim_name(library, method.method().as_str());
            let mut call = Downcall::new(shim, ShimReturn::select(method.returns(), true));
            call.rejects_callback = true;
            call.argument("long", escape("handle", version)?);
            if let Some(completion) = method.completion() {
                call.argument("long", escape(completion.context().as_str(), version)?);
            }
            for (index, parameter) in method.parameters().iter().enumerate() {
                call.parameter(index, parameter, records, version)?;
            }
            let java_method = NativeJavaMethod::from_callback_handle_method(method, version)?;
            call.push_wrappers(&java_method, method.returns(), records, code)?;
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
                code.static_calls
                    .push(cfunction(&clone_shim, "long", &["long"]));
            } else {
                code.native_methods
                    .push(method.render_static_native_body(&[format!(
                        "StaticCalls.{release_shim}(handle);"
                    )])?);
                code.static_calls
                    .push(cfunction(&release_shim, "void", &["long"]));
            }
        }
    }
    Ok(())
}

/// Largest stream batch received in a pinned heap block instead of `malloc`.
const PINNED_BATCH_BYTES: u64 = 65536;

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
        let receive = |buffer: &str| {
            [
                format!("    long __boltffiCount = StaticCalls.{shim}(subscription, {buffer}, maxCount);"),
                "    if (__boltffiCount < 0L || __boltffiCount > maxCount) throw new RuntimeException(\"BoltFFI stream returned more items than requested\");".to_owned(),
                format!("    return BoltFfiStatic.readNativeBytes({buffer}, __boltffiCount * {item_size}L);"),
            ]
        };
        let mut body = vec![
            "if (maxCount < 0L) throw new IllegalArgumentException(\"BoltFFI stream batch size was negative\");".to_owned(),
            format!(
                "if (maxCount > (long) Integer.MAX_VALUE / {item_size}L) throw new RuntimeException(\"BoltFFI stream batch allocation is too large\");"
            ),
            format!("int __boltffiCapacity = (int) (maxCount * {item_size}L);"),
            format!("if (__boltffiCapacity <= {PINNED_BATCH_BYTES}) {{"),
            // `long[]` storage is aligned for every direct item type.
            format!("    try ({PINNED} __boltffiPin = BoltFfiStatic.pin(new long[(__boltffiCapacity + 7) >>> 3])) {{"),
            "        long __boltffiBuffer = BoltFfiStatic.address(__boltffiPin);".to_owned(),
        ];
        body.extend(receive("__boltffiBuffer").map(|line| format!("    {line}")));
        body.extend([
            "    }".to_owned(),
            "}".to_owned(),
            format!("{POINTER} __boltffiRaw = org.graalvm.nativeimage.UnmanagedMemory.malloc(__boltffiCapacity);"),
            "if (__boltffiRaw.isNull()) throw new RuntimeException(\"failed to allocate BoltFFI stream batch buffer\");".to_owned(),
            "try {".to_owned(),
        ]);
        body.extend(receive("__boltffiRaw.rawValue()"));
        body.extend([
            "} finally {".to_owned(),
            "    org.graalvm.nativeimage.UnmanagedMemory.free(__boltffiRaw);".to_owned(),
            "}".to_owned(),
        ]);
        let java_method = NativeJavaMethod::from_direct_stream_batch(batch, version)?;
        code.native_methods
            .push(java_method.render_static_native_body(&body)?);
        code.static_calls
            .push(cfunction(&shim, "long", &["long", "long", "long"]));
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
        let call = completion_success_call(invoker, success_shim);
        code.native_methods
            .push(success.render_static_native_body(&call.render_call(""))?);
        code.static_calls.push(call.declaration());
        let failure_shim = completion_shim_name(library, invoker.failure_method().as_str());
        let call = completion_failure_call(invoker, failure_shim);
        code.native_methods
            .push(failure.render_static_native_body(&call.render_call(""))?);
        code.static_calls.push(call.declaration());
    }
    Ok(())
}

fn completion_call(shim: String) -> Downcall {
    let mut call = Downcall::new(shim, ShimReturn::Void);
    call.argument("long", "callback".to_owned());
    call.argument("long", "context".to_owned());
    call
}

fn completion_success_call(invoker: &CallbackCompletionInvoker, shim: String) -> Downcall {
    let mut call = completion_call(shim);
    match invoker.payload().map(CallbackCompletionPayload::value) {
        None => {}
        Some(CallbackCompletionPayloadValue::Scalar(jni)) => {
            call.argument(java_carrier(jni), to_carrier("result", jni));
        }
        Some(CallbackCompletionPayloadValue::Option(element)) => {
            call.argument("int", "result != null ? 1 : 0".to_owned());
            let value = match element {
                JniType::Boolean => "(result[0] ? 1 : 0)",
                _ => "result[0]",
            };
            call.argument(
                java_carrier(element),
                format!("result != null ? {value} : 0"),
            );
        }
        Some(CallbackCompletionPayloadValue::Bytes | CallbackCompletionPayloadValue::Record) => {
            call.setup.push(
                "if (result == null) throw new RuntimeException(\"BoltFFI byte array return was null\");"
                    .to_owned(),
            );
            call.pinned(0, "result");
        }
        Some(CallbackCompletionPayloadValue::CallbackHandle) => {
            call.argument("long", "result".to_owned());
        }
    }
    call
}

fn completion_failure_call(invoker: &CallbackCompletionInvoker, shim: String) -> Downcall {
    let mut call = completion_call(shim);
    if completion_failure_carries_error(invoker) {
        call.setup
            .push("long[] __boltffiError = __boltffiCallbackError(exception);".to_owned());
        for index in 0..4 {
            call.argument("long", format!("__boltffiError[{index}]"));
        }
    }
    call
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
        || bridge
            .callback_completions()
            .iter()
            .any(completion_failure_carries_error)
}

/// Renders the helper that hands Java bytes to Rust in a buffer Rust owns.
fn render_buffer_helper(alloc: &str) -> String {
    format!(
        r#"    /** Writes small results into the caller's block, where C reads them. */
    private static void __boltffiReturnBuffer(byte[] bytes, long target) {{
        if (bytes == null || bytes.length > {INLINE_BUFFER_BYTES}) {{
            __boltffiGiveBuffer(bytes, target, 1);
            return;
        }}
        BoltFfiStatic.writeWord(target, 2, bytes.length);
        BoltFfiStatic.writeNativeBytes(target + 64L, bytes);
    }}

    private static void __boltffiGiveBuffer(byte[] bytes, long target, int word) {{
        if (bytes == null) throw new RuntimeException("BoltFFI byte array return was null");
        org.graalvm.word.Pointer buffer = StaticCalls.{alloc}(bytes.length);
        long pointer = buffer.readLong(8);
        BoltFfiStatic.writeWord(target, word, pointer);
        BoltFfiStatic.writeWord(target, word + 1, buffer.readLong(16));
        BoltFfiStatic.writeWord(target, word + 2, buffer.readLong(24));
        BoltFfiStatic.writeWord(target, word + 3, buffer.readLong(32));
        BoltFfiStatic.writeNativeBytes(pointer, bytes);
    }}"#
    )
}

fn render_callback_error_helper(callback_error_buf: &str) -> String {
    format!(
        r#"    private static long[] __boltffiCallbackError(Throwable error) {{
        long[] fields = new long[4];
        try ({PINNED} target = BoltFfiStatic.pin(fields)) {{
            if (error instanceof BoltFfiErrorBufferException) {{
                __boltffiGiveBuffer(((BoltFfiErrorBufferException) error).bytes(), BoltFfiStatic.address(target), 0);
                return fields;
            }}
            byte[] message;
            try {{
                message = error == null
                    ? new byte[0]
                    : error.toString().getBytes(java.nio.charset.StandardCharsets.UTF_8);
            }} catch (Throwable ignored) {{
                message = "foreign callback failed".getBytes(java.nio.charset.StandardCharsets.UTF_8);
            }}
            try ({PINNED} data = BoltFfiStatic.pin(message)) {{
                StaticCalls.{callback_error_buf}(BoltFfiStatic.address(data), message.length, BoltFfiStatic.address(target));
            }}
        }}
        return fields;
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
                let body = render_callback_handle_completion_body(class, completion)?;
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
                lines.push(
                    "    byte[] __boltffiResult = new BoltFfiBuffer(__boltffiPointer, __boltffiLength, __boltffiCapacity, __boltffiAlign).take();"
                        .to_owned(),
                );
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
            "java.nio.ByteBuffer __boltffiClassDelivery = BoltFfiStatic.allocateDirect(1);"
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
                "    __boltffiReturnBuffer({result}, __boltffiOutPtr);"
            ));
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
