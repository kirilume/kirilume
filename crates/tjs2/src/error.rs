//! Error types for the TJS2 engine.
//!
//! Two distinct families:
//! * [`CompileError`] — lexer / parser / bytecode-generation failures, carrying
//!   a source line number. Consumed before the VM runs.
//! * [`TjsThrow`] — a script-level exception value (what `throw` / `catch`
//!   carries), returned by every fallible VM operation.

use std::fmt;

use crate::ops::to_string;
use crate::value::Value;

/// A compile-time (lexer / parser / codegen) error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileError {
    pub line: u32,
    pub msg: String,
}

impl CompileError {
    pub fn new(line: u32, msg: impl Into<String>) -> Self {
        CompileError {
            line,
            msg: msg.into(),
        }
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "compile error (line {}): {}", self.line, self.msg)
    }
}

impl std::error::Error for CompileError {}

/// A script-level exception value.
///
/// The C++ VM uses C++ exceptions (eTJSScriptException etc.) as control flow.
/// Here every fallible operation returns Result<T, TjsThrow> instead; the VM
/// interpreter catches the Err and unwinds its own try-handler stack. The
/// payload is boxed so Result<T, TjsThrow> stays pointer-sized on the fast
/// path; errors allocate only when actually constructed.
#[derive(Clone, Debug)]
pub struct TjsThrow {
    inner: Box<TjsThrowInner>,
}

#[derive(Clone, Debug)]
struct TjsThrowInner {
    value: Value,
    /// Script call frames (innermost last) collected while unwinding.
    trace: Vec<String>,
    /// True when the value was explicitly thrown by script ("throw value")
    /// or came from a script exception value; false for VM/native errors
    /// (which are wrapped into Exception objects at the catch site).
    explicit: bool,
}

impl TjsThrow {
    pub fn error(message: impl Into<String>) -> Self {
        TjsThrow {
            inner: Box::new(TjsThrowInner {
                value: Value::string(message.into()),
                trace: Vec::new(),
                explicit: false,
            }),
        }
    }

    pub fn from_value(value: Value) -> Self {
        TjsThrow {
            inner: Box::new(TjsThrowInner {
                value,
                trace: Vec::new(),
                explicit: true,
            }),
        }
    }

    /// The thrown value (what  receives).
    pub fn value(&self) -> &Value {
        &self.inner.value
    }

    pub fn value_mut(&mut self) -> &mut Value {
        &mut self.inner.value
    }

    pub fn into_value(self) -> Value {
        self.inner.value
    }

    pub fn trace(&self) -> &[String] {
        &self.inner.trace
    }

    pub fn trace_mut(&mut self) -> &mut Vec<String> {
        &mut self.inner.trace
    }

    pub fn take_trace(&mut self) -> Vec<String> {
        std::mem::take(&mut self.inner.trace)
    }

    pub fn set_trace(&mut self, trace: Vec<String>) {
        self.inner.trace = trace;
    }

    pub fn is_explicit(&self) -> bool {
        self.inner.explicit
    }

    pub fn set_explicit(&mut self, explicit: bool) {
        self.inner.explicit = explicit;
    }

    /// Attach a call-frame name while unwinding.
    pub fn with_frame(mut self, name: &str) -> Self {
        if self.inner.trace.len() < 32 && !name.is_empty() {
            self.inner.trace.push(name.to_string());
        }
        self
    }

    /// Formatted trace (), empty if unknown.
    pub fn trace_string(&self) -> String {
        self.inner.trace.join(" <- ")
    }

    /// Human-readable text for CLI / diagnostics.
    pub fn message(&self) -> String {
        match &self.inner.value {
            Value::String(s) => s.to_string(),
            other => to_string(other),
        }
    }
}

impl fmt::Display for TjsThrow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for TjsThrow {}
