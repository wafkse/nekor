//! Architecture-specific projection of a linked LOCAL symbol.

#[cfg(all(target_arch = "x86_64", target_os = "none", not(any(usermode, miri))))]
pub mod x86_64;

#[cfg(not(all(target_arch = "x86_64", target_os = "none", not(any(usermode, miri)))))]
/// Reject LOCAL access when the target supplies no symbol projection.
#[doc(hidden)]
#[macro_export]
macro_rules! __nekor_local_address {
    ($template_symbol:path, $target_type:ty) => {
        ::core::compile_error!("this target has no LOCAL address projection")
    };
}
