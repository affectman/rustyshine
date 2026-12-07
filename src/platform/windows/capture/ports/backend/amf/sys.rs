//! The C side of AMF: the generated bindings, result codes, calls through an
//! interface's function table, references and property values.
use anyhow::{Context, Result, ensure};
use std::ptr::NonNull;
use windows::core::PCWSTR;

#[allow(
    nonstandard_style,
    dead_code,
    clippy::all,
    clippy::undocumented_unsafe_blocks,
    unsafe_op_in_unsafe_fn,
    unnecessary_transmutes
)]
mod sdk {
    include!(concat!(env!("OUT_DIR"), "/amf.rs"));
}
pub(super) use sdk::*;

/// A result code by the name the SDK gives it, for the log and for errors.
pub(super) fn result_name(code: AMF_RESULT) -> &'static str {
    match code {
        AMF_OK => "AMF_OK",
        AMF_FAIL => "AMF_FAIL",
        AMF_UNEXPECTED => "AMF_UNEXPECTED",
        AMF_ACCESS_DENIED => "AMF_ACCESS_DENIED",
        AMF_INVALID_ARG => "AMF_INVALID_ARG",
        AMF_OUT_OF_RANGE => "AMF_OUT_OF_RANGE",
        AMF_OUT_OF_MEMORY => "AMF_OUT_OF_MEMORY",
        AMF_INVALID_POINTER => "AMF_INVALID_POINTER",
        AMF_NO_INTERFACE => "AMF_NO_INTERFACE",
        AMF_NOT_IMPLEMENTED => "AMF_NOT_IMPLEMENTED",
        AMF_NOT_SUPPORTED => "AMF_NOT_SUPPORTED",
        AMF_NOT_FOUND => "AMF_NOT_FOUND",
        AMF_ALREADY_INITIALIZED => "AMF_ALREADY_INITIALIZED",
        AMF_NOT_INITIALIZED => "AMF_NOT_INITIALIZED",
        AMF_INVALID_FORMAT => "AMF_INVALID_FORMAT",
        AMF_WRONG_STATE => "AMF_WRONG_STATE",
        AMF_NO_DEVICE => "AMF_NO_DEVICE",
        AMF_DIRECTX_FAILED => "AMF_DIRECTX_FAILED",
        AMF_EOF => "AMF_EOF",
        AMF_REPEAT => "AMF_REPEAT",
        AMF_INPUT_FULL => "AMF_INPUT_FULL",
        AMF_RESOLUTION_CHANGED => "AMF_RESOLUTION_CHANGED",
        AMF_INVALID_DATA_TYPE => "AMF_INVALID_DATA_TYPE",
        AMF_INVALID_RESOLUTION => "AMF_INVALID_RESOLUTION",
        AMF_CODEC_NOT_SUPPORTED => "AMF_CODEC_NOT_SUPPORTED",
        AMF_SURFACE_FORMAT_NOT_SUPPORTED => "AMF_SURFACE_FORMAT_NOT_SUPPORTED",
        AMF_SURFACE_MUST_BE_SHARED => "AMF_SURFACE_MUST_BE_SHARED",
        AMF_ENCODER_NOT_PRESENT => "AMF_ENCODER_NOT_PRESENT",
        AMF_NEED_MORE_INPUT => "AMF_NEED_MORE_INPUT",
        _ => "an AMF error",
    }
}

pub(super) fn check(code: AMF_RESULT, operation: &str) -> Result<()> {
    ensure!(
        code == AMF_OK,
        "AMF {operation}: {} ({code})",
        result_name(code)
    );
    Ok(())
}

