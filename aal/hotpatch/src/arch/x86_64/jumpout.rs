//! Jumpout assembly for x86-64.

#[cfg_attr(
    not(all(test, not(miri))),
    expect(
        unused_macros,
        unused_imports,
        reason = "Fixed edge declarations are exercised by the fixture"
    )
)]
pub mod edge {
    //! Assembly templates for the forward and backward edges of a [`Jumpout`].
    //!
    //! The forward edge enters the excursion and the backward edge resumes the caller.
    //! Both directions use the same implementation name and jumpout ID. Supply them
    //! as assembly operands or as a fixed name and ID for external symbol declarations.
    //!
    //! [`Jumpout`]: crate::patch::jumpout::Jumpout

    /// Symbol construction and assembly formatting shared by both directions.
    // NOTE(rationale): Direction macros resolve their helpers from the invocation site.
    pub(crate) mod detail {
        // NOTE: `env!` registers the prefix as a build input for the Tokel environment lookup.
        const _: &str = env!("KERNEL_PATCH_PATCHSITE_SYMBOL");

        /// Assemble a symbol name from its identity and edge direction.
        #[doc(hidden)]
        #[macro_export]
        macro_rules! __nekor_jumpout_symbol {
            ($target_edge:ident, $($target_identity:tt)+) => {
                ::tokel::stream! {
                    [<
                        [< >]:environment[["KERNEL_PATCH_PATCHSITE_SYMBOL"]]
                        "_"
                        $($target_identity)+
                        "_jumpout_"
                        [< $target_edge >]:to_string
                    >]:flatten:concatenate
                }
            };
        }

        /// Format an x86-64 edge symbol as an assembly fragment.
        #[doc(hidden)]
        #[macro_export]
        macro_rules! __nekor_jumpout_fragment {
            ($target_symbol:expr,) => {
                $target_symbol
            };
            ($target_symbol:expr, :) => {
                concat!($target_symbol, ":")
            };
            ($target_symbol:expr,branch) => {
                concat!("jmp ", $target_symbol)
            };
            ($target_symbol:expr, .global) => {
                concat!(".global ", $target_symbol)
            };
            ($target_symbol:expr, .hidden) => {
                concat!(".hidden ", $target_symbol)
            };
            ($target_symbol:expr, .type) => {
                concat!(".type ", $target_symbol, ", @function")
            };
            ($target_symbol:expr, .size) => {
                concat!(".size ", $target_symbol, ", . - ", $target_symbol)
            };
        }

        /// Select the operand-based or fixed symbol name and render the requested fragment.
        #[doc(hidden)]
        #[macro_export]
        macro_rules! __nekor_jumpout_template {
            (
                $target_edge:ident,
                for $target_impl:ident @ $target_jumpout_id:literal $(, $($target_fragment:tt)+)?
            ) => {
                $crate::__nekor_jumpout_fragment!(
                    $crate::__nekor_jumpout_symbol!(
                        $target_edge,
                        [< $target_impl >]:to_string "_" [< $target_jumpout_id >]:flatten:to_string
                    ),
                    $($($target_fragment)+)?
                )
            };
            ($target_edge:ident, { $target_anchor:ident } @ { $target_id:ident }, $($target_fragment:tt)*) => {
                $crate::__nekor_jumpout_fragment!(
                    $crate::__nekor_jumpout_symbol!(
                        $target_edge,
                        "{" [< $target_anchor >]:to_string "}_{" [< $target_id >]:to_string "}"
                    ),
                    $($target_fragment)*
                )
            };
            ($target_edge:ident, $($target_fragment:tt)*) => {
                $crate::__nekor_jumpout_fragment!(
                    $crate::__nekor_jumpout_symbol!(
                        $target_edge, "{type_symbol}_{jumpout_id}"
                    ),
                    $($target_fragment)*
                )
            };
        }

