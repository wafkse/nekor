//! The duplication contract for fields in a processor-local declaration.

use core::{
    cell::{Cell, UnsafeCell},
    marker::PhantomData,
};

/// An initial value that can be copied into independent processor-local objects.
///
/// For example, references have no blanket duplication guarantee.
///
/// ```compile_fail,E0277
/// # use core::marker::PhantomData;
/// # use nekor_aal_local::local::Local;
/// #[derive(Local)]
/// #[local(constructor = new)]
/// struct Borrowed(&'static u32, PhantomData<*mut ()>);
/// # impl Borrowed { const fn new() -> Self { Self(&7, PhantomData) } }
/// ```
///
/// # Safety
///
/// For soundness purposes, the following must be satisfied:
///
/// * Copying a valid initializer into distinct aligned storage must produce valid independent
///   values without duplicating ownership or drop obligations.
/// * Copies must remain valid independently of the source address. Any pointer preserved by
///   duplication must satisfy its provenance and aliasing rules.
/// * Padding may be uninitialized and must be copied as untyped storage.
pub unsafe trait Template {}

/// Implement duplication for values that carry no ownership or address-dependent state.
macro_rules! scalar {
    ($($scalar_type:ty),+ $(,)?) => {
        $(
            // SAFETY:
            //
            // * Each copy starts with the same scalar value in independent storage.
            unsafe impl $crate::template::Template for $scalar_type {}
        )+
    };
}

scalar!(
    (),
    bool,
    char,
    u8,
    u16,
    u32,
    u64,
    u128,
    usize,
    i8,
    i16,
    i32,
    i64,
    i128,
    isize,
    f32,
    f64
);

#[cfg(target_has_atomic = "8")]
scalar!(
    core::sync::atomic::AtomicBool,
    core::sync::atomic::AtomicU8,
    core::sync::atomic::AtomicI8
);

#[cfg(target_has_atomic = "16")]
scalar!(core::sync::atomic::AtomicU16, core::sync::atomic::AtomicI16);

#[cfg(target_has_atomic = "32")]
scalar!(core::sync::atomic::AtomicU32, core::sync::atomic::AtomicI32);

#[cfg(target_has_atomic = "64")]
scalar!(core::sync::atomic::AtomicU64, core::sync::atomic::AtomicI64);

#[cfg(target_has_atomic = "ptr")]
scalar!(core::sync::atomic::AtomicUsize, core::sync::atomic::AtomicIsize);

// SAFETY:
//
// * The marker stores no value or pointer.
unsafe impl<T: ?Sized> Template for PhantomData<T> {}

// SAFETY:
//
// * Each element permits independent duplication.
unsafe impl<T: Template, const N: usize> Template for [T; N] {}

// SAFETY:
//
// * The cell starts with an independently duplicated value in distinct storage.
unsafe impl<T: Template> Template for Cell<T> {}

// SAFETY:
//
// * The cell starts with an independently duplicated value in distinct storage.
unsafe impl<T: Template> Template for UnsafeCell<T> {}
