#![no_std]

//! A crate to access various platform information for the kernel.

extern crate self as nekor_platform;

/// Place a function or static in the kernel heart.
///
/// The read-only form rejects interior mutability, including atomics.
///
/// ```compile_fail,E0277
/// use core::sync::atomic::AtomicU32;
/// use nekor_platform::heart;
///
/// #[heart(readonly)]
/// static COUNTER: AtomicU32 = AtomicU32::new(0);
/// ```
///
/// Declare mutable state in the writable heart section.
///
/// ```
/// use core::sync::atomic::{AtomicU32, Ordering};
///
/// use nekor_platform::heart;
///
/// #[heart]
/// static COUNTER: AtomicU32 = AtomicU32::new(0);
///
/// #[heart]
/// fn tick() {
///     COUNTER.fetch_add(1, Ordering::Relaxed);
/// }
///
/// tick();
/// assert_eq!(COUNTER.load(Ordering::Relaxed), 1);
/// ```
pub use nekor_platform_attribute::heart;

pub mod var;

#[doc(hidden)]
pub mod reexport;
