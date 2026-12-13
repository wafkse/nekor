//! Publication, driving authority, and withdrawal for [`Operation`] scopes.
//!
//! Ordinary LOCAL storage holds the head of the active descriptor chain on each processor.
//! Publishing a scope saves the previous head, initializes and pins its [`Active`]
//! descriptor, and publishes the new head with Release ordering. A nested search loads that
//! head with Acquire ordering before following descriptor links. Withdrawal restores the
//! saved head. Strict stack nesting permits these head updates to use stores because nested
//! scopes finish and restore their own predecessors before an ancestor resumes.
//!
//! The head protects discoverability. The separate descriptor phase protects the working
//! state, which a nested context can encounter even when no head update occurred. A driver
//! claims `Ready` with an acquiring compare-and-exchange and publishes `Ready` or `Finished` with
//! a Release store after ending the mutable state borrow. If a claimed turn unwinds, its
//! guard publishes `Unwound` and the operation is no longer driveable.
//!
//! Withdrawal synchronizes with the last publication of the phase before the owner can
//! take an output or drop its working state. The descriptor stays pinned through this
//! synchronization. The caller must settle any obligation that requires a live descriptor,
//! including on unwind, before it allows the scope to withdraw.
//!
//! [`Chain::with`] borrows the installed chain on the kernel. Hosted callers receive an empty
//! stack-owned chain and can pass that same borrow to nested scopes when exercising the
//! mechanism without machine entry.

use core::{
    cell::UnsafeCell,
    ffi::c_void,
    marker::{PhantomData, PhantomPinned},
    mem,
    pin::{Pin, pin},
    ptr::{self, NonNull},
    sync::atomic::{AtomicPtr, AtomicU8, Ordering},
};

#[cfg(all(target_os = "none", not(any(usermode, miri))))]
use nekor_aal_local::{local::Local, template::Template};

use crate::operation::{Operation, Progress};

/// The observation or result of attempting to drive a published operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drive {
    /// A step committed progress.
    Advanced,
    /// The operation cannot advance until a condition changes or the scope exits.
    Blocked,
    /// A context still owns the current driving turn.
    Running,
    /// This turn published the output for the owner.
    Complete,
    /// An earlier turn published the output.
    AlreadyComplete,
}

/// Run a scope with a published, pinned operation descriptor.
///
/// A nested context can help as soon as the descriptor is published. The scope
/// takes the output after unlinking the descriptor. An unfinished operation
/// yields `None` if its owner can safely abandon it. A step that unwinds leaves
/// its entry blocked for the rest of the scope.
///
/// # Safety
///
/// For soundness purposes, the following must be satisfied:
///
/// * Ordinary LOCAL access must be installed. The scope and any nested contexts using the chain
///   must remain on the same processor.
/// * Entry, normal exit and unwind must respect active stack nesting. A context with a published
///   descriptor must exit its scope before parking or allowing an ancestor to resume out of order.
/// * The dependency must identify stable, nonzero-sized storage for the duration of the scope. Use
///   distinct addresses when helpers must distinguish independent kinds of work on the same object.
/// * On every exit, including unwind, there must be no unfinished obligation that requires the
///   descriptor to remain published or the operation to be driven again. This condition must hold
///   even if a nested context helps after the body returns and before withdrawal.
#[cfg(all(target_os = "none", not(any(usermode, miri))))]
#[inline]
pub unsafe fn enter<O>(dependency: &impl Sized, state: O::State, run: impl FnOnce(Pin<&Active<O>>)) -> Option<O::Output>
where
    O: Operation,
{
    // SAFETY:
    //
    // * The caller supplies the installation, nesting and settlement guarantees.
    unsafe { Chain::local().enter::<O>(dependency, state, run) }
}

/// Try to advance an active operation for the same dependency.
///
/// Search begins at the innermost scope. Busy, blocked and already completed
/// entries permit searching older scopes. If no step advances or completes,
/// report the nearest matching entry's status. Return `None` if no
/// descriptor names the dependency.
///
/// # Safety
///
/// For soundness purposes, the following must be satisfied:
///
/// * Ordinary LOCAL access must be installed on the current processor.
/// * The calling context must run within the published scopes' strictly nested execution. It must
///   return before any suspended owner can withdraw its descriptor or resume out of order.
/// * The dependency must identify the same nonzero-sized storage used when publishing the
///   operations to be helped.
#[cfg(all(target_os = "none", not(any(usermode, miri))))]
#[inline]
#[must_use]
pub unsafe fn help(dependency: &impl Sized) -> Option<Drive> {
    Chain::local().help(dependency)
}