        /// Declare an external `c_void` symbol using the fixed edge template.
        macro_rules! declare {
            (
                $target_edge:ident,
                $target_vis:vis static $target_name:ident for $target_impl:ident @ $target_jumpout_id:literal
            ) => {
                unsafe extern "C" {
                    #[link_name = $crate::__nekor_jumpout_template!(
                        $target_edge, for $target_impl @ $target_jumpout_id
                    )]
                    $target_vis static $target_name: ::core::ffi::c_void;
                }
            };
        }

        // NOTE(rationale): Both direction wrappers expand declarations at the caller.
        pub(crate) use declare;
    }

    /// Templates for the entry into a jumpout excursion.
    pub mod forward {
        /// Emit the name, label, branch, or assembler directive for the forward edge.
        ///
        /// The available forms are `()`, `(:)`, `(branch)`, `(.global)`, `(.hidden)`, `(.type)`,
        /// and `(.size)`. Prefix a form with `for Context @ 42,` to use a fixed symbol identity.
        /// `template!(for Context @ 42)` gives the bare symbol name.
        #[macro_export]
        macro_rules! __nekor_jumpout_forward {
            ($($target_input:tt)*) => {
                $crate::__nekor_jumpout_template!(forward, $($target_input)*)
            };
        }

        /// Declare the fixed forward edge as an external `c_void` static.
        ///
        /// `declare!(pub static ENTRY for Context @ 42)` uses the label emitted by
        /// `template!(for Context @ 42, :)`. Use a fixed identity unique among linked jumpouts.
        /// The `.global` form makes the label visible across object files.
        macro_rules! declare {
            ($($target_input:tt)*) => {
                $crate::arch::x86_64::jumpout::edge::detail::declare!(forward, $($target_input)*);
            };
        }

        // NOTE(rationale): Jumpout implementations in this crate can name the entry address.
        pub(crate) use declare;

        // NOTE(rationale): Jumpout implementations in this crate can emit the entry edge.
        pub use crate::__nekor_jumpout_forward as template;
    }

    /// Templates for the continuation after a jumpout excursion.
    pub mod backward {
        /// Emit a backward-edge fragment using the same forms as the forward edge.
        #[macro_export]
        macro_rules! __nekor_jumpout_backward {
            ($($target_input:tt)*) => {
                $crate::__nekor_jumpout_template!(backward, $($target_input)*)
            };
        }

        /// Declare the fixed backward edge as an external `c_void` static.
        macro_rules! declare {
            ($($target_input:tt)*) => {
                $crate::arch::x86_64::jumpout::edge::detail::declare!(backward, $($target_input)*);
            };
        }

        // NOTE(rationale): Jumpout implementations in this crate can name the continuation address.
        pub(crate) use declare;

        // NOTE(rationale): Jumpout implementations in this crate can emit the continuation edge.
        pub use crate::__nekor_jumpout_backward as template;
    }
}

/// The extended anchor and two-stream patchzone for x86-64.
///
/// # Pointer-only example
///
/// This x86-64 implementation emits the pointer record. Its excursion and
/// continuation are defined at the forward and backward symbols in assembly.
///
/// ```rust,ignore
/// use nekor_aal_hotpatch::patch::jumpout::Jumpout;
///
/// struct Example;
///
/// // SAFETY: The record points to the forward symbol of the linked excursion.
/// unsafe impl Jumpout<{ tokel::stream!([< "example::Example" >]:hash[[fnv1a as u128]]) }> for Example {
///     #[unsafe(naked)]
///     #[unsafe(link_section = env!("KERNEL_PATCH_JUMPOUT_ANCHOR_SECTION"))]
///     unsafe extern "custom" fn here() {
///         core::arch::naked_asm!(
///             ".balign 8",
///             ".8byte example_jumpout_forward - .",
///             options(att_syntax)
///         )
///     }
/// }
/// ```
pub mod alternative {
    use core::{
        mem,
        pin::Pin,
        ptr::NonNull,
        sync::atomic::{AtomicU64, Ordering},
    };

    use nekor_aal_agnostic::{alignment::Alignment, rel_ptr::RelPtrMut};

    pub use crate::__nekor_jumpout_alternative as template;
    use crate::{
        arch::x86::Diversion,
        patch::jumpout::{
            Anchor,
            alternative::{Alternative, Stream},
        },
    };

    /// The machine-byte record at an x86-64 alternative jumpout anchor.
    ///
    /// On x86-64, an [`Alternative`] implementation emits this record in
    /// `.jumpout.offset`. Its prefix points to the aligned selector in `.jumpout`.
    ///
    /// # Layout
    ///
    /// | Byte offset | Rust field type | Assembler value |
    /// | --- | --- | --- |
    /// | 0 | [`Anchor`] | Relative pointer to the patchzone base |
    /// | 8 | [`Diversion`] | Complete selector word for the default stream |
    /// | 16 | [`Diversion`] | Complete selector word for the alternate stream |
    ///
    /// The record is 24 bytes and aligned to eight bytes. The pointer-only
    /// [`Anchor`] view covers its first eight bytes.
    ///
    /// # Executable selector
    ///
    /// The writable and executable patchzone begins with an aligned eight-byte selector.
    /// Its first five bytes encode `E9 rel32` and the remaining three encode `ud2; nop`.
    /// Both words in the anchor use this encoding. The assembler computes each displacement from
    /// the end of the five-byte branch to the corresponding in-zone label. The active
    /// word is initially a copy of the word for the selected stream.
    ///
    /// ```text
    /// patchzone:       jmp rel32 default     ; eight-byte selector including ud2 and nop
    /// default:          ...                  ; default stream
    ///                  jmp continuation
    /// alternate:       ...                  ; alternate stream
    ///                  jmp continuation
    /// ```
    #[repr(C)]
    pub struct AlternativeRecord {
        /// The shared jumpout prefix.
        pub target_patchsite: Anchor,

