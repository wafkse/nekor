#![no_std]

//! Processor identifiers and their allocation.

mod domain;

pub mod limit;

pub mod processor;

pub mod prelude {
    pub use crate::{
        limit::Cores,
        processor::{CoreId, Handout, Reutilization},
    };
}
