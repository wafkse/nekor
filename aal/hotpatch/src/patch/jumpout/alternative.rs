//! Alternative jumpout instruction streams.

use crate::patch::jumpout::Jumpout;

/// A jumpout with two linked instruction streams that share a continuation.
///
/// # Safety
///
/// For soundness purposes, the following must be satisfied:
///
/// * The anchor record and executable selector must conform to the target architecture's
///   alternative layout.
/// * The selector must initially jump to one of the two streams.
/// * Both streams must satisfy the jumpout's architectural contract.
///
/// *Note.* This builds on top of [`Jumpout`]. See its documentation for additional information.
pub unsafe trait Alternative<const ID: u128>: Jumpout<ID> {}

/// The instruction stream selected by an alternative jumpout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    /// The baseline instruction stream.
    Default,

    /// The replacement instruction stream.
    Alternate,
}