        /// The complete diversion word for the baseline stream.
        pub normal_jump: Diversion,

        /// The complete diversion word for the replacement stream.
        pub alternate_jump: Diversion,
    }

    impl AlternativeRecord {
        /// Replace the eight-byte diversion at the patchzone base with the selected jump word.
        ///
        /// # Panics
        ///
        /// Panics if aligning the anchor address would overflow the address space.
        ///
        /// # Safety
        ///
        /// For soundness purposes, the following must be satisfied:
        ///
        /// * The executable address of the patchzone must be writable and its selector must be
        ///   updated atomically.
        /// * The instruction update must be published according to the processor's
        ///   cross-modifying-code requirements.
        /// * Each stream must remain valid while a processor could still execute it.
        #[inline]
        pub unsafe fn select<J, const ID: u128>(target_stream: Stream)
        where
            J: Alternative<ID>,
        {
            let target_address = J::here as *mut Self;
            let aligned_address = Alignment::<{ mem::align_of::<Self>() }>::checked_up(target_address.addr())
                .expect("the aligned record lies within the anchor");

            // SAFETY:
            //
            // * The function address is non-null and the aligned record lies within the anchor.
            let target_address = unsafe { NonNull::new_unchecked(target_address.with_addr(aligned_address)) };

            // SAFETY:
            //
            // * The implementation emits the aligned record in statically backed storage.
            let target_record = unsafe { target_address.as_ref() };

            let Self {
                target_patchsite: Anchor(target_patchzone),
                normal_jump,
                alternate_jump,
            } = target_record;

            let target_patchzone = RelPtrMut::base(Pin::static_ref(target_patchzone));

            let diversion = match target_stream {
                Stream::Default => normal_jump,
                Stream::Alternate => alternate_jump,
            };

            // SAFETY:
            //
            // * The implementation supplies an initialized, aligned selector. The caller provides
            //   writable storage and publishes the instruction update.
            unsafe { AtomicU64::from_ptr(target_patchzone.cast()) }.store(diversion.word(), Ordering::Release);
        }
    }

    const _: () = {
        assert!(
            mem::size_of::<Anchor>() == 8,
            "The pointer-only record occupies eight bytes"
        );
        assert!(
            mem::offset_of!(AlternativeRecord, normal_jump) == 8,
            "The normal word follows the prefix"
        );
        assert!(
            mem::offset_of!(AlternativeRecord, alternate_jump) == 16,
            "The alternate word follows the normal word"
        );
        assert!(
            mem::size_of::<AlternativeRecord>() == 24,
            "The extended record occupies 24 bytes"
        );
        assert!(
            mem::align_of::<AlternativeRecord>() == 8,
            "The extended record is aligned to eight bytes"
        );
    };
}

