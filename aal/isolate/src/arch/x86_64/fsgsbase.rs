//! Read and restore the active x86-64 FS and GS bases.

use nekor_aal_arch::{
    x86::msr::{
        Msr,
        segment::{MsrFsBase, MsrGsBase},
    },
    x86_64::register::Base,
};
use nekor_aal_hotpatch::{
    arch::x86_64::jumpout::alternative::{self, AlternativeRecord},
    patch::jumpout::{
        Jumpout,
        alternative::{Alternative, Stream},
    },
};

/// A 2-tuple struct composed of the "%fs" and "%gs" base register values.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
#[repr(C)]
// NOTE(invariant): The two raw words preserve FS base then GS base in fixed field order.
pub struct FsGsBase(Base, Base);

impl FsGsBase {
    /// Construct an architectural base-register pair.
    #[inline]
    #[must_use]
    pub const fn new(fs: Base, gs: Base) -> Self {
        Self(fs, gs)
    }

    /// Borrow the FS base image.
    #[inline]
    #[must_use]
    pub const fn fs(&self) -> &Base {
        let Self(fs, ..) = self;

        fs
    }

    /// Borrow the GS base image.
    #[inline]
    #[must_use]
    pub const fn gs(&self) -> &Base {
        let Self(.., gs) = self;

        gs
    }
}

/// The FS and GS base read from `Context::capture`.
pub(in crate::arch::x86_64) struct Capture;

impl Capture {
    /// The compile-time ID of this jumpout.
    pub(in crate::arch::x86_64) const ID: u128 =
        tokel::stream!([< "nekor_aal_isolate::arch::x86_64::fsgsbase::Capture" >]:hash[[fnv1a as u128]]);
}

/// The FS and GS base read from `Context::save`.
pub(in crate::arch::x86_64) struct Save;

impl Save {
    /// The compile-time ID of this jumpout.
    pub(in crate::arch::x86_64) const ID: u128 =
        tokel::stream!([< "nekor_aal_isolate::arch::x86_64::fsgsbase::Save" >]:hash[[fnv1a as u128]]);
}

/// The FS and GS base read from `Context::switch`.
pub(in crate::arch::x86_64) struct Switch;

impl Switch {
    /// The compile-time ID of this jumpout.
    pub(in crate::arch::x86_64) const ID: u128 =
        tokel::stream!([< "nekor_aal_isolate::arch::x86_64::fsgsbase::Switch" >]:hash[[fnv1a as u128]]);
}

/// The FS and GS base write from `Context::switch`.
pub(in crate::arch::x86_64) struct Restore;

impl Restore {
    /// The compile-time ID of this jumpout.
    pub(in crate::arch::x86_64) const ID: u128 =
        tokel::stream!([< "nekor_aal_isolate::arch::x86_64::fsgsbase::Restore" >]:hash[[fnv1a as u128]]);
}

alternative::template! {
    /// The FS and GS read streams return the bases in `RAX` and `RDX`.
    ///
    /// The MSR stream also clobbers `RCX`, `R8`, and arithmetic flags.
    /// Both streams preserve the stack and the remaining registers.
    macro forward {
        Stream::Default => {
            // TODO: YHWH told me that we'd better implement a variant for the new `MSR_IMM` extension.
            "movl ${MSR_IA32_FS_BASE}, %ecx",
            "rdmsr",
            "shlq $32, %rdx",
            "orq %rdx, %rax",
            "movq %rax, %r8",
            "movl ${MSR_IA32_GS_BASE}, %ecx",
            "rdmsr",
            "shlq $32, %rdx",
            "orq %rax, %rdx",
            "movq %r8, %rax",
        }
        Stream::Alternate if cfg!(usermode) => {
            "rdfsbaseq %rax",
            "rdgsbaseq %rdx",
        }
    }
    use(
        MSR_IA32_FS_BASE = const <MsrFsBase as Msr>::ADDRESS,
        MSR_IA32_GS_BASE = const <MsrGsBase as Msr>::ADDRESS,
    )
}

