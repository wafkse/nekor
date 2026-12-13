//! Patchsite and diversion template selection.

use core::{ffi, fmt, marker, mem, pin::Pin, ptr::NonNull};

use nekor_aal_agnostic::{alignment::Alignment, rel_ptr::RelPtrMut};

use crate::patch::{
    delegate::{self, Delegated, Delegator},
    site::{Patch, Patchsite, Template},
};

/// The patchsite anchor alignment for a relative pointer to a sized type.
type PatchsiteAlignment = Alignment<{ mem::align_of::<RelPtrMut<()>>() }>;

/// A chosen [`Delegated`] template for a specific [`Delegator`] `D`.
#[repr(transparent)]
// NOTE(invariant): The System V unwind function pointer has the input and output types required
// by `D`.
pub struct Chosen<D, I, O>(extern "sysv64-unwind" fn(I) -> O, marker::PhantomData<fn() -> D>)
where
    D: Delegator,
    D::Target: Delegated<Input = I, Output = O>;

impl<D, I, O> Chosen<D, I, O>
where
    D: Delegator,
    D::Target: Delegated<Input = I, Output = O>,
{
    /// Construct a new [`Chosen`] selection for the target [`Delegated`] `U`.
    #[inline]
    pub const fn delegated<U>() -> Self
    where
        U: Delegated<Input = I, Output = O>,
    {
        Self(delegate::trampoline::<U>, marker::PhantomData)
    }

    /// Construct a [`Template`] from this [`Chosen`].
    #[inline]
    #[must_use]
    pub const fn template(self) -> Template<D> {
        let Self(target_value, ..) = self;

        Template(target_value, marker::PhantomData)
    }

    /// Determine the [`Patchsite`] for the [`Delegator`].
    ///
    /// # Panics
    ///
    /// Panics if aligning the anchor address would overflow the address space.
    #[inline]
    #[must_use]
    pub fn patchsite() -> Pin<&'static Patchsite<D, I, O>> {
        let target_patchsite = Patch::<D, D::Value>::patchsite as *const ffi::c_void;

        let target_address: *mut RelPtrMut<Patchsite<D, I, O>> = target_patchsite.cast_mut().cast();
        let aligned_address = PatchsiteAlignment::checked_up(target_address.addr())
            .expect("the aligned relative pointer lies within the anchor");

        // SAFETY: The pointer has been sourced from a function pointer, which
        // cannot be null.
        let target_address = unsafe { NonNull::new_unchecked(target_address.with_addr(aligned_address)) };

        // SAFETY: The pointer is aligned and will be valid for the rest of the
        // program, as it resides in a handwritten inline assembler section.
        let target_value = unsafe { target_address.as_ref() };

        let relative_pointer = Pin::static_ref(target_value);

        let patchsite_address = RelPtrMut::base(relative_pointer);

        Pin::static_ref(
            // SAFETY: The base-relative pointer cannot be self-referential and
            // the pointer points to valid, aligned memory for
            // `Patchsite`.
            unsafe { patchsite_address.as_ref().unwrap_unchecked() },
        )
    }
}

impl<D, I, O> Copy for Chosen<D, I, O>
where
    D: Delegator,
    D::Target: Delegated<Input = I, Output = O>,
{
}

impl<D, I, O> Clone for Chosen<D, I, O>
where
    D: Delegator,
    D::Target: Delegated<Input = I, Output = O>,
{
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<D, I, O> fmt::Debug for Chosen<D, I, O>
where
    D: Delegator,
    D::Target: Delegated<Input = I, Output = O>,
{
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Chosen").finish_non_exhaustive()
    }
}
