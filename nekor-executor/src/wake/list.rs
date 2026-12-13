//! An intrusive circular list for interrupt-safe wake registration.
//!
//! The address of the [`WakeList`] is the root sentinel. An empty list points to the root, and
//! the last [`WakeNode`] in a nonempty list also points to it. A walker checks for the sentinel
//! before interpreting an address as a node. Insertion points the private node at the current
//! head and publishes it with a compare-and-exchange.
//!
//! Each node contains an [`AtomicWaker`]. A [`LinkedNode`] arms that slot before checking whether
//! its event is ready. A racing notification either claims the target or synchronizes its event
//! publication with the arm before the readiness check. Cancellation clears the slot. Physical
//! unlinking also has to exclude access through the list links.
//!
//! # Participant lifetime and physical removal
//!
//! A wake pass or insertion increments the participant count before loading the head. It holds
//! that registration for as long as it can use a captured link or head address. This protects
//! traversal from reclamation and prevents an insertion from publishing a stale address after
//! that address has been reused. Links in a reachable chain remain immutable.
//!
//! Detach–Filter–Reinsert proceeds under exclusive removal authority.
//!
//! 1. Snapshot the notification sequence and exchange the public head with the root. Insertions and
//!    wake passes can continue on the public list during the transaction.
//! 2. Drain participants before changing the detached links. With sequentially consistent
//!    registration and head operations, a participant that captured the old chain registered before
//!    detachment. Observing zero after detachment excludes all such captures.
//! 3. Filter the private chain in bounded batches and prepend the survivors to the current public
//!    head. Each failed reinsertion CAS supplies a fresh head for the last survivor's link,
//!    preserving intervening insertions.
//! 4. Drain again, compare the notification sequence with the snapshot, and replay a wake pass when
//!    it changed. Release removal authority after replay. The original owner can then recover the
//!    unlinked node as pinned storage.
//!
//! The first drain protects node storage and detached links. The second drain protects the
//! sequence comparison. Both operate on the shared count, including participants on other
//! processors. Sequence comparison assumes fewer than a full counter wrap per removal.
//!
//! # Notification during detachment
//!
//! A walker registers, captures the head, advances the sequence, visits the chain, and
//! withdraws its registration in that order. Capturing the head before advancing ties the
//! announcement to the topology the walker can actually see.
//!
//! Consider removing A from a chain A → B. A notifier can capture the root while A and B are
//! detached, advance the sequence, and return without claiming B. Reinsertion restores B, and
//! the changed sequence causes replay to visit it. B could otherwise remain armed indefinitely.
//!
//! If the notifier is interrupted after capturing the root and before advancing, the remover
//! can restore B while the snapshot still matches. The second drain waits for that announcement
//! before the comparison. Advancing before capture would allow a notifier to announce before the
//! snapshot and then capture the root after detachment, losing the evidence for replay.
//!
//! # Cooperative retirement
//!
//! The processor-local operation chain identifies walkers and insertions by the address of the
//! participant count. A drain can help a suspended local participant retire its registration.
//! Walker registration, head capture, and sequence advancement occur in one driving turn, so
//! a walker available for retirement has already announced any captured head. Retirement
//! discards the cursor or the pending insertion candidate before withdrawing the count. The
//! owner starts again with a fresh registration. A restarted wake pass may see later insertions,
//! so readiness must be level-triggered or generation-backed.
//!
//! A claimed [`WakeTarget`] has its own static lifetime. A walk saves it independently of the
//! cursor and uses the next turn to invoke it before visiting another node. No node reference
//! survives a turn. Even if retirement allows the node to be reclaimed, the owner invokes the
//! saved target once before resuming traversal. Replay uses the same walk while the remover
//! still holds removal authority.
//!
//! A remover is discoverable by the address of that authority. A contender can drive a local
//! remover through filtering, reinsertion, and replay, then recheck the authority. For example,
//! an interrupted walker can keep a detached chain live while the interrupting context tries
//! to drain it. Waiting for the walker there would deadlock. Retirement lets that context
//! discard the suspended walker's cursor and proceed when the shared count reaches zero.
//!
//! A `Running` participant cannot be helped. It may have changed an atomic value without yet
//! committing the matching state, and its driver has exclusive access to that state. A turn
//! reports blockage if it cannot resolve the dependency. Remote participants can also delay
//! reclamation, so [`LinkedNode::unlink`] requires an ordinary processor-affine context where
//! outstanding work can finish. Kernel entry must establish ordinary LOCAL access, and
//! published scopes must finish before their execution contexts park.

use core::{
    cell::UnsafeCell,
    ffi::c_void,
    fmt, hint, marker,
    mem::{self, ManuallyDrop},
    pin::Pin,
    ptr::{self, NonNull},
    sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering::SeqCst},
};

use nekor_aal::{cache::padded::CachePadded, signal::monitor::Monitor};
use nekor_sync::{
    atomic::sequence::{AtomicSequence, Sequence},
    operation::{
        Operation, Progress,
        scope::{Active, Chain, Drive},
    },
};

use crate::wake::{AtomicWaker, WakeTarget};

/// A circular intrusive list of static wake nodes.
///
/// Operations require a static reference so the root address remains stable.
// NOTE(invariant): Once initialized at its static address, the head leads
// through zero or more pinned nodes back to this root. Links are immutable
// while any registered walker can reach them.
pub struct WakeList {
    /// The published head, initialized to the root on first use.
    head: CachePadded<Monitor<AtomicPtr<c_void>>>,

    /// Wake passes and insertions that may access a captured head.
    walkers: Monitor<AtomicUsize>,

    /// Wake passes observed during a removal.
    sequence: AtomicSequence,

    /// Exclusive authority to detach and rebuild the chain.
    removing: Monitor<AtomicBool>,
}

impl WakeList {
    /// Constructs an empty wake list.
    #[inline]
    #[must_use]
    pub const fn new() -> Self {
        Self {
            head: CachePadded::new(Monitor::new(AtomicPtr::new(ptr::null_mut()))),
            walkers: Monitor::new(AtomicUsize::new(usize::MIN)),
            sequence: AtomicSequence::new(),
            removing: Monitor::new(AtomicBool::new(false)),
        }
    }

    /// Links an exclusively owned static node.
    ///
    /// Consuming the pinned mutable reference proves that safe code cannot link
    /// the same node twice or issue two registration capabilities for it. The
    /// returned [`LinkedNode`] is the sole authority for registration and
    /// cancellation.
    ///
    /// This method may be called with interrupts enabled. If an interrupt or
    /// another thread publishes a different node first, this operation updates
    /// the unpublished next pointer and retries against the new head.
    ///
    /// Linking must complete before the associated wake source becomes active
    /// when registration relies on the node-slot ordering handshake alone. A
    /// node linked concurrently with an earlier wake pass is outside that pass
    /// and requires independent event-state synchronization.
    #[inline]
    pub fn link(&'static self, target_node: Pin<&'static mut WakeNode>, target_waker: WakeTarget) -> LinkedNode {
        let Self { walkers, .. } = self;

        let insertion = Insertion::new(self, target_node);
        let node = Chain::with(|chain| Self::run::<Insertion>(chain, walkers, insertion));

        LinkedNode {
            list: self,
            node,
            target: target_waker,
        }
    }

    /// Runs one wake pass over the currently published list.
    ///
    /// Each active target encountered by the pass is atomically claimed before
    /// its callback runs. Concurrent or recursive wake passes may coalesce into
    /// one callback for a given registration.
    ///
    /// Event state must be published before this method is called. For every
    /// node already reachable at the initial head load, a racing registration
    /// either gets claimed or acquires that publication before its readiness
    /// predicate runs.
    ///
    /// If a nested remover retires this walk, it restarts from a fresh head.
    /// The new pass may visit nodes linked after the original head load. Event
    /// readiness must remain level-triggered or generation-backed across the restart.
    ///
    /// Returns the number of active targets claimed and invoked across all attempts,
    /// saturating at [`usize::MAX`].
    #[inline]
    pub fn wake_all(&'static self) -> usize {
        let Self { walkers, .. } = self;

        let walker = Walker::new(self);

        Chain::with(|chain| Self::run::<Walker>(chain, walkers, walker))
    }

