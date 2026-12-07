//! Jumpout-style hotpatchable zones.
//!
//! # An Introduction
//!
//! In Nekor, most hotpatchable code requires of an alternative implementation that depends on a
//! specific set of architectural features.
//!
//! This is done via the delegator + delegated implementation model, where a central delegator
//! transfers control to a dynamically selected implementation through a hotpatchable diversion.
//!
//! This is fine for cases where the used ABI is well-known and stable (which is the case of the
//! System V ABI), however, this may prove to be needlessly difficult in cases where use of
//! hotpatching is done during low-level and even assembly-level implementations, particularly when
//! constrained in the architectural registers available, as each delegate nominally requires the
//! System V ABI.
//!
//! This is important, as we'd like to isolate the patchzones from other regular kernel code, so
//! that it can be kept immutable, as well as avoiding the potential issues with rewriting more than
//! particularly necessary. Ideally, the hotpatching infrastructure should not even possess the
//! capability to modify ordinary Kernel Text.
//!
//! # Yes, whatever, but what the FUCK is a "jumpout"?
//!
//! A jumpout is mechanism similar to how inline alternatives in the Linux kernel are suppossed to
//! work, but without modifying principal kernel text directly. But, instead of patching the code
//! inplace, the code is forced to take a little "excursion" towards a patchsite. Fun, right?
//!
//! Each jumpout has two symbols. Both use the configured patchsite prefix, the
//! implementation's `type_symbol`, and its unsigned `jumpout_id`.
//!
//! - The forward edge ends in `_jumpout_forward` and enters the patchzone.
//! - The backward edge ends in `_jumpout_backward` and resumes the caller.
//!
//! These two symbols need not to live on the same program section (a forward edge can live in a
//! patchzone symbol, and a backward edge in any Nekor Kernel Text section), but they may live
//! across program segments within the range of the selected branch instruction. On x86-64, a
//! direct relative branch can reach a symbol within the signed 32-bit displacement range.
//!
//! An important distinction is that neither of these edges is, by
//! itself, subject to hotpatching. They establish the immutable
//! control-flow topology of a jumpout, within which the implementation
//! may be independently substituted.
//!
//! A jumpout therefore describes how a patchzone participates in an
//! existing execution stream, rather than how its contents are modified.
//!
//! ## Sure buddy, give me the code
//!
//! Suppose we're implementing a context-switch handler, and we'd like to
//! preserve the FS base of the outgoing context. Depending on the features
//! available on the processor, we may either use RDMSR or RDFSBASE.
//!
//! Now, suppose that RDI already points to the outgoing context, and that
//! RAX, RDX and RCX are available for us to clobber.
//!
//! Instead of rearranging our architectural state to accommodate an ABI
//! that we don't particularly care about, we simply do the following:
//!
//! ```asm
//!     ; Somewhere in regular, immutable Nekor Kernel Text.
//!
//!     jmp __nekor_patch_context_42_jumpout_forward
//!
//!     .global __nekor_patch_context_42_jumpout_backward
//!     .hidden __nekor_patch_context_42_jumpout_backward
//! __nekor_patch_context_42_jumpout_backward:
//!
//!     ; Carry on with the context switch.
//! ```
//!
//! Somewhere else, within a designated patchzone, we define the other
//! end of the excursion:
//!
//! ```asm
//!     .global __nekor_patch_context_42_jumpout_forward
//!     .hidden __nekor_patch_context_42_jumpout_forward
//! __nekor_patch_context_42_jumpout_forward:
//!
//!     mov ecx, 0xc0000100
//!     rdmsr
//!
//!     mov [rdi + 8], eax
//!     mov [rdi + 12], edx
//!
//!     jmp __nekor_patch_context_42_jumpout_backward
//! ```
//!
//! If FSGSBASE is available and enabled, we may instead arrange for the
//! patchzone to contain the following implementation:
//!
//! ```asm
//! __nekor_patch_context_42_jumpout_forward:
//!
//!     rdfsbase rax
//!     mov [rdi + 8], rax
//!
//!     jmp __nekor_patch_context_42_jumpout_backward
//! ```
//!
//! Notice what we haven't done here:
//!
//! - We haven't issued a CALL or a RET.
//! - We haven't touched the stack.
//! - We haven't rearranged any registers to satisfy a conventional ABI.
//! - We haven't modified the original Kernel Text.
//!
//! As far as the context-switch handler is concerned, the jumpout is
//! semantically equivalent to having the implementation written inline,
//! despite the implementation physically residing somewhere else.
//!
//! The architectural contract is established between the jumpout and
//! its consumer, rather than imposed by a conventional calling
//! convention.
//!
//! How the implementation within the patchzone is actually substituted
//! is an entirely separate concern, and is addressed on a case-by-case basis.
//!
//! # Notes
//!
//! At the moment, this is currently modeled for `x86-64`, but this seems achievable on other
//! ISAs without much change.

use core::ffi;

use nekor_aal_agnostic::rel_ptr::RelPtrMut;

pub mod alternative;

