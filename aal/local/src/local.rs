//! The declaration and access contract for processor-local objects.

pub use nekor_aal_local_derive::Local;

/// A type with one initialized object in the linked LOCAL template.
///
/// Each admitted processor has its own permanent copy. Mutation through
/// interior mutability must account for interrupt reentry.
///
/// A `Cell` by itself still permits sending the object across processors.
///
/// ```compile_fail,E0283
/// # use core::cell::Cell;
/// # use nekor_aal_local::local::Local;
/// #[derive(Local)]
/// #[local(constructor = new)]
/// struct Counter(Cell<u32>);
/// # impl Counter { const fn new() -> Self { Self(Cell::new(0)) } }
/// ```
///
/// Sharing a local reference across processors must also be forbidden.
///
/// ```compile_fail,E0283
/// # use core::marker::PhantomData;
/// # use nekor_aal_local::local::Local;
/// use std::sync::MutexGuard;
/// #[derive(Local)]
/// #[local(constructor = new)]
/// struct Counter(u32, PhantomData<MutexGuard<'static, ()>>);
/// # impl Counter { const fn new() -> Self { Self(0, PhantomData) } }
/// ```
///
/// # Safety
///
/// For soundness purposes, the following must be satisfied:
///
/// * The type must have nonzero size, implement neither [`Send`] nor [`Sync`], and require no drop.
///   Each field must satisfy [`Template`](crate::template::Template).
/// * Exactly one aligned object of this type must be linked into the template. The accessor must
///   project that object's symbol without borrowing the source.
/// * Before access, machine entry must establish the correct architectural base and a fully
///   initialized, aligned, permanently mapped copy with valid pointer provenance. Frames holding
///   local references must remain on their processor.
pub unsafe trait Local: Sized + 'static {
    /// Borrow the object belonging to the executing processor.
    fn local() -> &'static Self;
}
