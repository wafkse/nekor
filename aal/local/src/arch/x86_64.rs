//! Project a LOCAL symbol using the installed GS base.

#[doc(hidden)]
pub use nekor_aal_arch::x86_64::instruction::fsgsbase::rdgsbase;

/// Project the template symbol into the current processor's LOCAL copy.
///
/// Entry must enable FSGSBASE and set the GS base to the difference between
/// the copy base and the relocated template base. The mapping owner must
/// expose the copy's provenance before access.
#[doc(hidden)]
#[macro_export]
macro_rules! __nekor_local_address {
    ($template_symbol:path, $target_type:ty) => {{
        let copy_displacement = $crate::arch::x86_64::rdgsbase();
        let projected_address: ::core::primitive::usize;

        ::core::arch::asm!(
            "leaq {template_symbol}(%rip), {projected_address}",
            "addq {copy_displacement}, {projected_address}",
            template_symbol = sym $template_symbol,
            projected_address = out(reg) projected_address,
            copy_displacement = in(reg) copy_displacement,
            options(att_syntax, nostack, nomem),
        );

        ::core::ptr::with_exposed_provenance::<$target_type>(projected_address)
    }};
}
