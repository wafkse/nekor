//! `x86` architecture support.

use core::{convert::Infallible, mem};

use nekor_aal_arch::x86::serialize::{IRet, Serialize};
use nekor_aal_feature::{
    arch::x86::qualified,
    prelude::{Feature, Present, Signal},
};
use nekor_bitwise::prelude::{Counterpart, Field};

use crate::cmc::Target;

/// An architecture-specific implementation for the abstract *CMC-Publish*
/// operation.
pub struct PublishX86(!);

impl PublishX86 {
    /// Serialize this processor with `serialize` when supported, or a self-return.
    ///
    /// The target iterator is unused. This operation does not publish changes to
    /// other processors or wait for their instruction fetch to synchronize.
    #[inline]
    pub fn now(_: impl Iterator<Item = Target>) {
        let serialize_support_signal = &qualified::Serialize::supported();

        if Signal::is(serialize_support_signal, Present::Yes) {
            // SAFETY: The Serialize::now() function is safe to call as it is
            // only called when the Serialize feature is supported.
            unsafe { Serialize::now() };
        } else {
            #[cfg(target_arch = "x86")]
            IRet::x86();

            #[cfg(target_arch = "x86_64")]
            IRet::x86_64();
        }
    }
}

/// An architecture-specific implementation for the abstract *CMC-Acquire*
/// operation.
pub enum AcquireX86 {
    /// An impossible marker variant; this type is used only as a namespace.
    __Variant(Infallible),
}

/// The eight-byte x86 diversion instruction image.
///
/// The word encodes a five-byte `jmp rel32` followed by `ud2` and `nop`.
#[derive(Debug, Hash)]
#[repr(transparent)]
// NOTE(invariant): The word contains the architecture-specific diversion instruction image.
pub struct Diversion(
    /// The instruction bytes as a native word for atomic slot access.
    // NOTE(rationale): The delegate and jumpout patchsites share this encoding.
    pub(crate)  u64,
);

/// An uninhabited enum to serve as a namespace for `x86{,-64}`-specific
/// constants.
pub struct X86(!);

impl X86 {
    /// The end bit index for the 32-bit relative immediate operand of a `jmp
    /// rel32` instruction.
    const JMP_REL32_OPERAND_END: usize = Self::JMP_REL32_OPERAND_START + u32::BITS as usize - 1;
    /// The start bit index for the 32-bit relative immediate operand of a `jmp
    /// rel32` instruction.
    const JMP_REL32_OPERAND_START: usize = mem::size_of_val(&Self::OPCODE_JMP_REL32) * u8::BITS as usize;
    /// The associated template instruction for the `x86` architecture.
    ///
    /// This is to be used with the [`JmpRel32`] type.
    pub const JMP_REL32_UD2_NOP_TEMPLATE: u64 = (Self::OPCODE_NOP as u64)
        << (u8::BITS as usize * (Self::MNEMONIC_JMP_REL32_SIZE + mem::size_of::<u16>()))
        | (Self::OPCODE_UD2 as u64) << (u8::BITS as usize * Self::MNEMONIC_JMP_REL32_SIZE)
        | (Self::OPCODE_JMP_REL32 as u64);
    /// The size of a full `jmp rel32` instruction mnemonic.
    pub const MNEMONIC_JMP_REL32_SIZE: usize = mem::size_of_val(&Self::OPCODE_JMP_REL32) + mem::size_of::<u32>();
    /// The Operation Code for the `x86` `int3` instruction mnemonic.
    ///
    /// Reference: <https://www.felixcloutier.com/x86/intn:into:int3:int1>
    pub const OPCODE_INT3: u8 = 0xCC;
    /// The Operation Code for the `x86` `jmp rel32` instruction mnemonic.
    ///
    /// Reference: <https://www.felixcloutier.com/x86/jmp>
    pub const OPCODE_JMP_REL32: u8 = 0xE9;
    /// The Operation Code for the `x86` `nop` instruction mnemonic.
    ///
    /// Reference: <https://www.felixcloutier.com/x86/nop>
    pub const OPCODE_NOP: u8 = 0x90;
    /// The Operation Code for the `x86` `ud2` instruction mnemonic.
    ///
    /// This resides in the non-default `0F` extended Operation Code map.
    ///
    /// Reference: <https://www.felixcloutier.com/x86/ud>
    pub const OPCODE_UD2: u16 = 0x0B0F;
}

/// The [`Field`] for the 32-bit relative immediate operand of a
/// `jmp rel32` instruction.
pub type JmpRel32<'a> = Field<'a, { X86::JMP_REL32_OPERAND_START }, { X86::JMP_REL32_OPERAND_END }, u64, u32>;

/// The mutable counterpart to [`JmpRel32`].
pub type JmpRel32Mut<'a> = <JmpRel32<'a> as Counterpart>::Mut;