    /// Returns the stable sentinel address.
    #[inline]
    fn root(&'static self) -> *mut c_void {
        ptr::from_ref(self).cast_mut().cast::<c_void>()
    }

    /// Drive a published list operation through completion before returning.
    fn run<O>(chain: &Chain, dependency: &impl Sized, state: O::State) -> O::Output
    where
        O: Operation,
    {
        // SAFETY:
        //
        // * Each caller supplies a field of a static list as the dependency.
        // * The operations run synchronously in their nested scope. The removal caller guarantees
        //   progress and the detached stages cannot unwind. The remaining stages hold only
        //   registrations or authority over a restored list, which have drop cleanup.
        let output = unsafe { chain.enter::<O>(dependency, state, Self::finish::<O>) };

        output.expect("the WakeList scope drives to completion")
    }

    /// Wait outside driving turns until the operation has published its output.
    fn finish<O>(operation: Pin<&Active<O>>)
    where
        O: Operation,
    {
        loop {
            match operation.step() {
                Drive::Advanced => {},
                Drive::Blocked | Drive::Running => hint::spin_loop(),
                Drive::Complete | Drive::AlreadyComplete => break,
            }
        }
    }
}

impl Default for WakeList {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

/// An intrusive wake-registration node.
///
/// Construction produces an unlinked movable value. [`WakeList::link`] requires
/// exclusive pinned static ownership before publishing its address.
// NOTE(invariant): The link is null when unlinked. It is written only before
// publication or after detachment and a walker drain. The wake slot has its
// own atomic registration protocol.
pub struct WakeNode {
    /// The next node or the root of the containing list.
    next_node: UnsafeCell<*mut c_void>,

    /// The node's active tagged wake slot.
    node_wake: AtomicWaker,

    /// The marker that prevents movement after pinning.
    _marker: marker::PhantomPinned,
}

impl WakeNode {
    /// Constructs an unlinked inactive node.
    #[inline]
    #[must_use]
    pub const fn new() -> Self {
        let next_node = UnsafeCell::new(ptr::null_mut());
        let node_wake = AtomicWaker::null();
        let pinned = marker::PhantomPinned;

        Self {
            next_node,
            node_wake,
            _marker: pinned,
        }
    }

    /// Reads the next link from an initialized node.
    ///
    /// # Safety
    ///
    /// For soundness purposes, the following must be satisfied:
    ///
    /// * The node is live and no writer can modify its next link during this access.
    #[inline]
    unsafe fn next(&self) -> *mut c_void {
        let Self { next_node, .. } = self;

        // SAFETY:
        //
        // * The caller excludes conflicting access to the initialized link.
        unsafe { next_node.get().read() }
    }

    /// Sets the next link of an unpublished node.
    ///
    /// # Safety
    ///
    /// For soundness purposes, the following must be satisfied:
    ///
    /// * The pointer addresses a live node whose next link is exclusively accessible.
    #[inline]
    unsafe fn set_next(node: NonNull<Self>, next: *mut c_void) {
        // SAFETY:
        //
        // * The caller guarantees a live node and exclusive access to its link.
        unsafe {
            let Self { next_node, .. } = node.as_ref();

            next_node.get().write(next);
        }
    }
}

impl Default for WakeNode {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for WakeNode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("WakeNode").finish_non_exhaustive()
    }
}

// SAFETY:
//
// * Exclusive ownership transfers the node and its pinned storage obligation.
unsafe impl Send for WakeNode {}

// SAFETY:
//
// * Only the exclusive publisher or the remover after a drain writes the link.
// * Shared wake-slot access uses atomics.
unsafe impl Sync for WakeNode {}

/// Unique authority to register one node in one exact wake list.
///
/// This capability is neither cloneable nor copyable. Registration and
/// cancellation require mutable access, which prevents safe overlapping wait
/// epochs for one node. Dropping the capability cancels an active target and
/// retires its registration capability while leaving the node linked. Use
/// [`Self::unlink`] to recover the node.
///
/// A callback claimed before cancellation or drop may still run afterward.
// NOTE(invariant): The node was published in the stored list and this handle uniquely controls
// that node's registration and removal. References made through the pointer
// are scoped to a borrow of the handle.
pub struct LinkedNode {
    /// The list that contains the node.
    list: &'static WakeList,

    /// The static node controlled by this capability.
    node: NonNull<WakeNode>,

    /// The fixed target installed by each registration.
    target: WakeTarget,
}

impl LinkedNode {
    /// Returns the list that contains this node.
    #[inline]
    #[must_use]
    pub const fn list(&self) -> &'static WakeList {
        let &Self { list, .. } = self;

        list
    }

    /// Arms this node and checks whether its event is already ready.
    ///
    /// The arm is an acquiring read-modify-write and occurs before `is_ready`.
    /// A wake source must publish level-triggered or generation-backed event
    /// state before invoking [`WakeList::wake_all`]. A racing wake therefore
    /// either claims the target or releases its publication to the arm before
    /// the predicate executes.
    ///
    /// The predicate must read the event state associated with this node's list
    /// and must not block indefinitely when bounded interrupt latency is
    /// required.
    ///
    /// Callers should return their ready value after [`WaitState::Ready`]. They
    /// should return [`core::task::Poll::Pending`] after [`WaitState::Armed`]
    /// or [`WaitState::Notified`]. The notified state means a concurrent
    /// wake has already requested another poll.
    #[inline]
    pub fn register<F>(&mut self, target_closure: F) -> WaitState
    where
        F: FnOnce() -> bool,
    {
        let &mut Self { target, .. } = self;

        let node_wake = self.waker();

        _ = AtomicWaker::arm(node_wake, target);

        if target_closure() {
            _ = AtomicWaker::cancel(node_wake);

            WaitState::Ready
        } else if AtomicWaker::is_armed(node_wake) {
            WaitState::Armed
        } else {
            WaitState::Notified
        }
    }

    /// Cancels an active registration.
    ///
    /// A wake that claimed the target first may still invoke its callback after
    /// this method returns.
    ///
    /// Returns whether this call cancelled an active target.
    #[inline]
    #[must_use]
    pub fn cancel(&mut self) -> bool {
        AtomicWaker::cancel(self.waker())
    }

    /// Determines whether this node currently has an active registration.
    #[inline]
    #[must_use]
    pub fn is_armed(&self) -> bool {
        AtomicWaker::is_armed(self.waker())
    }

    /// Cancels the registration, physically unlinks its node and returns pinned ownership.
    ///
    /// This operation may wait for other removers and for wake passes and
    /// insertions to retire. Notification replay accounts for wake passes
    /// that miss survivors while the original chain is detached.
    /// Replay assumes the notification sequence cannot wrap completely during
    /// one removal.
    ///
    /// A target claimed before cancellation may still run its callback. Its
    /// storage has the independent lifetime required by [`WakeTarget`].
    ///
    /// # Safety
    ///
    /// For soundness purposes, the following must be satisfied:
    ///
    /// * The calling context must be ordinary and processor-affine, and all participants needed by
    ///   the transaction must be able to finish.
    /// * In a wake callback, retirement of the invoking walk or replay depends on the callback
    ///   returning. Removing from that list must be deferred past the callback.
    #[must_use]
    pub unsafe fn unlink(mut self) -> Pin<&'static mut WakeNode> {
        _ = self.cancel();

        let WakeList { removing, .. } = self.list();

        Chain::with(|chain| {
            let removal = Removal {
                link: &self,
                chain,
                phase: RemovalPhase::Acquiring,
            };

            WakeList::run::<Removal<'_>>(chain, removing, removal);
        });

        let mut node = ManuallyDrop::new(self).node;

        // SAFETY:
        //
        // * Both drains completed and the node is absent from the published topology.
        // * This consumed handle owns the only capability to recover the pinned node.
        unsafe { Pin::new_unchecked(node.as_mut()) }
    }

    /// Borrows the atomic wake slot while the handle remains live.
    #[inline]
    fn waker(&self) -> &AtomicWaker {
        let &Self { node, .. } = self;

        // SAFETY:
        //
        // * Recovering exclusive ownership requires consuming this handle.
        let WakeNode { node_wake, .. } = unsafe { node.as_ref() };

        node_wake
    }
}