/// A trait that represents a jumpout excursion.
///
/// See the top-level [`module documentation`] for an introduction into the jumpout model.
///
/// # Safety
///
/// As is the nature of this type, this requires a set of specific language-level, machine-level, or
/// architectural preconditions to be satisfied. For usage of a specific [`Jumpout`] trait
/// implementation to be sound, the downstream implementation can and must have its *SAFETY*
/// requirements satisfied. Refer to the specific implementor for any additionally imposed
/// *SAFETY* constraints.
///
/// However, this does not mean that this trait has no requirements, particularly about the
/// [`Jumpout::here`] implementation:
///
/// - The [`Jumpout::here`] implementation must be `unsafe(naked)` (😳), as per `extern "custom"`
///   ABI.
#[doc = concat!(' ', "- The [`Jumpout::here`] implementation must reside in the", ' ', '`', env!("KERNEL_PATCH_STORAGE_SECTION"), ".jumpout.offset", '`', ' ', "program section.")]
/// For instance:
///
/// ```rust,ignore
/// #[unsafe(naked)]
/// #[unsafe(link_section = concat!(env!("KERNEL_PATCH_STORAGE_SECTION"), ".jumpout.offset"))]
/// unsafe extern "custom" fn here() { arch::naked_asm!(...) }
/// ```
pub unsafe trait Jumpout<const ID: u128> {
    /// Emits the jumpout excursion.
    ///
    /// This associated function serves as an anchor for the excursion, rather
    /// than as its actual architectural entry point. The excursion itself is
    /// emitted independently through a `.pushsection` and `.popsection`
    /// directive pair within the assembly implementation of this function.
    ///
    /// Similarly to [`Patch::patchsite`](super::site::Patch::patchsite), this function contains a
    /// relative pointer to the executable region that it is responsible for emitting.
    ///
    /// # Safety
    ///
    /// This associated function must never be called.
    ///
    /// The excursion must define its corresponding Forward Edge and, upon
    /// normal completion, transfer control through its corresponding Backward
    /// Edge.
    ///
    /// As no conventional calling convention is imposed upon the excursion,
    /// the implementor must establish and document the architectural
    /// preconditions and postconditions of the excursion, including any
    /// architectural state that it may clobber.
    ///
    /// All alternative implementations of the excursion must uphold this
    /// contract, irrespective of how they are selected or substituted.
    ///
    /// # Implementation Template
    ///
    /// The following is an implementation template for x86-64.
    /// The contents of the excursion, including any hotpatchable instructions,
    /// are left to the discretion of the implementor.
    /// Keep a reference to the anchor's address in linked code so the compiler
    /// emits the excursion.
    ///
    /// Within this crate, the caller can use the `arch::x86_64::jumpout::edge` templates to jump to
    /// the excursion with `forward::template!` and define its return label with
    /// `backward::template!`. Both sites use the same `type_symbol` and
    /// `jumpout_id` operands.
    ///
    /// ```rust,ignore
    /// #[unsafe(link_section = concat!(
    ///     env!("KERNEL_PATCH_STORAGE_SECTION"),
    ///     ".jumpout.offset"
    /// ))]
    /// #[unsafe(naked)]
    /// unsafe extern "custom" fn here() {
    ///     use core::{arch, ffi, mem};
    ///     use nekor_aal_agnostic::rel_ptr::RelPtrMut;
    ///     use crate::arch::x86_64::jumpout::edge::{backward, forward};
    ///
    ///     arch::naked_asm!(
    ///         ".balign {pointer_alignment}",
    ///         ".{pointer_size}byte 2f - .",
    ///
    ///         concat!(
    ///             ".pushsection",
    ///             ' ',
    ///             env!("KERNEL_PATCH_STORAGE_SECTION"),
    ///             ".jumpout, \"awx\", @progbits"
    ///         ),
    ///
    ///         forward::template!(.global),
    ///         forward::template!(.hidden),
    ///         forward::template!(.type),
    ///
    ///         "2:",
    ///         forward::template!(:),
    ///
    ///         // NOTE: The body of the excursion goes here.
    ///
    ///         backward::template!(branch),
    ///
    ///         forward::template!(.size),
    ///
    ///         ".popsection",
    ///
    ///         pointer_alignment = const mem::align_of::<RelPtrMut<ffi::c_void>>(),
    ///         pointer_size = const mem::size_of::<RelPtrMut<ffi::c_void>>(),
    ///
    ///         type_symbol = sym core::any::TypeId::of::<Self>,
    ///         jumpout_id = const ID,
    ///
    ///         options(att_syntax)
    ///     );
    /// }
    /// ```
    // #[unsafe(naked)]
    // #[unsafe(link_section = concat!(env!("KERNEL_PATCH_STORAGE_SECTION"), ".jumpout.offset"))]
    unsafe extern "custom" fn here();
}

/// The machine-byte record at a plain jumpout anchor.
///
/// # Layout
///
/// At the first pointer-aligned address at or after [`Jumpout::here`], the assembler
/// emits one native-width signed displacement, with no trailing fields. The displacement
/// is relative to the address of the displacement itself and names the patchzone base.
/// The forward label is in the executable patchzone. Assembly callers jump to that
/// label directly.
#[repr(C)]
pub struct Anchor(
    /// The relative pointer to the patchzone base.
    pub RelPtrMut<ffi::c_void>,
);
