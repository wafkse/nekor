//! Storage for processor stacks and shadow stacks.

use core::cell::UnsafeCell;

use nekor_domain::prelude::Zeroable;

/// An allocated processor stack.
#[cfg_attr(any(target_arch = "x86", target_arch = "x86_64"), repr(C, align(16)))]
// NOTE(invariant): The non-Freeze byte array remains exclusively owned by its active stack user.
pub struct Stack<const N: usize>(
    UnsafeCell<[u8; N]>, /* Add page-sized guard to protect against stack overflow.
                          * BoundaryGuard */
);

// SAFETY: A stack can always be zero-initialized, as it is a sequence of bytes.
unsafe impl<const N: usize> Zeroable for Stack<N> {}

// SAFETY: A stack is always only used by a single processor core at any
// particular time, as architectural mechanisms prevent the stack bytes from
// being used when they are logically owned by another thread of execution.
// Furthermore, the stack bytes are non-`Freeze` and they are private
// to this module, maintaining any invariants upheld.
unsafe impl<const N: usize> Sync for Stack<N> {}

/// A shadow stack.
#[cfg_attr(target_arch = "x86", repr(C, align(4)), /* alignment to return address */)]
#[cfg_attr(target_arch = "x86_64", repr(C, align(8)), /* alignment to return address */)]
// NOTE(invariant): The non-Freeze byte array remains exclusively owned by its active shadow-stack
// user.
pub struct ShadowStack<const N: usize>(
    // Hardware writes use interior mutability without exposing shared byte references.
    UnsafeCell<[u8; N]>,
);

// SAFETY: A shadow stack can always be zero-initialized, as it is a sequence of
// bytes.
unsafe impl<const N: usize> Zeroable for ShadowStack<N> {}

// SAFETY: This has the same soundness justification as the `Sync`
// implementation for `Stack`
unsafe impl<const N: usize> Sync for ShadowStack<N> {}