// SAFETY:
//
// * The unique capability can be transferred with the pinned node left in place.
unsafe impl Send for LinkedNode {}

// SAFETY:
//
// * Shared access exposes only the static list and atomic wake-slot observations.
unsafe impl Sync for LinkedNode {}

impl Drop for LinkedNode {
    #[inline]
    fn drop(&mut self) {
        _ = self.cancel();
    }
}

/// The outcome of checking an event and updating its registration.
#[derive(Debug, Clone, Copy, Eq, PartialEq, PartialOrd, Ord, Hash)]
pub enum WaitState {
    /// The checked event was ready and no target remains armed.
    Ready,

    /// The event was pending and the target was armed when observed.
    ///
    /// A concurrent wake may claim it immediately after that observation.
    Armed,

    /// A wake claimed the target while the event was being checked.
    ///
    /// The callback has requested another poll.
    Notified,
}

/// Keeps any head captured by a participant valid until retirement.
// NOTE(invariant): Each live guard owns exactly one increment of its list's participant count.
struct Registration(&'static WakeList);

impl Registration {
    /// Announce a participant before it captures any topology.
    #[inline]
    fn new(list: &'static WakeList) -> Self {
        let WakeList { walkers, .. } = list;

        _ = walkers.access().fetch_add(1, SeqCst);

        Self(list)
    }

    /// Capture the current head, installing the sentinel on first use.
    #[inline]
    fn capture(&self) -> *mut c_void {
        let &Self(list) = self;

        let WakeList { head, .. } = list;

        let head = head.access();
        let current = head.load(SeqCst);

        if current.is_null() {
            let root = list.root();

            match head.compare_exchange(ptr::null_mut(), root, SeqCst, SeqCst) {
                Ok(_) => root,
                Err(observed) => observed,
            }
        } else {
            current
        }
    }
}

impl Drop for Registration {
    #[inline]
    fn drop(&mut self) {
        let &mut Self(list) = self;

        let WakeList { walkers, .. } = list;

        _ = walkers.access().fetch_sub(1, SeqCst);
    }
}

/// The presence of a registered, announced traversal.
enum Walk {
    /// The owner needs a fresh registration and head capture.
    Unregistered,
    /// The sequence was advanced and the next node can be visited.
    Traversing {
        /// The registration protecting the cursor.
        _registration: Registration,

        /// The next node, or the sentinel at the end of traversal.
        cursor: *mut c_void,
    },
}

/// A bounded-step wake pass that can surrender its captured topology.
// NOTE(invariant): Captured topology belongs to list and is protected by the phase's registration.
// A claimed target is independent of that registration and is dispatched before completion.
struct Walker {
    /// The list whose armed targets this notification claims.
    list: &'static WakeList,

    /// The position of the current traversal attempt.
    phase: Walk,

    /// A target claimed in a preceding turn and awaiting its callback.
    claimed: Option<WakeTarget>,

    /// Total claims across all traversal attempts.
    count: usize,
}

impl Walker {
    /// Prepare a wake pass for publication.
    #[inline]
    const fn new(list: &'static WakeList) -> Self {
        Self {
            list,
            phase: Walk::Unregistered,
            claimed: None,
            count: usize::MIN,
        }
    }
}

// SAFETY:
//
// * The registration protects each topology access. Only the authoritative cursor crosses turns.
// * A claim stores its independent target before releasing the turn. Retirement preserves it.
// * Helping retires the registration without invoking callbacks or waiting.
unsafe impl Operation for Walker {
    type Output = usize;
    type State = Self;

    fn step(state: &mut Self) -> Progress<usize> {
        let Self {
            list,
            phase,
            claimed,
            count,
        } = state;

        let WakeList { sequence, .. } = list;

        if let Some(target) = claimed.take() {
            _ = target.wake_by_ref();
        }

        match phase {
            Walk::Unregistered => {
                let registration = Registration::new(list);
                let cursor = registration.capture();

                sequence.advance();

                *phase = Walk::Traversing {
                    _registration: registration,
                    cursor,
                };
            },
            Walk::Traversing { cursor, .. } => {
                if ptr::addr_eq(*cursor, list.root()) {
                    *phase = Walk::Unregistered;

                    return Progress::Complete(*count);
                }

                // SAFETY:
                //
                // * The cursor is a node in the captured chain. The registration protects its
                //   storage and link for both accesses.
                let (next, target) = unsafe {
                    let node = NonNull::new_unchecked(cursor.cast::<WakeNode>()).as_ref();

                    let WakeNode { node_wake, .. } = node;

                    (node.next(), node_wake.claim())
                };

                *cursor = next;
                *claimed = target;
                *count = count.saturating_add(usize::from(target.is_some()));
            },
        }

        Progress::Advanced
    }

    fn help(state: &mut Self) -> Progress<usize> {
        let Self { phase, .. } = state;

        match mem::replace(phase, Walk::Unregistered) {
            Walk::Unregistered => Progress::Blocked,
            retired @ Walk::Traversing { .. } => {
                drop(retired);

                Progress::Advanced
            },
        }
    }
}

/// Publishes a pinned node and lets a helper discard an unpublished CAS candidate.
// NOTE(invariant): The node belongs exclusively to this insertion until its successful head CAS.
struct Insertion {
    /// The list receiving the node.
    list: &'static WakeList,

    /// The pinned node to publish.
    node: NonNull<WakeNode>,

    /// The registration and replacement head returned by a failed CAS.
    ///
    /// Retirement takes both together so the next attempt must recapture the head.
    candidate: Option<(Registration, *mut c_void)>,
}

impl Insertion {
    /// Take exclusive pinned ownership of an unpublished node before entering its scope.
    #[inline]
    const fn new(list: &'static WakeList, node: Pin<&'static mut WakeNode>) -> Self {
        // SAFETY:
        //
        // * Only the pointer is stored. The operation and eventual registration keep the node
        //   pinned in its original storage.
        let node = NonNull::from_mut(unsafe { Pin::into_inner_unchecked(node) });

        Self {
            list,
            node,
            candidate: None,
        }
    }
}

// SAFETY:
//
// * A driving turn covers the link write, CAS and phase commitment.
// * Helping invalidates the candidate before withdrawing its registration. Only the owner retries.
unsafe impl Operation for Insertion {
    type Output = NonNull<WakeNode>;
    type State = Self;

    fn step(state: &mut Self) -> Progress<Self::Output> {
        let Self { list, node, candidate } = state;

        let WakeList { head, .. } = list;

        let (registration, expected) = match candidate.take() {
            Some(candidate) => candidate,
            None => {
                let registration = Registration::new(list);
                let expected = registration.capture();

                (registration, expected)
            },
        };

        // SAFETY:
        //
        // * The node is initialized and private until a successful CAS.
        unsafe { WakeNode::set_next(*node, expected) };

        match head
            .access()
            .compare_exchange(expected, node.cast::<c_void>().as_ptr(), SeqCst, SeqCst)
        {
            Ok(_) => {
                drop(registration);

                Progress::Complete(*node)
            },
            Err(observed) => {
                *candidate = Some((registration, observed));

                Progress::Advanced
            },
        }
    }

    fn help(state: &mut Self) -> Progress<Self::Output> {
        let Self { candidate, .. } = state;

        match candidate.take() {
            Some(candidate) => {
                drop(candidate);

                Progress::Advanced
            },
            None => Progress::Blocked,
        }
    }
}

/// The topology and removal authority at a committed DFR boundary.
enum RemovalPhase {
    /// The public chain has yet to be detached.
    Acquiring,
    /// The first drain must exclude participants that captured the detached chain.
    Detached {
        /// The authority that keeps other removers out of the transaction.
        authority: Authority,

        /// The head exchanged out of the public root.
        head: *mut c_void,

        /// The notification sequence from before detachment.
        sequence: Sequence<'static>,
    },
    /// The remover has exclusive access to the detached links.
    Filtering {
        /// The authority over the detached chain.
        authority: Authority,

        /// The survivor head, or the next candidate until the first survivor.
        head: *mut c_void,

        /// The last survivor encountered so far.
        tail: Option<NonNull<WakeNode>>,

        /// The next node whose membership needs to be decided.
        cursor: *mut c_void,

        /// The notification sequence from before detachment.
        sequence: Sequence<'static>,
    },
    /// The survivors are private and can be prepended to the public head.
    Reinserting {
        /// The authority protecting the unpublished survivors and CAS candidate.
        authority: Authority,

        /// The first surviving node.
        head: *mut c_void,

        /// The final survivor, whose link may still be changed.
        tail: NonNull<WakeNode>,

        /// The expected public head for the next reinsertion CAS.
        observed: *mut c_void,

        /// The notification sequence from before detachment.
        sequence: Sequence<'static>,
    },
    /// The second drain must settle outstanding sequence advances before the comparison.
    Restored {
        /// The authority covering notification replay.
        authority: Authority,

        /// The notification sequence from before detachment.
        sequence: Sequence<'static>,
    },
    /// The replay walk shares the remover's authority until it retires.
    Replaying {
        /// The replay over the restored public chain.
        walker: Walker,

        /// The authority preventing another detachment during replay.
        authority: Authority,
    },
}

/// The maximum number of private nodes inspected during a filter turn.
const FILTER_BATCH: usize = 16;

/// Exclusive authority to detach and rebuild the list.
// NOTE(invariant): The referenced flag is set and this token uniquely owns its release.
struct Authority(&'static Monitor<AtomicBool>);

impl Authority {
    /// Try to acquire the authority without waiting for another remover.
    #[inline]
    fn acquire(flag: &'static Monitor<AtomicBool>) -> Option<Self> {
        flag.access().compare_exchange(false, true, SeqCst, SeqCst).ok()?;

        Some(Self(flag))
    }
}

impl Drop for Authority {
    #[inline]
    fn drop(&mut self) {
        let &mut Self(flag) = self;

        flag.access().store(false, SeqCst);
    }
}

/// A removal published under its list's removal authority identity.
// NOTE(invariant): The target capability stays borrowed through the last turn. Only an owned
// phase can change topology, and detached stages must run through restoration before scope exit.
struct Removal<'a> {
    /// The capability for the node being removed.
    link: &'a LinkedNode,

    /// The chain used to help operations on this processor.
    chain: &'a Chain,

    /// Authority and committed topology for the next turn.
    phase: RemovalPhase,
}

impl<'a> Removal<'a> {
    /// Check the drain and attempt at most one retirement before rechecking the count.
    fn drain(list: &'static WakeList, chain: &Chain) -> Progress<()> {
        let WakeList { walkers, .. } = list;

        if walkers.access().load(SeqCst) == 0 {
            return Progress::Complete(());
        }

        let helped = chain.help(walkers);

        match (walkers.access().load(SeqCst), helped) {
            (0, _) => Progress::Complete(()),
            (_, Some(Drive::Advanced | Drive::Complete)) => Progress::Advanced,
            (_, Some(Drive::Blocked | Drive::Running | Drive::AlreadyComplete) | None) => Progress::Blocked,
        }
    }

    /// Advance the detached filter by one node.
    ///
    /// # Safety
    ///
    /// For soundness purposes, the following must be satisfied:
    ///
    /// * The supplied cursor addresses a live node in the private detached chain.
    /// * The caller owns removal authority and a completed first drain excludes topology access.
    /// * If there is a preceding survivor, its link still leads to the unfiltered suffix.
    unsafe fn filter(
        node: NonNull<WakeNode>,
        removed: NonNull<WakeNode>,
        head: &mut *mut c_void,
        tail: &mut Option<NonNull<WakeNode>>,
    ) -> *mut c_void {
        // SAFETY:
        //
        // * Only the remover can access the detached link after the drain.
        let next = unsafe { node.as_ref().next() };

        if ptr::addr_eq(node.as_ptr(), removed.as_ptr()) {
            match *tail {
                Some(previous) => {
                    // SAFETY:
                    //
                    // * The preceding survivor is still private to the transaction.
                    unsafe { WakeNode::set_next(previous, next) };
                },
                None => *head = next,
            }

            // SAFETY:
            //
            // * The node remains detached and its link is exclusively accessible.
            unsafe { WakeNode::set_next(node, ptr::null_mut()) };
        } else {
            *tail = Some(node);
        }

        next
    }
}

// SAFETY:
//
// * A turn commits all pointers before lending driving authority. No node reference crosses turns.
// * The caller drives through restoration. While the chain is detached, helping only retires
//   participants, and the remaining work is bounded pointer and atomic operations.
// * Replay dispatches callbacks after restoration. On unwind, the replay registration drops before
//   removal authority is released.
unsafe impl Operation for Removal<'_> {
    type Output = ();
    type State = Self;

    fn step(state: &mut Self) -> Progress<()> {
        let Self { link, chain, phase } = state;

        let &LinkedNode {
            list, node: removed, ..
        } = *link;

        let WakeList {
            head: public_head,
            sequence: notification,
            removing,
            ..
        } = list;

        let root = list.root();

        let (authority, sequence, mut head, mut tail, mut cursor) = match mem::replace(phase, RemovalPhase::Acquiring) {
            RemovalPhase::Acquiring => {
                let authority = match Authority::acquire(removing) {
                    Some(authority) => authority,
                    None => {
                        let helped = chain.help(removing);

                        match (Authority::acquire(removing), helped) {
                            (Some(authority), _) => authority,
                            (None, Some(Drive::Advanced | Drive::Complete)) => return Progress::Advanced,
                            (None, Some(Drive::Blocked | Drive::Running | Drive::AlreadyComplete) | None) => {
                                return Progress::Blocked;
                            },
                        }
                    },
                };

                let sequence = notification.snapshot();
                let head = public_head.access().swap(root, SeqCst);

                *phase = RemovalPhase::Detached {
                    authority,
                    head,
                    sequence,
                };

                return Progress::Advanced;
            },
            RemovalPhase::Detached {
                authority,
                head,
                sequence,
            } => match Self::drain(list, chain) {
                Progress::Complete(()) => (authority, sequence, head, None, head),
                progress @ (Progress::Advanced | Progress::Blocked) => {
                    *phase = RemovalPhase::Detached {
                        authority,
                        head,
                        sequence,
                    };

                    return progress;
                },
            },
            RemovalPhase::Filtering {
                authority,
                head,
                tail,
                cursor,
                sequence,
            } => (authority, sequence, head, tail, cursor),
            RemovalPhase::Reinserting {
                authority,
                head,
                tail,
                observed,
                sequence,
            } => {
                // SAFETY:
                //
                // * The survivor links are private until the successful CAS. Authority prevents
                //   another remover from reclaiming a CAS candidate.
                unsafe { WakeNode::set_next(tail, observed) };

                *phase = match public_head.access().compare_exchange(observed, head, SeqCst, SeqCst) {
                    Ok(_) => RemovalPhase::Restored { authority, sequence },
                    Err(observed) => RemovalPhase::Reinserting {
                        authority,
                        head,
                        tail,
                        observed,
                        sequence,
                    },
                };

                return Progress::Advanced;
            },
            RemovalPhase::Restored { authority, sequence } => match Self::drain(list, chain) {
                Progress::Complete(()) => {
                    if sequence.changed(notification) == Some(true) {
                        let walker = Walker::new(list);

                        *phase = RemovalPhase::Replaying { walker, authority };

                        return Progress::Advanced;
                    }

                    drop(authority);

                    return Progress::Complete(());
                },
                progress @ (Progress::Advanced | Progress::Blocked) => {
                    *phase = RemovalPhase::Restored { authority, sequence };

                    return progress;
                },
            },
            RemovalPhase::Replaying { walker, authority } => {
                let mut walker = walker;

                return match Walker::step(&mut walker) {
                    Progress::Complete(_) => {
                        drop(walker);
                        drop(authority);

                        Progress::Complete(())
                    },
                    Progress::Advanced => {
                        *phase = RemovalPhase::Replaying { walker, authority };

                        Progress::Advanced
                    },
                    Progress::Blocked => unreachable!("a replay walk has no dependency to wait on"),
                };
            },
        };

        for _ in 0..FILTER_BATCH {
            if ptr::addr_eq(cursor, root) {
                break;
            }

            // SAFETY:
            //
            // * The cursor is a node in the detached chain. Any participant that captured the chain
            //   registered before detachment and retired before the first drain saw zero.
            // * The removal authority and first drain grant exclusive link access.
            cursor = unsafe {
                let node = NonNull::new_unchecked(cursor.cast::<WakeNode>());

                Self::filter(node, removed, &mut head, &mut tail)
            };
        }

        *phase = if ptr::addr_eq(cursor, root) {
            match tail {
                Some(tail) => {
                    let observed = public_head.access().load(SeqCst);

                    RemovalPhase::Reinserting {
                        authority,
                        head,
                        tail,
                        observed,
                        sequence,
                    }
                },
                None => RemovalPhase::Restored { authority, sequence },
            }
        } else {
            RemovalPhase::Filtering {
                authority,
                head,
                tail,
                cursor,
                sequence,
            }
        };

        Progress::Advanced
    }

    fn help(state: &mut Self) -> Progress<()> {
        let Self { phase, .. } = state;

        match phase {
            RemovalPhase::Acquiring => Progress::Blocked,
            RemovalPhase::Detached { .. }
            | RemovalPhase::Filtering { .. }
            | RemovalPhase::Reinserting { .. }
            | RemovalPhase::Restored { .. }
            | RemovalPhase::Replaying { .. } => Self::step(state),
        }
    }
}