/// Call a method of an AMF object through its function table. The caller has
/// `anyhow::Context` in scope.
macro_rules! call {
    ($interface:expr, $name:ident $(, $arg:expr)* $(,)?) => {{
        let interface = $interface;
        // SAFETY: `interface` is a live AMF object: a pointer the runtime returned and
        // this module still holds a reference to. Its first field points at the
        // function table of its type.
        let method = unsafe { (*(*interface).pVtbl).$name }.context(stringify!($name))?;
        // SAFETY: the function belongs to this object and takes it as `this`; the
        // other arguments are the ones its C declaration names.
        unsafe { method(interface $(, $arg)*) }
    }};
}
/// `call!` for a method whose result must be `AMF_OK`. The caller has `check` in scope.
macro_rules! checked {
    ($interface:expr, $name:ident $(, $arg:expr)* $(,)?) => {
        check(call!($interface, $name $(, $arg)*), stringify!($name))
    };
}
pub(super) use {call, checked};

pub(super) trait Release {
    /// # Safety
    /// `p` is a live AMF object and the caller gives up one reference to it.
    unsafe fn release(p: *mut Self);
}
macro_rules! references {
    ($($interface:ty),* $(,)?) => {$(
        impl Release for $interface {
            unsafe fn release(p: *mut Self) {
                // SAFETY: the caller passes a live object; its table is read first.
                if let Some(release) = unsafe { (*(*p).pVtbl).Release } {
                    // SAFETY: the reference given up is the caller's own.
                    unsafe { release(p) };
                }
            }
        }
    )*};
}
references!(
    AMFContext,
    AMFComponent,
    AMFSurface,
    AMFData,
    AMFBuffer,
    AMFCaps
);

/// One reference to an AMF object, given back when dropped.
pub(super) struct Owned<T: Release>(NonNull<T>);
impl<T: Release> Owned<T> {
    pub(super) fn new(p: *mut T) -> Result<Self> {
        Ok(Self(NonNull::new(p).context("Empty AMF interface")?))
    }
    pub(super) fn raw(&self) -> *mut T {
        self.0.as_ptr()
    }
}
impl<T: Release> Drop for Owned<T> {
    fn drop(&mut self) {
        // SAFETY: the pointer came from the runtime with a reference this value owns.
        unsafe { T::release(self.raw()) }
    }
}

pub(super) fn variant(
    kind: AMF_VARIANT_TYPE,
    value: AMFVariantStruct__bindgen_ty_1,
) -> AMFVariantStruct {
    AMFVariantStruct {
        type_: kind,
        __bindgen_anon_1: value,
    }
}
pub(super) fn number(x: i64) -> AMFVariantStruct {
    variant(
        AMF_VARIANT_INT64,
        AMFVariantStruct__bindgen_ty_1 { int64Value: x },
    )
}
pub(super) fn boolean(x: bool) -> AMFVariantStruct {
    variant(
        AMF_VARIANT_BOOL,
        AMFVariantStruct__bindgen_ty_1 {
            boolValue: x.into(),
        },
    )
}

/// An integer or boolean variant as a number.
pub(super) fn scalar(value: &AMFVariantStruct) -> Option<i64> {
    match value.type_ {
        // SAFETY: the type tag names the member the runtime wrote.
        AMF_VARIANT_INT64 => Some(unsafe { value.__bindgen_anon_1.int64Value }),
        // SAFETY: as above.
        AMF_VARIANT_BOOL => Some(i64::from(unsafe { value.__bindgen_anon_1.boolValue } != 0)),
        _ => None,
    }
}

/// A property of an encoder: the name the runtime knows and the same name for the log.
#[derive(Clone, Copy)]
pub(super) struct Property {
    pub(super) name: PCWSTR,
    pub(super) label: &'static str,
}
macro_rules! property {
    ($name:literal) => {
        $crate::platform::windows::capture::ports::backend::amf::sys::Property {
            name: ::windows::core::w!($name),
            label: $name,
        }
    };
}
pub(super) use property;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_codes_have_their_sdk_names() {
        assert_eq!(result_name(AMF_INPUT_FULL), "AMF_INPUT_FULL");
        assert_eq!(result_name(9999), "an AMF error");
        assert!(check(AMF_OK, "test").is_ok());
        assert_eq!(
            check(AMF_NOT_SUPPORTED, "Init").unwrap_err().to_string(),
            format!("AMF Init: AMF_NOT_SUPPORTED ({AMF_NOT_SUPPORTED})")
        );
    }
}