/// The typed descriptor owned by a published operation scope.
#[repr(C)]
// NOTE(invariant): The initial Link field is published only while this
// descriptor is pinned. The phase controls access to the state and output.
pub struct Active<O>
where
    O: Operation,
{
    /// The part of the descriptor shared by all chain entries.
    link: Link,

    /// The driving turn and completion state.
    phase: AtomicPhase,

    /// The committed working state and optional completion value.
    storage: UnsafeCell<(O::State, Option<O::Output>)>,

    /// Prevents moving the descriptor while its address is published.
    pin: PhantomPinned,
}

impl<O> Active<O>
where
    O: Operation,
{
    /// Try the owner's next step without waiting for driving authority.
    #[inline]
    #[must_use]
    pub fn step(self: Pin<&Self>) -> Drive {
        let target_operation = self.get_ref();

        target_operation.drive(O::step)
    }

    /// Try to help the typed operation behind the link.
    #[inline]
    unsafe fn help(link: NonNull<Link>) -> Drive {
        let target_operation = link.cast::<Self>();

        // SAFETY:
        //
        // * This callback is paired with the link of a pinned descriptor of this type. Publication
        //   used a pointer to the entire descriptor.
        // * Strict nesting keeps the owner suspended and its storage live.
        let target_operation = unsafe { target_operation.as_ref() };

        target_operation.drive(O::help)
    }

    /// Claim the state for a step or report the phase that prevented the claim.
    #[inline]
    fn drive(&self, step: impl FnOnce(&mut O::State) -> Progress<O::Output>) -> Drive {
        let Self { phase, storage, .. } = self;

        let turn = match phase.claim() {
            Phase::Ready => Turn(phase, Phase::Unwound),
            Phase::Running => return Drive::Running,
            Phase::Finished => return Drive::AlreadyComplete,
            Phase::Unwound => return Drive::Blocked,
        };

        let (next_phase, outcome) = {
            // SAFETY:
            //
            // * The successful claim excludes other drivers until the turn publishes a new phase.
            //   The scope cannot withdraw during the turn.
            let (state, output) = unsafe { storage.get().as_mut_unchecked() };

            match step(state) {
                Progress::Advanced => (Phase::Ready, Drive::Advanced),
                Progress::Blocked => (Phase::Ready, Drive::Blocked),
                Progress::Complete(value) => {
                    *output = Some(value);

                    (Phase::Finished, Drive::Complete)
                },
            }
        };

        turn.publish(next_phase);

        outcome
    }
}

/// The published state of a descriptor between attempts to drive it.
#[derive(Clone, Copy)]
#[repr(u8)]
enum Phase {
    /// The working state is committed and available to a driver.
    Ready,
    /// A driver has exclusive access to the working state.
    Running,
    /// The output has been published.
    Finished,
    /// A driver unwound before committing the next state.
    Unwound,
}

/// Stores the descriptor phase in an atomic byte.
// NOTE(invariant): The stored byte is always the discriminant of a Phase.
struct AtomicPhase(AtomicU8);

impl AtomicPhase {
    /// Initialize a descriptor that can be claimed when published.
    #[inline]
    const fn new() -> Self {
        Self(AtomicU8::new(Phase::Ready as u8))
    }

    /// Observe the previous phase. A previous `Ready` grants the driving turn.
    #[inline]
    fn claim(&self) -> Phase {
        let Self(phase) = self;

        match phase.compare_exchange(
            Phase::Ready as u8,
            Phase::Running as u8,
            Ordering::Acquire,
            Ordering::Acquire,
        ) {
            Ok(_) => Phase::Ready,
            // SAFETY:
            //
            // * The atomic byte is initialized and written only with Phase discriminants. Phase
            //   uses the u8 representation.
            Err(observed) => unsafe { mem::transmute::<u8, Phase>(observed) },
        }
    }

    /// Publish the phase and the preceding effects on the working state.
    #[inline]
    fn publish(&self, next_phase: Phase) {
        let Self(phase) = self;

        phase.store(next_phase as u8, Ordering::Release);
    }
}

/// The heterogeneous prefix of a pinned descriptor.
// NOTE(invariant): The callback accepts the containing descriptor's address.
// The dependency and previous link remain valid while the entry is published.
struct Link {
    /// The address used to match requests to help this operation.
    dependency: NonNull<c_void>,

    /// The entry that was innermost before this descriptor was published.
    previous: *mut Link,

    /// The callback that recovers the concrete operation type.
    help: unsafe fn(NonNull<Link>) -> Drive,
}

/// Publishes the next phase after the mutable state borrow ends.
// NOTE(invariant): The phase is Running and this turn is its sole publisher.
struct Turn<'a>(&'a AtomicPhase, Phase);

