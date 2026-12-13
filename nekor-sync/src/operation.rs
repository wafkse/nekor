//! Cooperative driving of scoped operations in nested execution.
//!
//! An interrupt can suspend an operation at a point where it holds a resource needed by the
//! interrupting context. Waiting for the suspended owner cannot resolve that dependency.
//! [`Operation`] divides work into bounded steps, with committed state that a nested driver
//! can use to advance the operation or release the resource it needs.
//!
//! # Publication and driving authority
//!
//! A [`Chain`](scope::Chain) refers to the active operation descriptors on the current processor.
//! Each scope pins an [`Active`](scope::Active) descriptor in scope-owned storage before linking
//! it at the head. The entries are operations. A list, lock, or other shared object can have
//! several entries associated with it, using stable storage addresses to distinguish
//! different dependencies. The chain itself is processor-local and does not own those objects.
//!
//! Different operations coexist on the chain through an erased descriptor prefix. The prefix
//! carries the previous link, the dependency address and a callback that recovers the concrete
//! descriptor type. The working state and completion output remain typed by [`Operation`].
//!
//! The descriptor phase is `Ready` at a committed driving boundary. All information required
//! by the next driver is then in the working state, and the previous driver's mutable borrow has
//! ended. The owner calls [`Operation::step`]. A nested context searches for the dependency and
//! calls [`Operation::help`], which may perform different work to resolve it. Either driver
//! acquires authority by changing `Ready` to `Running` atomically. Release publication makes the
//! committed state available when the turn ends.
//!
//! A `Running` descriptor still belongs to its driver. In particular, a driver can be
//! interrupted after changing an atomic value but before recording that change in its working
//! state. Acquiring the state in that interval would both alias the driver's mutable borrow and
//! risk repeating the atomic effect. An attempted takeover reports
//! [`Drive::Running`](scope::Drive::Running).
//!
//! [`Progress`] describes the implementation's result after acquiring a turn. An advanced or
//! blocked step publishes `Ready` again. Completion stores the output and publishes `Finished`.
//! [`Drive`](scope::Drive) describes the surrounding attempt, including observations where no
//! step ran, such as `Running` or a previously finished operation. An unwinding turn publishes
//! `Unwound`, which reports `Drive::Blocked` on later attempts because the working state may be
//! partially updated.
//!
//! # Nested execution
//!
//! Suppose a reader records a cursor and a read reservation in its working state, then
//! publishes `Ready` between reads. An interrupt that needs the reservation released can find
//! that descriptor and drive its helping step. The helper can invalidate the saved cursor,
//! release the reservation, and publish `Ready` with a restart recorded. When the original owner
//! resumes, it acquires a new turn and reads that state before attempting another access.
//!
//! A helper can also finish the operation. Completion publishes the result to the original
//! scope and leaves the descriptor in place. The owner withdraws the descriptor before taking
//! the result or dropping its storage. Pinning keeps descriptor addresses stable while
//! published. Strict nesting ensures an inner context finishes searching or driving the chain
//! before an outer scope withdraws. Processor affinity keeps those active scopes on the same
//! chain, and a published scope must end before its context parks out of nesting order.
//!
//! A helping search stops at the first matching turn that reports progress or completion. It
//! can continue past a busy or blocked descriptor to an older entry. An operation that cannot
//! be helped, or a dependency on another processor, can leave the caller blocked. The
//! mechanism grants exclusive access to working state and reports these outcomes. Eventual
//! completion depends on the operation and its execution context.

pub mod scope;

/// The result of a step taken with exclusive driving authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress<T> {
    /// The operation committed progress and can be stepped again.
    Advanced,
    /// The operation reached a resumable state and needs a condition to change.
    Blocked,
    /// The operation finished and produced its output.
    Complete(T),
}

/// An operation driven in bounded steps on its owning processor.
///
/// The state is authoritative at every step boundary. An implementation can
/// specialize helping to resolve a dependency without following the owner's
/// usual path.
///
/// # Safety
///
/// For soundness purposes, the following must be satisfied:
///
/// * Each step must leave any state needed by the next driver in the working state. A step may
///   temporarily keep unfinished work in its own frame.
/// * Access to shared objects must follow their own synchronization contracts. The driving turn
///   grants exclusive access only to this operation's state.
/// * Neither stepping method may wait for a suspended context or park while a published operation
///   scope is live.
/// * Completion must settle the operation's outstanding obligations. If a step can unwind, its
///   unwinding path must preserve the obligations needed for the enclosing scope to exit safely.
pub unsafe trait Operation {
    /// The operation's working state shared across driving turns.
    type State;

    /// The result delivered to the owner when its scope ends.
    type Output;

    /// Advance the operation from its committed state.
    fn step(state: &mut Self::State) -> Progress<Self::Output>;

    /// Advance the operation on behalf of its suspended context.
    #[inline]
    fn help(state: &mut Self::State) -> Progress<Self::Output> {
        Self::step(state)
    }
}
