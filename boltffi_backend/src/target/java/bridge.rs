//! Backend-neutral native call metadata consumed by the Java renderers.
//!
//! The public Java API renderers only need the JVM-visible native method
//! descriptions: class owner, method names, carriers, callback/closure tables,
//! and stream helpers. JNI lowering and GraalVM static lowering both provide
//! that surface so the public classes stay identical across variants.

use boltffi_binding::{CallbackId, SymbolId};

use crate::{
    bridge::{graalvm_static::GraalVmStaticBridgeContract, jni::JniBridgeContract},
    core::Result,
};

pub use crate::bridge::jni::{
    CallbackCompletionArgument, CallbackCompletionInvoker, CallbackCompletionPayloadValue,
    CallbackHandleCompletion, CallbackHandleLifecycle, CallbackHandleMethod, CallbackMethod,
    CallbackRegistration, ClosureRegistration, DirectStreamBatchMethod, JvmClassPath, NativeMethod,
    NativeParameter, NativeParameterKind, NativeReturn,
};

/// Native-call metadata shared by the JVM and GraalVM static Java variants.
pub trait JavaBridge {
    /// Returns the JVM class that owns the generated native methods.
    fn class(&self) -> &JvmClassPath;

    /// Returns the native method selected for one source symbol.
    fn source_method(&self, symbol: SymbolId) -> Option<&NativeMethod>;

    /// Returns the direct stream batch helper selected for one source symbol.
    fn source_direct_batch(&self, symbol: SymbolId) -> Option<&DirectStreamBatchMethod>;

    /// Returns the callback registration selected for one callback declaration.
    fn source_callback(&self, callback: CallbackId) -> Option<&CallbackRegistration>;

    /// Returns callback handle lifecycle methods when Rust-owned callback handles are exposed.
    fn callback_handle_lifecycle(&self) -> Option<&CallbackHandleLifecycle>;

    /// Returns the shared completion invoker for one callback completion.
    fn callback_completion(
        &self,
        completion: &CallbackCompletionArgument,
    ) -> Result<&CallbackCompletionInvoker>;

    /// Returns async callback completion invokers.
    fn callback_completions(&self) -> &[CallbackCompletionInvoker];

    /// Returns generated closure registrations.
    fn closures(&self) -> &[ClosureRegistration];
}

impl JavaBridge for JniBridgeContract {
    fn class(&self) -> &JvmClassPath {
        JniBridgeContract::class(self)
    }

    fn source_method(&self, symbol: SymbolId) -> Option<&NativeMethod> {
        JniBridgeContract::source_method(self, symbol)
    }

    fn source_direct_batch(&self, symbol: SymbolId) -> Option<&DirectStreamBatchMethod> {
        JniBridgeContract::source_direct_batch(self, symbol)
    }

    fn source_callback(&self, callback: CallbackId) -> Option<&CallbackRegistration> {
        JniBridgeContract::source_callback(self, callback)
    }

    fn callback_handle_lifecycle(&self) -> Option<&CallbackHandleLifecycle> {
        JniBridgeContract::callback_handle_lifecycle(self)
    }

    fn callback_completion(
        &self,
        completion: &CallbackCompletionArgument,
    ) -> Result<&CallbackCompletionInvoker> {
        JniBridgeContract::callback_completion(self, completion)
    }

    fn callback_completions(&self) -> &[CallbackCompletionInvoker] {
        JniBridgeContract::callback_completions(self)
    }

    fn closures(&self) -> &[ClosureRegistration] {
        JniBridgeContract::closures(self)
    }
}

impl JavaBridge for GraalVmStaticBridgeContract {
    fn class(&self) -> &JvmClassPath {
        self.jni().class()
    }

    fn source_method(&self, symbol: SymbolId) -> Option<&NativeMethod> {
        self.jni().source_method(symbol)
    }

    fn source_direct_batch(&self, symbol: SymbolId) -> Option<&DirectStreamBatchMethod> {
        self.jni().source_direct_batch(symbol)
    }

    fn source_callback(&self, callback: CallbackId) -> Option<&CallbackRegistration> {
        self.jni().source_callback(callback)
    }

    fn callback_handle_lifecycle(&self) -> Option<&CallbackHandleLifecycle> {
        self.jni().callback_handle_lifecycle()
    }

    fn callback_completion(
        &self,
        completion: &CallbackCompletionArgument,
    ) -> Result<&CallbackCompletionInvoker> {
        self.jni().callback_completion(completion)
    }

    fn callback_completions(&self) -> &[CallbackCompletionInvoker] {
        self.jni().callback_completions()
    }

    fn closures(&self) -> &[ClosureRegistration] {
        self.jni().closures()
    }
}
