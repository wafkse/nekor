#![no_std]

//! Type-oriented processor-local storage.
//!
//! The [`Local` derive](derive@local::Local) emits a private initialized static in the
//! platform's LOCAL input section. Rust assigns the static its link name. The
//! linker collects the declarations into the template, and each accessor binds
//! to its own declaration by symbol.
//!
//! Use `#[local(constructor = new, heart)]` for state that belongs in the
//! page-isolated heart-local prefix. The ordinary accessor still requires the
//! processor's full LOCAL mapping and trusted architectural base.
//!
//! The bootloader and machine entry must establish the permanent copy and its
//! projection before ordinary code can access it.
//!
//! Kernel crates that declare LOCAL objects depend on `nekor-aal-local`
//! directly. A declaration on a target with LOCAL projection looks like this.
//!
//! ```ignore
//! use core::{cell::Cell, marker::PhantomData};
//! use nekor_aal_local::local::Local;
//!
//! #[derive(Local)]
//! #[local(constructor = new)]
//! struct Counter(Cell<u32>, PhantomData<*mut ()>);
//!
//! impl Counter {
//!     const fn new() -> Self {
//!         Self(Cell::new(0), PhantomData)
//!     }
//! }
//! ```

pub mod arch;
pub mod local;
pub mod template;

pub mod prelude {
    //! Declaration and duplication contracts for processor-local objects.

    pub use crate::{local::Local, template::Template};
}