impl Turn<'_> {
    /// Commit the phase reached by a returning step.
    #[inline]
    fn publish(mut self, next_phase: Phase) {
        let Self(_, phase) = &mut self;

        *phase = next_phase;
    }
}

impl Drop for Turn<'_> {
    #[inline]
    fn drop(&mut self) {
        let &mut Self(phase, next_phase) = self;

        phase.publish(next_phase);
    }
}

/// Unlinks an operation when its enclosing scope exits.
// NOTE(invariant): The guard belongs to the scope that published the current
// head. Nested publications must withdraw before this guard runs.
struct Withdrawal<'a>(&'a AtomicPtr<Link>, *mut Link, &'a AtomicPhase);

impl Drop for Withdrawal<'_> {
    #[inline]
    fn drop(&mut self) {
        let &mut Self(head, previous, phase) = self;

        head.store(previous, Ordering::Release);

        let AtomicPhase(phase) = phase;

        // NOTE: Synchronize with the last driver before the typed storage
        // is accessed or dropped, including when the scope unwinds.
        phase.load(Ordering::Acquire);
    }
}

/// The innermost active descriptor on the owning processor.
// NOTE(invariant): A non-null head points to a live, pinned descriptor with
// a finite chain of predecessor links that are withdrawn in reverse order.
struct Head(AtomicPtr<Link>, PhantomData<*mut ()>);

impl Head {
    /// Initialize an empty chain with no dependency on its source address.
    #[inline]
    const fn new() -> Self {
        Self(AtomicPtr::new(ptr::null_mut()), PhantomData)
    }

    /// Publish for the duration of a nested execution scope.
    #[inline]
    fn enter<O>(
        &self,
        dependency: NonNull<c_void>,
        state: O::State,
        run: impl FnOnce(Pin<&Active<O>>),
    ) -> Option<O::Output>
    where
        O: Operation,
    {
        let Self(head, _) = self;

        let previous = head.load(Ordering::Acquire);

        let link = Link {
            dependency,

            previous,

            help: Active::<O>::help,
        };

        let operation = pin!(Active::<O> {
            link,

            phase: AtomicPhase::new(),

            storage: UnsafeCell::new((state, None)),

            pin: PhantomPinned,
        });
        let operation = operation.as_ref();

        let Active { phase, storage, .. } = operation.get_ref();

        let withdrawal = Withdrawal(head, previous, phase);

        let published_link = NonNull::from_ref(operation.get_ref()).cast::<Link>();

        // NOTE: A nested scope may run between the load and store. It restores
        // the previous head before returning control to this scope.
        head.store(published_link.as_ptr(), Ordering::Release);
        run(operation);
        drop(withdrawal);

        // SAFETY:
        //
        // * Withdrawal prevents future discovery. Strict nesting guarantees any prior helper has
        //   returned before this scope can continue.
        // * The callback borrows the descriptor only during the scope.
        let (_, output) = unsafe { storage.get().as_mut_unchecked() };

        output.take()
    }

    /// Search for a matching descriptor that can make progress.
    #[inline]
    fn help(&self, dependency: NonNull<c_void>) -> Option<Drive> {
        let Self(head, _) = self;

        let mut current = NonNull::new(head.load(Ordering::Acquire));
        let mut nearest = None;

        while let Some(link) = current {
            // SAFETY:
            //
            // * The acquire load observes publication. The owner of this link and each predecessor
            //   remains live until the helper returns.
            let &Link {
                dependency: target_dependency,
                previous,
                help,
            } = unsafe { link.as_ref() };

            current = NonNull::new(previous);

            if target_dependency == dependency {
                // SAFETY:
                //
                // * The callback and link belong to the same pinned descriptor.
                // * The callback claims the working state before using it.
                let outcome = unsafe { help(link) };

                match outcome {
                    Drive::Advanced | Drive::Complete => return Some(outcome),
                    Drive::Blocked | Drive::Running | Drive::AlreadyComplete => {
                        nearest.get_or_insert(outcome);
                    },
                }
            }
        }

        nearest
    }
}

// SAFETY:
//
// * The only initializer of Head is an empty chain with a null pointer.
// * Each processor gets its own atomic head, and no link is copied.
#[cfg(all(target_os = "none", not(any(usermode, miri))))]
unsafe impl Template for Head {}

/// A chain of active operations confined to the executing processor.
#[cfg_attr(all(target_os = "none", not(any(usermode, miri))), derive(Local), local(constructor = new))]
// NOTE(invariant): Each installed chain belongs to the executing processor.
pub struct Chain(Head);