#[cfg(test)]
mod tests {
    //! WakeList ordering, reclamation and nested driving tests.

    use alloc::{boxed::Box, sync::Arc};
    use core::{
        pin::Pin,
        ptr,
        sync::atomic::{AtomicUsize, Ordering},
        task::{RawWaker, RawWakerVTable, Waker},
    };
    use std::{sync::Barrier, thread};

    use nekor_sync::operation::{
        Operation, Progress,
        scope::{Active, Chain, Drive},
    };

    use super::{
        FILTER_BATCH, Insertion, LinkedNode, Registration, Removal, RemovalPhase, WaitState, WakeList, WakeNode, Walker,
    };
    use crate::wake::{WakeTarget, vtable};

    #[repr(C, align(8))]
    struct CountingWake(pub AtomicUsize);

    impl CountingWake {
        fn count(&self) -> usize {
            let Self(target_counter) = self;

            target_counter.load(Ordering::SeqCst)
        }
    }

    static FOREIGN_VTABLE: RawWakerVTable = const {
        #[expect(private_single_call_fn, reason = "RawWakerVTable requires a named ABI callback")]
        unsafe fn clone(data: *const ()) -> RawWaker {
            RawWaker::new(data, &FOREIGN_VTABLE)
        }

        unsafe fn wake(_: *const ()) {}

        #[expect(private_single_call_fn, reason = "RawWakerVTable requires a named ABI callback")]
        const fn drop(_: *const ()) {}

        RawWakerVTable::new(clone, wake, wake, drop)
    };

