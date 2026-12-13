//! Byte alignment arithmetic for statically selected powers of two.

/// A type namespace for alignment to a nonzero power of two in bytes.
///
/// Each operation checks `B` at compile time and accepts a byte address or offset.
///
/// When rounding a pointer, use the result to adjust the original pointer and check that the
/// adjusted address fits its allocation before accessing memory.
///
/// ```compile_fail,E0080
/// use nekor_aal_agnostic::alignment::Alignment;
///
/// const _: usize = Alignment::<0>::value();
/// ```
///
/// ```compile_fail,E0080
/// use nekor_aal_agnostic::alignment::Alignment;
///
/// const _: usize = Alignment::<24>::down(64);
/// ```
pub enum Alignment<const B: usize> {}

impl<const B: usize> Alignment<B> {
    /// The byte alignment after checking the const parameter.
    pub const ALIGNMENT: usize = {
        assert!(B.is_power_of_two(), "alignment must be a nonzero power of two");

        B
    };

    /// The alignment in bytes.
    #[inline]
    #[must_use]
    pub const fn value() -> usize {
        Self::ALIGNMENT
    }

    /// Whether the address lies on an alignment boundary.
    #[inline]
    #[must_use]
    pub const fn is_aligned(target_address: usize) -> bool {
        Self::down(target_address) == target_address
    }

    /// The greatest aligned address at or below the supplied address.
    #[inline]
    #[must_use]
    pub const fn down(target_address: usize) -> usize {
        target_address & !(Self::value() - 1)
    }

    /// The smallest aligned address at or above the supplied address.
    ///
    /// Returns `None` if that address exceeds [`usize::MAX`].
    #[inline]
    #[must_use]
    pub const fn checked_up(target_address: usize) -> Option<usize> {
        target_address.checked_next_multiple_of(Self::value())
    }
}

#[cfg(test)]
mod tests {
    use super::Alignment;

    #[test]
    fn rounds_to_alignment_boundaries() {
        type Word = Alignment<16>;

        assert_eq!(Word::value(), 16);
        assert!(Word::is_aligned(16));
        assert!(!Word::is_aligned(17));
        assert_eq!(Word::down(17), 16);
        assert_eq!(Word::checked_up(16), Some(16));
        assert_eq!(Word::checked_up(17), Some(32));
    }

    #[test]
    fn rounds_up_without_wrapping() {
        let last = Alignment::<16>::down(usize::MAX);

        assert_eq!(Alignment::<16>::checked_up(last), Some(last));
        assert_eq!(Alignment::<16>::checked_up(last + 1), None);
        assert_eq!(Alignment::<1>::checked_up(usize::MAX), Some(usize::MAX));
    }
}