/// Emit the body of an alternative's naked `Jumpout::here` function.
///
/// The `match` clause names the Jumpout ID and the two instruction streams emitted in the
/// patchzone. The alternate arm's guard selects the initial stream. The optional `use(...)`
/// clause supplies assembly operands. Each stream ends in a generated jump to the
/// backward symbol.
///
/// The `macro name { ... }` form defines a local macro from the stream and operand
/// clauses. Invoke it with `name!(ID)` from each Jumpout that uses those streams.
#[doc(hidden)]
#[macro_export]
macro_rules! __nekor_jumpout_alternative {
    (
        $(
            #[$target_meta:meta]
        )*

        macro $target_name:ident {
            $($target_body:tt)+
        }
        $(use (
            $($target_operands:tt)*
        ))?
    ) => {
        $(#[$target_meta])*
        macro_rules! $target_name {
            ($target_id:path) => {
                $crate::__nekor_jumpout_alternative! {
                    match $target_id {
                        $($target_body)+
                    }
                    $(use ($($target_operands)*))?
                }
            };
        }
    };
    (
        match $target_id:path {
            Stream::Default => {
                $($target_default:expr),+ $(,)?
            }
            $(,)?
            Stream::Alternate if $target_use_alternate:expr => {
                $($target_alternate:expr),+ $(,)?
            }
            $(,)?
        }
        $(use (
            $($target_operands:tt)*
        ))?
    ) => {
        ::core::arch::naked_asm!(
            ".balign {record_alignment}",
            concat!(".8byte ", $crate::arch::x86_64::jumpout::edge::forward::template!({anchor} @ {jumpout_id},), " - ."),
            ".byte {jump_opcode}",
            ".4byte 1f - (3f + {jump_size})",
            ".2byte {ud2_opcode}",
            ".byte {nop_opcode}",
            ".byte {jump_opcode}",
            ".4byte 2f - (3f + {jump_size})",
            ".2byte {ud2_opcode}",
            ".byte {nop_opcode}",

            concat!(".pushsection ", env!("KERNEL_PATCH_JUMPOUT_SECTION"), ", \"awx\", @progbits"),
            ".balign {selector_alignment}",
            $crate::arch::x86_64::jumpout::edge::forward::template!({anchor} @ {jumpout_id}, .global),
            $crate::arch::x86_64::jumpout::edge::forward::template!({anchor} @ {jumpout_id}, .hidden),
            $crate::arch::x86_64::jumpout::edge::forward::template!({anchor} @ {jumpout_id}, .type),
            $crate::arch::x86_64::jumpout::edge::forward::template!({anchor} @ {jumpout_id}, :),
            "3:",
            ".byte {jump_opcode}",
            ".if {initial_alternate}",
            ".4byte 2f - (3b + {jump_size})",
            ".else",
            ".4byte 1f - (3b + {jump_size})",
            ".endif",
            ".2byte {ud2_opcode}",
            ".byte {nop_opcode}",

            "1:",
            $($target_default,)+
            $crate::arch::x86_64::jumpout::edge::backward::template!({anchor} @ {jumpout_id}, branch),
            "2:",
            $($target_alternate,)+
            $crate::arch::x86_64::jumpout::edge::backward::template!({anchor} @ {jumpout_id}, branch),

            $crate::arch::x86_64::jumpout::edge::forward::template!({anchor} @ {jumpout_id}, .size),
            ".popsection",
            anchor = sym <Self as $crate::patch::jumpout::Jumpout<{ $target_id }>>::here,
            jumpout_id = const $target_id,
            record_alignment = const ::core::mem::align_of::<$crate::arch::x86_64::jumpout::alternative::AlternativeRecord>(),
            selector_alignment = const ::core::mem::align_of::<::core::sync::atomic::AtomicU64>(),
            jump_opcode = const $crate::arch::x86::X86::OPCODE_JMP_REL32,
            jump_size = const $crate::arch::x86::X86::MNEMONIC_JMP_REL32_SIZE,
            ud2_opcode = const $crate::arch::x86::X86::OPCODE_UD2,
            nop_opcode = const $crate::arch::x86::X86::OPCODE_NOP,
            initial_alternate = const {
                let use_alternate: bool = $target_use_alternate;

                use_alternate as u8
            },
            options(att_syntax),
            $($($target_operands)*)?
        )
    };
}

#[cfg(test)]
#[cfg(not(miri))]
mod tests {
    use core::{arch, ffi};

    use super::edge::{backward, forward};

    arch::global_asm!(
        forward::template!(for Fixture @ 42, .global),
        forward::template!(for Fixture @ 42, .hidden),
        forward::template!(for Fixture @ 42, .type),
        forward::template!(for Fixture @ 42, :),
        "movl $42, %eax",
        backward::template!(for Fixture @ 42, branch),
        forward::template!(for Fixture @ 42, .size),
        backward::template!(for Fixture @ 42, .global),
        backward::template!(for Fixture @ 42, .hidden),
        backward::template!(for Fixture @ 42, .type),
        backward::template!(for Fixture @ 42, :),
        "retq",
        backward::template!(for Fixture @ 42, .size),
        options(att_syntax)
    );

    forward::declare!(static ENTRY for Fixture @ 42);
    backward::declare!(static CONTINUATION for Fixture @ 42);

    unsafe extern "sysv64" {
        /// Execute the forward edge of the test excursion.
        #[link_name = forward::template!(for Fixture @ 42)]
        fn fixture() -> u32;
    }

    /// Verify that both static declarations resolve to the emitted edge labels.
    #[test]
    fn declared_edges_use_their_assembly_symbols() {
        assert_eq!(
            forward::template!(),
            concat!(
                env!("KERNEL_PATCH_PATCHSITE_SYMBOL"),
                "_{type_symbol}_{jumpout_id}_jumpout_forward",
            ),
        );
        assert_eq!(
            backward::template!(),
            concat!(
                env!("KERNEL_PATCH_PATCHSITE_SYMBOL"),
                "_{type_symbol}_{jumpout_id}_jumpout_backward",
            ),
        );

        let entry: *const ffi::c_void = &raw const ENTRY;
        let continuation: *const ffi::c_void = &raw const CONTINUATION;

        assert_eq!(entry, fixture as *const ffi::c_void);
        assert_ne!(entry, continuation);

        // SAFETY:
        //
        // * The assembly defines `fixture` with the SysV64 return convention.
        // * The excursion loads the return value into `EAX` and branches to `retq`.
        assert_eq!(unsafe { fixture() }, 42);
    }
}