impl Chain {
    /// Start with an empty chain.
    #[cfg(all(target_os = "none", not(any(usermode, miri))))]
    #[inline]
    const fn new() -> Self {
        Self(Head::new())
    }

    /// Borrow the active chain for synchronous execution.
    ///
    /// Kernel entry establishes ordinary LOCAL access before execution reaches
    /// this method. Hosted execution uses an empty stack-owned chain for the
    /// duration of the callback. Nested hosted scopes can use that same borrow.
    #[inline]
    pub fn with<R>(run: impl FnOnce(&Self) -> R) -> R {
        cfg_select! {
            all(target_os = "none", not(any(usermode, miri))) => run(Self::local()),
            _ => run(&Self(Head::new())),
        }
    }

    /// Publish an operation on this chain for the duration of a callback.
    ///
    /// The output is taken only after withdrawal. The result is absent if the
    /// callback exits without completing the operation.
    ///
    /// # Safety
    ///
    /// For soundness purposes, the following must be satisfied:
    ///
    /// * The supplied dependency denotes stable, nonzero-sized storage throughout the scope.
    /// * The scope respects active stack nesting, including on unwind, and exits before parking.
    /// * On exit and unwind, the operation has no outstanding obligation requiring it to remain
    ///   published. This also covers a nested helper intervening before withdrawal.
    #[inline]
    pub unsafe fn enter<O>(
        &self,
        dependency: &impl Sized,
        state: O::State,
        run: impl FnOnce(Pin<&Active<O>>),
    ) -> Option<O::Output>
    where
        O: Operation,
    {
        let Self(head) = self;

        let dependency = NonNull::from_ref(dependency).cast::<c_void>();

        head.enter::<O>(dependency, state, run)
    }

    /// Attempt a driving turn for an active operation matching the supplied storage.
    ///
    /// If inner matching operations are unavailable, older scopes can still
    /// make progress. When none does, report the nearest matching outcome.
    #[inline]
    #[must_use]
    pub fn help(&self, dependency: &impl Sized) -> Option<Drive> {
        let Self(head) = self;

        let dependency = NonNull::from_ref(dependency).cast::<c_void>();

        head.help(dependency)
    }
}

#[cfg(test)]
mod tests {
    use core::{cell::Cell, marker::PhantomData, panic::AssertUnwindSafe};
    use std::panic::catch_unwind;

    use super::*;

    /// Requires a helper to commit completion after two resumable turns.
    struct Count;

    // SAFETY:
    //
    // * The count records all progress and the steps never wait.
    unsafe impl Operation for Count {
        type Output = u32;
        type State = u32;

        fn step(_: &mut Self::State) -> Progress<Self::Output> {
            Progress::Blocked
        }

        fn help(state: &mut Self::State) -> Progress<Self::Output> {
            *state += 1;

            match *state {
                2 => Progress::Complete(*state),
                _ => Progress::Advanced,
            }
        }
    }

