#![cfg_attr(not(any(test, usermode)), no_std)]

//! Processor context transfer and stack storage.
//!
//! The x86-64 transfer saves and restores general-purpose registers, the FS and GS bases,
//! and an interrupt return frame.
//!
//! # Stacks and suspended execution
//!
//! The caller reserves a writable stack for a fresh call, and the architecture supplies its
//! initial stack pointer. A saved context can resume only while the stack and all live frames
//! and borrows remain valid.
//!
//! # Event return and cooperative dependencies
//!
//! The current transfer operates at a synchronous call boundary. Surfacing a hardware event to
//! a parent requires capturing the interrupted child's state and returning an event to the parent's
//! drive scope. That scope must stay live until the child can resume on the same processor. Entry
//! must restore supervisor mappings and the trusted LOCAL base before accessing ordinary processor
//! state. Legacy IDT and FRED each require their own capture and return path.
//!
//! The event design uses Isolate ancestry and machine phase to identify the interrupted invocation
//! in heart entry code. The ordinary LOCAL cooperative chain records the live operations that a
//! nested context may help. Saving a continuation leaves its operation scopes and borrows live.
//!
//! Suppose a child publishes an operation above a parent's operation. Parking the child and
//! restoring the parent does not pop the child's descriptor. Withdrawal by the parent would
//! restore its own saved predecessor, skipping the child. Event return with a published
//! operation therefore needs a protocol that accounts for parked descriptors and restores
//! nesting before re-entry. The current cooperative contract permits parking only after scope
//! withdrawal.
//!
//! A handler that encounters a running driver can return so the suspended execution can reach
//! its next committed boundary. Continuing the handler across that return requires a separate
//! continuation contract covering both live stacks, event receipt settlement, and cooperative
//! scope visibility and lifetime.

pub mod arch;

pub mod job;

pub mod stack;