    fn leak<T>(value: Box<T>) -> &'static mut T
    where
        T: 'static,
    {
        #[cfg(miri)]
        {
            nekor_miri::memory::leak(value)
        }
        #[cfg(not(miri))]
        {
            Box::leak(value)
        }
    }

    fn list() -> &'static WakeList {
        leak(Box::new(WakeList::new()))
    }

    fn node() -> Pin<&'static mut WakeNode> {
        let target_node = leak(Box::new(WakeNode::new()));

        // SAFETY: The leaked node has static storage and cannot be moved through
        // any other safe reference after this unique reference is consumed.
        unsafe { Pin::new_unchecked(target_node) }
    }

    fn counter() -> &'static CountingWake {
        leak(Box::new(CountingWake(AtomicUsize::new(usize::MIN))))
    }

    fn target(target_counter: &'static CountingWake) -> WakeTarget {
        let CountingWake(counter_value) = target_counter;

        let counter_address = ptr::from_ref(counter_value).cast::<()>();

        // SAFETY: `counter_address` points to a static aligned `AtomicUsize`, as
        // required by the test vtable.
        let target_waker = unsafe { Waker::new(counter_address, &vtable::test::VTABLE) };
        let target = WakeTarget::new(&target_waker);

        assert!(target.is_some());

        let Some(target) = target else {
            unreachable!();
        };

        target
    }

    fn linked(target_list: &'static WakeList) -> (LinkedNode, &'static CountingWake) {
        let target_counter = counter();
        let target_link = target_list.link(node(), target(target_counter));

        (target_link, target_counter)
    }

    fn prepare_removal<'a>(link: &'a LinkedNode, chain: &'a Chain) -> Removal<'a> {
        Removal {
            link,
            chain,
            phase: RemovalPhase::Acquiring,
        }
    }

    fn assert_chain(target_list: &'static WakeList, expected: &[&LinkedNode]) {
        let registration = Registration::new(target_list);
        let mut current = registration.capture();

        for &link in expected {
            assert!(ptr::addr_eq(current, link.node.as_ptr()));

            // SAFETY:
            //
            // * The address comparison identifies a live node in the captured chain.
            // * The registration protects the link through the read.
            current = unsafe { link.node.as_ref().next() };
        }

        assert!(ptr::addr_eq(current, target_list.root()));
    }

    fn unlink(link: LinkedNode) -> Pin<&'static mut WakeNode> {
        // SAFETY:
        //
        // * These tests call unlink from ordinary threads, outside a walker or a callback and with
        //   any concurrent participants free to finish.
        unsafe { link.unlink() }
    }

    /// Run a scoped operation with a test-controlled interruption before completion.
    fn during<O>(
        chain: &Chain,
        dependency: &impl Sized,
        state: O::State,
        interrupt: impl FnOnce(Pin<&Active<O>>),
    ) -> O::Output
    where
        O: Operation,
    {
        // SAFETY:
        //
        // * Each test borrows stable dependency storage. Interruption runs synchronously and nested
        //   scopes withdraw before the callback returns.
        // * The owner drives to completion after the test-controlled interruption.
        unsafe {
            chain.enter::<O>(dependency, state, |active| {
                interrupt(active);
                WakeList::finish::<O>(active);
            })
        }
        .expect("the interrupted operation completes")
    }

    /// Advance until the observable boundary at which the test interrupts.
    fn drive_until<O>(active: Pin<&Active<O>>, reached: impl Fn() -> bool)
    where
        O: Operation,
    {
        while !reached() {
            assert_eq!(active.step(), Drive::Advanced);
        }
    }

    #[test]
    fn foreign_waker_is_rejected() {
        let target_counter = counter();

        let CountingWake(counter_value) = target_counter;

        let counter_address = ptr::from_ref(counter_value).cast::<()>();

        // SAFETY: The foreign table does not dereference its data pointer.
        let target_waker = unsafe { Waker::new(counter_address, &FOREIGN_VTABLE) };

        assert!(WakeTarget::new(&target_waker).is_none());
    }

    #[test]
    fn empty_list_wakes_nothing() {
        let target_list = list();

        assert_eq!(target_list.wake_all(), 0);
        assert_chain(target_list, &[]);
    }

    #[test]
    fn linked_node_is_woken_once_per_registration() {
        let target_list = list();

        let (mut target_link, target_counter) = linked(target_list);

        assert_eq!(target_link.register(|| false), WaitState::Armed);
        assert!(target_link.is_armed());
        assert_eq!(target_list.wake_all(), 1);
        assert_eq!(target_counter.count(), 1);
        assert!(!target_link.is_armed());
        assert_eq!(target_list.wake_all(), 0);
        assert_eq!(target_counter.count(), 1);
    }

    #[test]
    fn ready_condition_does_not_leave_target_armed() {
        let target_list = list();

        let (mut target_link, target_counter) = linked(target_list);

        assert_eq!(target_link.register(|| true), WaitState::Ready);
        assert!(!target_link.is_armed());
        assert_eq!(target_list.wake_all(), 0);
        assert_eq!(target_counter.count(), 0);
    }

    #[test]
    fn cancellation_consumes_registration() {
        let target_list = list();

        let (mut target_link, target_counter) = linked(target_list);

        assert_eq!(target_link.register(|| false), WaitState::Armed);
        assert!(target_link.cancel());
        assert!(!target_link.cancel());
        assert_eq!(target_list.wake_all(), 0);
        assert_eq!(target_counter.count(), 0);
    }

    #[test]
    fn dropping_capability_cancels_registration() {
        let target_list = list();

        let (mut target_link, target_counter) = linked(target_list);

        assert_eq!(target_link.register(|| false), WaitState::Armed);

        drop(target_link);

        assert_eq!(target_list.wake_all(), 0);
        assert_eq!(target_counter.count(), 0);
    }

    #[test]
    fn node_can_be_rearmed_after_wake() {
        let target_list = list();

        let (mut target_link, target_counter) = linked(target_list);

        assert_eq!(target_link.register(|| false), WaitState::Armed);
        assert_eq!(target_list.wake_all(), 1);
        assert_eq!(target_link.register(|| false), WaitState::Armed);
        assert_eq!(target_list.wake_all(), 1);
        assert_eq!(target_counter.count(), 2);
    }

    #[test]
    fn wake_during_predicate_reports_notification() {
        let target_list = list();

        let (mut target_link, target_counter) = linked(target_list);

        let wait_state = target_link.register(|| {
            assert_eq!(target_list.wake_all(), 1);

            false
        });

        assert_eq!(wait_state, WaitState::Notified);
        assert_eq!(target_counter.count(), 1);
        assert!(!target_link.is_armed());
    }

    #[test]
    fn wake_all_visits_every_published_node() {
        let target_list = list();

        let (mut first_link, first_counter) = linked(target_list);

        let (mut second_link, second_counter) = linked(target_list);

        let (mut third_link, third_counter) = linked(target_list);

        assert_eq!(first_link.register(|| false), WaitState::Armed);
        assert_eq!(second_link.register(|| false), WaitState::Armed);
        assert_eq!(third_link.register(|| false), WaitState::Armed);
        assert_eq!(target_list.wake_all(), 3);
        assert_eq!(first_counter.count(), 1);
        assert_eq!(second_counter.count(), 1);
        assert_eq!(third_counter.count(), 1);
    }

    #[test]
    fn nested_wake_passes_coalesce() {
        let target_list = list();

        let (mut target_link, target_counter) = linked(target_list);

        assert_eq!(target_link.register(|| false), WaitState::Armed);

        let count = Chain::with(|chain| {
            let walker = Walker::new(target_list);

            during::<Walker>(chain, &target_list.walkers, walker, |outer| {
                drive_until(outer, || target_list.walkers.access().load(Ordering::SeqCst) != 0);

                let inner = Walker::new(target_list);

                assert_eq!(WakeList::run::<Walker>(chain, &target_list.walkers, inner), 1);
            })
        });

        assert_eq!(count, 0);
        assert_eq!(target_counter.count(), 1);
    }

    #[test]
    fn unlink_head_middle_tail_and_last_node() {
        let target_list = list();

        let (tail, _) = linked(target_list);

        let (survivor, _) = linked(target_list);

        let (middle, _) = linked(target_list);

        let (next, _) = linked(target_list);

        let (head, _) = linked(target_list);

        assert_chain(target_list, &[&head, &next, &middle, &survivor, &tail]);
        _ = unlink(head);
        assert_chain(target_list, &[&next, &middle, &survivor, &tail]);
        _ = unlink(middle);
        assert_chain(target_list, &[&next, &survivor, &tail]);
        _ = unlink(tail);
        assert_chain(target_list, &[&next, &survivor]);
        _ = unlink(next);
        assert_chain(target_list, &[&survivor]);
        _ = unlink(survivor);
        assert_chain(target_list, &[]);
    }

    #[test]
    fn filtering_resumes_with_survivors_on_both_sides_of_the_batch_boundary() {
        let target_list = list();

        let (mut tail, tail_counter) = linked(target_list);

        let (mut removed, removed_counter) = linked(target_list);

        let mut prefix: [(LinkedNode, &CountingWake); FILTER_BATCH] = core::array::from_fn(|_| linked(target_list));

        assert_eq!(tail.register(|| false), WaitState::Armed);
        assert_eq!(removed.register(|| false), WaitState::Armed);
        for (link, _) in &mut prefix {
            assert_eq!(link.register(|| false), WaitState::Armed);
        }

        _ = unlink(removed);

        assert_eq!(target_list.wake_all(), FILTER_BATCH + 1);
        for (_, counter) in &prefix {
            assert_eq!(counter.count(), 1);
        }
        assert_eq!(tail_counter.count(), 1);
        assert_eq!(removed_counter.count(), 0);
    }

    #[test]
    fn unlinked_storage_can_be_published_again() {
        let first = list();
        let second = list();

        let (mut link, first_counter) = linked(first);

        let second_counter = counter();

        assert_eq!(link.register(|| false), WaitState::Armed);
        let mut storage = unlink(link);

        storage.set(WakeNode::new());
        assert_eq!(first.wake_all(), 0);
        assert_eq!(first_counter.count(), 0);

        let mut link = second.link(storage, target(second_counter));

        assert_chain(second, &[&link]);
        assert!(!link.is_armed());
        assert_eq!(link.register(|| false), WaitState::Armed);
        assert_eq!(second.wake_all(), 1);
        assert_eq!(second_counter.count(), 1);

        let storage = unlink(link);
        let link = first.link(storage, target(first_counter));

        assert_chain(first, &[&link]);
        assert_chain(second, &[]);
    }

    #[test]
    fn first_drain_protects_the_captured_chain() {
        let target_list = list();

        let (mut removed, removed_counter) = linked(target_list);

        let (mut survivor, survivor_counter) = linked(target_list);

        assert_eq!(removed.register(|| false), WaitState::Armed);
        assert_eq!(survivor.register(|| false), WaitState::Armed);

        Chain::with(|remote_chain| {
            let walk = Walker::new(target_list);
            let count = during::<Walker>(remote_chain, &target_list.walkers, walk, |old_walk| {
                drive_until(old_walk, || target_list.walkers.access().load(Ordering::SeqCst) != 0);

                Chain::with(|chain| {
                    let removal = prepare_removal(&removed, chain);

                    during::<Removal<'_>>(chain, &target_list.removing, removal, |active| {
                        drive_until(active, || {
                            ptr::addr_eq(target_list.head.access().load(Ordering::SeqCst), target_list.root())
                        });
                        assert_chain(target_list, &[]);
                        assert_eq!(active.step(), Drive::Blocked);

                        WakeList::finish::<Walker>(old_walk);
                    });
                });
            });

            assert_eq!(count, 2);
        });

        assert_eq!(removed_counter.count(), 1);
        assert_eq!(survivor_counter.count(), 1);
        assert_chain(target_list, &[&survivor]);
    }

    #[test]
    fn second_drain_waits_for_sequence_advance_before_replay() {
        let target_list = list();

        let (removed, _) = linked(target_list);

        let (mut survivor, survivor_counter) = linked(target_list);

        assert_eq!(survivor.register(|| false), WaitState::Armed);

        Chain::with(|chain| {
            let removal = prepare_removal(&removed, chain);

            during::<Removal<'_>>(chain, &target_list.removing, removal, |active| {
                drive_until(active, || {
                    ptr::addr_eq(target_list.head.access().load(Ordering::SeqCst), target_list.root())
                });
                assert_chain(target_list, &[]);

                // The first drain admits the small private chain for filtering.
                assert_eq!(active.step(), Drive::Advanced);

                let sequence = target_list.sequence.snapshot();
                // Model a remote walker interrupted inside its initial driving turn, between
                // capturing the detached root and announcing it in the sequence counter.
                let registration = Registration::new(target_list);

                assert!(ptr::addr_eq(registration.capture(), target_list.root()));
                drive_until(active, || {
                    ptr::addr_eq(target_list.head.access().load(Ordering::SeqCst), survivor.node.as_ptr())
                });
                assert_eq!(sequence.changed(&target_list.sequence), Some(false));
                assert_eq!(active.step(), Drive::Blocked);
                assert_eq!(survivor_counter.count(), 0);

                target_list.sequence.advance();
                drop(registration);
            });
        });

        assert_eq!(survivor_counter.count(), 1);
        assert_eq!(target_list.wake_all(), 0);
    }

    #[test]
    fn reinsertion_retries_after_a_concurrent_insert() {
        let target_list = list();

        let (survivor, _) = linked(target_list);

        let (removed, _) = linked(target_list);

        Chain::with(|chain| {
            let removal = prepare_removal(&removed, chain);

            during::<Removal<'_>>(chain, &target_list.removing, removal, |active| {
                drive_until(active, || {
                    ptr::addr_eq(target_list.head.access().load(Ordering::SeqCst), target_list.root())
                });
                assert_chain(target_list, &[]);

                let (early, _) = thread::spawn(move || linked(target_list))
                    .join()
                    .expect("insertion during detachment completes");

                // Filter the small private chain and capture the head containing `early`.
                assert_eq!(active.step(), Drive::Advanced);

                let (late, _) = thread::spawn(move || linked(target_list))
                    .join()
                    .expect("insertion before reinsertion CAS completes");

                assert_eq!(active.step(), Drive::Advanced);
                assert_chain(target_list, &[&late, &early]);
                WakeList::finish::<Removal<'_>>(active);
                assert_chain(target_list, &[&survivor, &late, &early]);
            });
        });
    }

    #[test]
    fn retired_walk_delivers_its_claim_and_reloads_after_storage_reuse() {
        let target_list = list();

        let (mut survivor, survivor_counter) = linked(target_list);

        let (mut stale, stale_counter) = linked(target_list);

        let (mut claimed, claimed_counter) = linked(target_list);

        let reused_counter = counter();

        assert_eq!(survivor.register(|| false), WaitState::Armed);
        assert_eq!(stale.register(|| false), WaitState::Armed);
        assert_eq!(claimed.register(|| false), WaitState::Armed);

        let count = Chain::with(|chain| {
            let walker = Walker::new(target_list);
            let dependency = &target_list.walkers;

            during::<Walker>(chain, dependency, walker, |active| {
                assert_eq!(chain.help(dependency), Some(Drive::Blocked));
                assert_eq!(dependency.access().load(Ordering::SeqCst), 0);

                let sequence = target_list.sequence.snapshot();

                drive_until(active, || dependency.access().load(Ordering::SeqCst) == 1);
                assert_eq!(chain.help(dependency), Some(Drive::Advanced));
                assert_eq!(sequence.changed(&target_list.sequence), Some(true));
                assert_eq!(chain.help(dependency), Some(Drive::Blocked));
                assert_eq!(dependency.access().load(Ordering::SeqCst), 0);

                drive_until(active, || !claimed.is_armed());
                assert_eq!(claimed_counter.count(), 0);
                assert_eq!(chain.help(dependency), Some(Drive::Advanced));
                assert_eq!(chain.help(dependency), Some(Drive::Blocked));
                assert_eq!(dependency.access().load(Ordering::SeqCst), 0);

                let mut claimed_storage = unlink(claimed);
                let mut stale_storage = unlink(stale);

                claimed_storage.set(WakeNode::new());
                stale_storage.set(WakeNode::new());

                let mut reused = target_list.link(stale_storage, target(reused_counter));

                assert_eq!(reused.register(|| false), WaitState::Armed);
                WakeList::finish::<Walker>(active);
                assert_chain(target_list, &[&reused, &survivor]);
            })
        });

        assert_eq!(count, 3);
        assert_eq!(claimed_counter.count(), 1);
        assert_eq!(stale_counter.count(), 0);
        assert_eq!(survivor_counter.count(), 1);
        assert_eq!(reused_counter.count(), 1);
    }

    #[test]
    fn retired_insertion_discards_the_candidate_and_publishes_once() {
        let target_list = list();

        let (old_head, _) = linked(target_list);

        let inserted_counter = counter();
        let mut insertion = Insertion::new(target_list, node());

        // Seed a protected candidate as if a retry were ready to drive, then change the public
        // head. The real CAS must observe the new address before a helper discards it.
        let registration = Registration::new(target_list);
        let expected = registration.capture();

        let (competitor, competitor_counter) = linked(target_list);

        insertion.candidate = Some((registration, expected));

        let (node, reused) = Chain::with(|chain| {
            let dependency = &target_list.walkers;
            let insertion = Interrupt::<Insertion>(insertion, chain, target_list);
            let mut reused = None;

            let node = during::<Interrupt<'_, Insertion>>(chain, dependency, insertion, |active| {
                assert_eq!(active.step(), Drive::Advanced);
                assert_chain(target_list, &[&competitor, &old_head]);
                assert_eq!(dependency.access().load(Ordering::SeqCst), 1);
                assert_eq!(chain.help(dependency), Some(Drive::Advanced));
                assert_eq!(chain.help(dependency), Some(Drive::Blocked));
                assert_eq!(dependency.access().load(Ordering::SeqCst), 0);

                let mut storage = unlink(competitor);

                storage.set(WakeNode::new());
                reused = Some(target_list.link(storage, target(competitor_counter)));

                assert_eq!(active.step(), Drive::Complete);
                assert_eq!(dependency.access().load(Ordering::SeqCst), 0);
                assert_eq!(chain.help(dependency), Some(Drive::AlreadyComplete));
                assert_eq!(active.step(), Drive::AlreadyComplete);
            });

            let reused = reused.expect("the interrupted insertion republished the old storage");

            (node, reused)
        });

        let inserted = LinkedNode {
            list: target_list,
            node,
            target: target(inserted_counter),
        };

        assert_chain(target_list, &[&inserted, &reused, &old_head]);
    }

    #[test]
    fn a_drain_retires_multiple_local_walks() {
        let target_list = list();

        let (mut survivor, survivor_counter) = linked(target_list);

        let (removed, _) = linked(target_list);

        assert_eq!(survivor.register(|| false), WaitState::Armed);

        Chain::with(|chain| {
            let dependency = &target_list.walkers;
            let outer = Walker::new(target_list);

            during::<Walker>(chain, dependency, outer, |outer| {
                drive_until(outer, || dependency.access().load(Ordering::SeqCst) == 1);

                let inner = Walker::new(target_list);
                let count = during::<Walker>(chain, dependency, inner, |inner| {
                    drive_until(inner, || dependency.access().load(Ordering::SeqCst) == 2);

                    let removal = prepare_removal(&removed, chain);

                    during::<Removal<'_>>(chain, &target_list.removing, removal, |active| {
                        drive_until(active, || {
                            ptr::addr_eq(target_list.head.access().load(Ordering::SeqCst), target_list.root())
                        });
                        assert_eq!(active.step(), Drive::Advanced);
                        assert_eq!(dependency.access().load(Ordering::SeqCst), 1);
                        assert_eq!(active.step(), Drive::Advanced);
                        assert_eq!(dependency.access().load(Ordering::SeqCst), 0);
                        assert_eq!(chain.help(dependency), Some(Drive::Blocked));
                    });

                    // Both retired walks announced before detachment. The resumed walk supplies
                    // the visit to the survivor.
                    assert_eq!(survivor_counter.count(), 0);
                });

                assert_eq!(count, 1);
            });
        });

        assert_chain(target_list, &[&survivor]);
        assert_eq!(survivor_counter.count(), 1);
    }

    #[test]
    fn second_drain_retires_a_local_walk_and_replays_before_releasing_authority() {
        let target_list = list();

        let (mut survivor, survivor_counter) = linked(target_list);

        let (removed, _) = linked(target_list);

        assert_eq!(survivor.register(|| false), WaitState::Armed);

        Chain::with(|chain| {
            let dependency = &target_list.removing;
            let removal = prepare_removal(&removed, chain);

            during::<Removal<'_>>(chain, dependency, removal, |active| {
                drive_until(active, || {
                    ptr::addr_eq(target_list.head.access().load(Ordering::SeqCst), target_list.root())
                });
                assert_chain(target_list, &[]);

                // Admit the private chain for filtering while there are no participants.
                assert_eq!(active.step(), Drive::Advanced);

                let detached_walk = Walker::new(target_list);
                let count = during::<Walker>(chain, &target_list.walkers, detached_walk, |walk| {
                    drive_until(walk, || target_list.walkers.access().load(Ordering::SeqCst) != 0);

                    // Finish filtering and reinsert, then help the drain with a walk still live.
                    while !ptr::addr_eq(target_list.head.access().load(Ordering::SeqCst), survivor.node.as_ptr()) {
                        assert_eq!(chain.help(dependency), Some(Drive::Advanced));
                    }

                    assert_eq!(target_list.walkers.access().load(Ordering::SeqCst), 1);
                    assert_eq!(chain.help(dependency), Some(Drive::Advanced));
                    assert_eq!(target_list.walkers.access().load(Ordering::SeqCst), 0);

                    while survivor.is_armed() {
                        assert_eq!(chain.help(dependency), Some(Drive::Advanced));
                        assert!(dependency.access().load(Ordering::SeqCst));
                    }

                    assert_eq!(survivor_counter.count(), 0);
                    assert_eq!(chain.help(dependency), Some(Drive::Complete));
                    assert_eq!(survivor_counter.count(), 1);
                    assert!(!dependency.access().load(Ordering::SeqCst));
                });

                assert_eq!(count, 0);
            });
        });
    }

    #[test]
    fn a_contender_helps_removal_through_replay_and_acquires_before_owner_resumes() {
        let target_list = list();

        let (mut survivor, survivor_counter) = linked(target_list);

        let (first, _) = linked(target_list);

        let (second, _) = linked(target_list);

        assert_eq!(survivor.register(|| false), WaitState::Armed);

        Chain::with(|chain| {
            let dependency = &target_list.removing;
            let removal = prepare_removal(&first, chain);

            during::<Removal<'_>>(chain, dependency, removal, |owner| {
                assert_eq!(chain.help(dependency), Some(Drive::Blocked));
                drive_until(owner, || {
                    ptr::addr_eq(target_list.head.access().load(Ordering::SeqCst), target_list.root())
                });
                assert!(dependency.access().load(Ordering::SeqCst));
                assert_eq!(target_list.wake_all(), 0);

                let contender = prepare_removal(&second, chain);

                during::<Removal<'_>>(chain, dependency, contender, |contender| {
                    // This turn helps the older remover drain. The gate remains held.
                    assert_eq!(contender.step(), Drive::Advanced);
                    assert!(dependency.access().load(Ordering::SeqCst));
                    assert_eq!(survivor_counter.count(), 0);

                    WakeList::finish::<Removal<'_>>(contender);
                    assert_eq!(survivor_counter.count(), 1);
                    assert!(!dependency.access().load(Ordering::SeqCst));
                });

                assert_eq!(chain.help(dependency), Some(Drive::AlreadyComplete));
                assert_chain(target_list, &[&survivor]);
            });
        });
    }

    /// Simulates an interrupt between a participant step and publication of its next driving phase.
    struct Interrupt<'a, O>(pub O::State, pub &'a Chain, pub &'static WakeList)
    where
        O: Operation;

    // SAFETY:
    //
    // * The probe attempts a bounded chain search and delegates state changes to the participant.
    unsafe impl<O> Operation for Interrupt<'_, O>
    where
        O: Operation,
    {
        type Output = O::Output;
        type State = Self;

        fn step(state: &mut Self) -> Progress<Self::Output> {
            let Self(participant, chain, list) = state;

            let progress = O::step(participant);
            let registrations = list.walkers.access().load(Ordering::SeqCst);

            assert_eq!(chain.help(&list.walkers), Some(Drive::Running));
            assert_eq!(list.walkers.access().load(Ordering::SeqCst), registrations);

            progress
        }

        fn help(state: &mut Self) -> Progress<Self::Output> {
            let Self(participant, ..) = state;

            O::help(participant)
        }
    }

    #[test]
    fn a_running_walker_cannot_be_retired() {
        let target_list = list();

        let (mut link, counter) = linked(target_list);

        assert_eq!(link.register(|| false), WaitState::Armed);

        let count = Chain::with(|chain| {
            let walker = Walker::new(target_list);
            let state = Interrupt::<Walker>(walker, chain, target_list);

            WakeList::run::<Interrupt<'_, Walker>>(chain, &target_list.walkers, state)
        });

        assert_eq!(count, 1);
        assert_eq!(counter.count(), 1);
        assert_eq!(target_list.walkers.access().load(Ordering::SeqCst), 0);
    }

    #[test]
    fn concurrent_removers_return_both_nodes() {
        let target_list = list();

        let (first, _) = linked(target_list);

        let (mut survivor, survivor_counter) = linked(target_list);

        let (second, _) = linked(target_list);

        let start = Barrier::new(3);

        assert_eq!(survivor.register(|| false), WaitState::Armed);

        thread::scope(|scope| {
            let start = &start;
            let first = scope.spawn(move || {
                _ = start.wait();

                unlink(first)
            });
            let second = scope.spawn(move || {
                _ = start.wait();

                unlink(second)
            });

            _ = start.wait();
            _ = target_list.wake_all();

            _ = first.join().expect("first remover completes");
            _ = second.join().expect("second remover completes");
        });

        assert_chain(target_list, &[&survivor]);
        assert_eq!(survivor_counter.count(), 1);
    }

    #[test]
    fn concurrent_registration_and_wake_do_not_lose_event() {
        let target_list = list();

        let (mut target_link, target_counter) = linked(target_list);

        let rendezvous = Arc::new(Barrier::new(2));
        let register_rendezvous = Arc::clone(&rendezvous);

        let register_thread = thread::spawn(move || {
            let wait_state = target_link.register(|| {
                let _rendezvous_state = register_rendezvous.wait();

                false
            });

            (wait_state, target_link)
        });

        let _rendezvous_state = rendezvous.wait();
        let wake_count = target_list.wake_all();
        let register_result = register_thread.join().ok();

        assert!(register_result.is_some());

        let Some((register_state, target_link)) = register_result else {
            return;
        };

        assert!(matches!(register_state, WaitState::Armed | WaitState::Notified));
        assert!(wake_count <= 1);
        assert_eq!(target_counter.count(), 1);
        assert!(!target_link.is_armed());
    }

    #[test]
    fn concurrent_wake_passes_claim_target_once() {
        let target_list = list();

        let (mut target_link, target_counter) = linked(target_list);

        let rendezvous = Arc::new(Barrier::new(3));
        let first_rendezvous = Arc::clone(&rendezvous);
        let second_rendezvous = Arc::clone(&rendezvous);

        assert_eq!(target_link.register(|| false), WaitState::Armed);

        let first_thread = thread::spawn(move || {
            let _rendezvous_state = first_rendezvous.wait();

            target_list.wake_all()
        });
        let second_thread = thread::spawn(move || {
            let _rendezvous_state = second_rendezvous.wait();

            target_list.wake_all()
        });

        let _rendezvous_state = rendezvous.wait();
        let first_count = first_thread.join().ok();
        let second_count = second_thread.join().ok();

        assert!(matches!(
            (first_count, second_count),
            (Some(1), Some(0)) | (Some(0), Some(1))
        ));
        assert_eq!(target_counter.count(), 1);
        assert!(!target_link.is_armed());
    }

    #[test]
    fn concurrent_distinct_nodes_remain_reachable() {
        let target_list = list();
        let first_counter = counter();
        let second_counter = counter();
        let first_node = node();
        let second_node = node();
        let first_target = target(first_counter);
        let second_target = target(second_counter);
        let rendezvous = Arc::new(Barrier::new(3));
        let first_rendezvous = Arc::clone(&rendezvous);
        let second_rendezvous = Arc::clone(&rendezvous);

        let first_thread = thread::spawn(move || {
            let _rendezvous_state = first_rendezvous.wait();

            target_list.link(first_node, first_target)
        });
        let second_thread = thread::spawn(move || {
            let _rendezvous_state = second_rendezvous.wait();

            target_list.link(second_node, second_target)
        });

        let _rendezvous_state = rendezvous.wait();
        let first_link = first_thread.join().ok();
        let second_link = second_thread.join().ok();

        assert!(first_link.is_some());
        assert!(second_link.is_some());

        let Some(mut first_link) = first_link else {
            return;
        };

        let Some(mut second_link) = second_link else {
            return;
        };

        assert_eq!(first_link.register(|| false), WaitState::Armed);
        assert_eq!(second_link.register(|| false), WaitState::Armed);
        assert_eq!(target_list.wake_all(), 2);
        assert_eq!(first_counter.count(), 1);
        assert_eq!(second_counter.count(), 1);
    }
}