// SAFETY: The read streams preserve the capture destination and use the same return registers.
unsafe impl Jumpout<{ Capture::ID }> for Capture {
    #[unsafe(naked)]
    #[unsafe(link_section = env!("KERNEL_PATCH_JUMPOUT_ANCHOR_SECTION"))]
    unsafe extern "custom" fn here() {
        forward!(Self::ID);
    }
}

// SAFETY: The extended record names the two read streams emitted by the template.
unsafe impl Alternative<{ Capture::ID }> for Capture {}

// SAFETY: The read streams preserve the context pointer and share the save continuation.
unsafe impl Jumpout<{ Save::ID }> for Save {
    #[unsafe(naked)]
    #[unsafe(link_section = env!("KERNEL_PATCH_JUMPOUT_ANCHOR_SECTION"))]
    unsafe extern "custom" fn here() {
        forward!(Self::ID);
    }
}

// SAFETY: The extended record names the two read streams emitted by the template.
unsafe impl Alternative<{ Save::ID }> for Save {}

// SAFETY: The read streams preserve both context pointers and share the switch continuation.
unsafe impl Jumpout<{ Switch::ID }> for Switch {
    #[unsafe(naked)]
    #[unsafe(link_section = env!("KERNEL_PATCH_JUMPOUT_ANCHOR_SECTION"))]
    unsafe extern "custom" fn here() {
        forward!(Self::ID);
    }
}

// SAFETY: The extended record names the two read streams emitted by the template.
unsafe impl Alternative<{ Switch::ID }> for Switch {}

// SAFETY: Both streams write the canonical bases in `RDI` and `RSI`, then jump back to switch.
// `RAX`, `RCX`, `RDX`, and arithmetic flags may be clobbered. The stack is preserved.
unsafe impl Jumpout<{ Restore::ID }> for Restore {
    #[unsafe(naked)]
    #[unsafe(link_section = env!("KERNEL_PATCH_JUMPOUT_ANCHOR_SECTION"))]
    unsafe extern "custom" fn here() {
        alternative::template! {
            match Self::ID {
                Stream::Default => {
                    // TODO: YHWH told me that we'd better implement a variant for the new `MSR_IMM` extension (need also check for `WRMSRNS` support)
                    "movl ${MSR_IA32_FS_BASE}, %ecx",
                    "movq %rdi, %rax",
                    "movq %rdi, %rdx",
                    "shrq $32, %rdx",
                    "wrmsr",
                    "movl ${MSR_IA32_GS_BASE}, %ecx",
                    "movq %rsi, %rax",
                    "movq %rsi, %rdx",
                    "shrq $32, %rdx",
                    "wrmsr",
                }
                Stream::Alternate if cfg!(usermode) => {
                    "wrfsbaseq %rdi",
                    "wrgsbaseq %rsi",
                }
            }
            use(
                MSR_IA32_FS_BASE = const <MsrFsBase as Msr>::ADDRESS,
                MSR_IA32_GS_BASE = const <MsrGsBase as Msr>::ADDRESS,
            )
        }
    }
}

// SAFETY: The extended record names the two write streams emitted by the template.
unsafe impl Alternative<{ Restore::ID }> for Restore {}

/// Select the `FSGSBASE` streams for reading and writing the FS and GS bases.
///
/// Kernel builds start with the MSR streams. Usermode builds start with the
/// `FSGSBASE` streams. Each selector changes independently.
///
/// # Safety
///
/// * Every CPU that can reach these zones must support `FSGSBASE` and have `CR4.FSGSBASE` set while
///   the `FSGSBASE` streams can be observed.
/// * Patch storage must be writable and the caller must publish the instruction updates.
/// * Any CPU that may still execute an MSR stream must do so at CPL0.
#[inline]
pub unsafe fn accelerate() {
    // SAFETY: The caller admits both reachable streams and handles instruction publication.
    unsafe {
        AlternativeRecord::select::<Capture, _>(Stream::Alternate);
        AlternativeRecord::select::<Save, _>(Stream::Alternate);
        AlternativeRecord::select::<Switch, _>(Stream::Alternate);
        AlternativeRecord::select::<Restore, _>(Stream::Alternate);
    }
}
