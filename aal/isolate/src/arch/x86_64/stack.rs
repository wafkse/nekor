//! The initial stack pointer for x86-64 SysV64 entry.
//!
//! With register arguments, a call begins at a 16-byte-aligned stack boundary. The callee's
//! initial stack pointer is one return-address word below that boundary.

use core::mem;

use nekor_aal_agnostic::alignment::Alignment;
use nekor_aal_arch::x86_64::register::Gpr;

/// The SysV64 call-site stack alignment for an entry with register arguments.
type EntryStackAlignment = Alignment<16>;

/// A namespace for entering a non-returning SysV64 function with register arguments.
pub enum Entry {}

impl Entry {
    /// The initial stack pointer at the highest return-address slot that fits the slice and ABI.
    ///
    /// Returns `None` if the slot falls outside the slice. The slot stays untouched, so entry
    /// requires a function that never returns through it. The caller of
    /// [`Context::switch`](super::context::Context::switch) must provide enough stack space for
    /// execution and keep it available while the context can resume.
    #[inline]
    #[must_use]
    pub fn pointer(stack: &mut [u8]) -> Option<Gpr> {
        let bounds = stack.as_mut_ptr_range();
        let aligned_limit = EntryStackAlignment::down(bounds.end.addr());
        let entry = aligned_limit.checked_sub(mem::size_of::<Gpr>())?;

        if entry < bounds.start.addr() {
            return None;
        }

        // Expose provenance when placing the stack pointer in the context's register field.
        let entry = bounds.start.with_addr(entry).expose_provenance();

        Some(Gpr::address(entry))
    }
}

#[cfg(test)]
mod tests {
    //! Bounds and alignment checks for the initial stack pointer.

    use super::{Entry, Gpr};

    /// An aligned origin for exercising deliberately misaligned stack bounds.
    #[repr(C, align(16))]
    struct Aligned(pub [u8; 32]);

    #[test]
    fn aligns_the_upper_bound_and_reserves_the_return_word() {
        let Aligned(bytes) = &mut Aligned([0; 32]);

        let base = bytes.as_ptr().addr();

        assert_eq!(Entry::pointer(&mut bytes[3..29]), Some(Gpr::address(base + 8)));
    }

    #[test]
    fn rejects_a_slice_with_no_aligned_return_slot() {
        let Aligned(bytes) = &mut Aligned([0; 32]);

        assert_eq!(Entry::pointer(&mut bytes[9..31]), None);
        assert_eq!(Entry::pointer(&mut bytes[..0]), None);
    }

    #[test]
    fn accepts_a_slot_at_the_lower_bound() {
        let Aligned(bytes) = &mut Aligned([0; 32]);

        let base = bytes.as_ptr().addr();

        assert_eq!(Entry::pointer(&mut bytes[8..16]), Some(Gpr::address(base + 8)));
    }
}