    /// Observes an interruption while a descriptor owns driving authority.
    struct Probe<'a>(pub PhantomData<&'a Head>);

    // SAFETY:
    //
    // * The step performs a bounded helping pass and keeps no state between turns.
    unsafe impl<'a> Operation for Probe<'a> {
        type Output = Option<Drive>;
        type State = (&'a Head, NonNull<c_void>);

        fn step(state: &mut Self::State) -> Progress<Self::Output> {
            let &mut (head, dependency) = state;

            Progress::Complete(head.help(dependency))
        }
    }

    #[test]
    fn nested_help_matches_dependencies_and_delivers_output_once() {
        let head = Head::new();
        let first = Cell::new(0);
        let second = Cell::new(0);
        let first = NonNull::from_ref(&first).cast::<c_void>();
        let second = NonNull::from_ref(&second).cast::<c_void>();

        let output = head.enter::<Count>(first, 0, |parent| {
            assert_eq!(parent.step(), Drive::Blocked);

            let child_output = head.enter::<Probe<'_>>(second, (&head, second), |child| {
                assert_eq!(head.help(first), Some(Drive::Advanced));
                assert_eq!(child.step(), Drive::Complete);
                assert_eq!(head.help(first), Some(Drive::Complete));
            });

            assert_eq!(child_output, Some(Some(Drive::Running)));
            assert_eq!(head.help(second), None);
            assert_eq!(head.help(first), Some(Drive::AlreadyComplete));
            assert_eq!(parent.step(), Drive::AlreadyComplete);
        });

        assert_eq!(output, Some(2));
        assert_eq!(head.help(first), None);
    }

    #[test]
    fn running_entry_does_not_hide_an_older_matching_entry() {
        let head = Head::new();
        let dependency = Cell::new(0);
        let dependency = NonNull::from_ref(&dependency).cast::<c_void>();

        let output = head.enter::<Count>(dependency, 1, |_| {
            let child_output = head.enter::<Probe<'_>>(dependency, (&head, dependency), |_| {
                assert_eq!(head.help(dependency), Some(Drive::Complete));
            });

            assert_eq!(child_output, Some(Some(Drive::Complete)));
        });

        assert_eq!(output, Some(2));
        assert_eq!(head.help(dependency), None);
    }

    #[test]
    fn completed_entry_does_not_hide_an_older_matching_entry() {
        let head = Head::new();
        let dependency = Cell::new(0);
        let dependency = NonNull::from_ref(&dependency).cast::<c_void>();

        let parent_output = head.enter::<Count>(dependency, 0, |_| {
            let child_output = head.enter::<Count>(dependency, 1, |child| {
                assert_eq!(head.help(dependency), Some(Drive::Complete));
                assert_eq!(child.step(), Drive::AlreadyComplete);
                assert_eq!(head.help(dependency), Some(Drive::Advanced));
                assert_eq!(head.help(dependency), Some(Drive::Complete));
                assert_eq!(head.help(dependency), Some(Drive::AlreadyComplete));
            });

            assert_eq!(child_output, Some(2));
        });

        assert_eq!(parent_output, Some(2));
        assert_eq!(head.help(dependency), None);
    }

    /// Checks that state destruction happens after withdrawal.
    struct CheckWithdrawal<'a>(pub &'a Head, pub NonNull<c_void>, pub &'a Cell<bool>);

    impl Drop for CheckWithdrawal<'_> {
        fn drop(&mut self) {
            let &mut Self(head, dependency, withdrawn) = self;

            assert_eq!(head.help(dependency), None);
            withdrawn.set(true);
        }
    }

    /// Returns a reference owned independently of its descriptor.
    struct Finish<'a>(pub PhantomData<&'a Head>);

    // SAFETY:
    //
    // * The step returns a borrowed result without leaving pending work.
    unsafe impl<'a> Operation for Finish<'a> {
        type Output = &'a Cell<bool>;
        type State = CheckWithdrawal<'a>;

        fn step(state: &mut Self::State) -> Progress<Self::Output> {
            let &mut CheckWithdrawal(_, _, withdrawn) = state;

            Progress::Complete(withdrawn)
        }
    }

    #[test]
    fn withdrawn_state_is_destroyed_before_delivering_the_output() {
        let head = Head::new();
        let withdrawn = Cell::new(false);
        let dependency = NonNull::from_ref(&withdrawn).cast::<c_void>();
        let state = CheckWithdrawal(&head, dependency, &withdrawn);

        let output = head.enter::<Finish<'_>>(dependency, state, |active| {
            assert_eq!(active.step(), Drive::Complete);
            assert!(!withdrawn.get(), "the state still belongs to the published scope");
        });

        assert_eq!(output.map(Cell::get), Some(true));
    }

    /// Simulates an unwinding step with no outstanding operation obligations.
    struct Fail;

    // SAFETY:
    //
    // * This operation can unwind at any point without leaving an obligation.
    unsafe impl Operation for Fail {
        type Output = ();
        type State = bool;

        fn step(state: &mut Self::State) -> Progress<Self::Output> {
            assert!(*state, "step unwinds");

            Progress::Advanced
        }
    }

    #[test]
    fn unwind_withdraws_and_an_unwound_step_cannot_be_retried() {
        let head = Head::new();
        let parent = Cell::new(0);
        let child = Cell::new(0);
        let parent = NonNull::from_ref(&parent).cast::<c_void>();
        let child = NonNull::from_ref(&child).cast::<c_void>();

        let output = head.enter::<Count>(parent, 1, |_| {
            let unwind = catch_unwind(AssertUnwindSafe(|| {
                head.enter::<Fail>(child, false, |active| {
                    let step_unwind = catch_unwind(AssertUnwindSafe(|| active.step()));

                    assert!(step_unwind.is_err(), "test step must unwind");
                    assert_eq!(active.step(), Drive::Blocked);
                    assert_eq!(head.help(child), Some(Drive::Blocked));
                    assert_eq!(head.help(parent), Some(Drive::Complete));

                    assert!(step_unwind.is_ok(), "scope body unwinds");
                })
            }));

            assert!(unwind.is_err(), "scope must unwind");
            assert_eq!(head.help(child), None);
            assert_eq!(head.help(parent), Some(Drive::AlreadyComplete));
        });

        assert_eq!(output, Some(2));
        assert_eq!(head.help(parent), None);
    }
}
