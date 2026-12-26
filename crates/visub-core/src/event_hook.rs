//! Port of `bubblesub2/event_hook.py`, reshaped for ownership.
//!
//! Python's `EventHook` stores callbacks and calls them from inside the
//! mutator that changed something. In Rust that call-from-inside shape
//! hands subscribers a `'static`, `Send` closure with no way to reach the
//! document (the mutator holds `&mut` to it), which pushes `Arc<Mutex<_>>`
//! onto every subscriber and keeps `!Send` Lua functions out. So the
//! work is split in two:
//!
//! - **Model types never hold or call subscribers.** A mutator pushes a
//!   typed event into an [`Outbox`] the model owns (a reused `Vec`: a
//!   steady state allocates nothing). With nobody draining, the outbox
//!   just grows (a model may coalesce state-only events), so every owner
//!   of a model must drain it.
//! - **The owner dispatches.** An [`EventBus<C, E>`] holds the
//!   subscribers. After a mutation or command the owner calls
//!   [`EventBus::dispatch`], which moves the events out of the model's
//!   outbox (a move into a reused buffer, no steady-state allocation) and calls each subscriber as
//!   `FnMut(&mut C, &E)`. `C` is the context the owner passes in,
//!   typically the session or editor that owns the document. Because the
//!   events were moved out first, nothing is borrowed from the model while
//!   subscribers run, so a subscriber can read and change the document
//!   through `C` (a plugin reacting to a changed current line can read
//!   it). Events its changes produce are dispatched in the same call,
//!   until the outbox is quiet.
//!
//! Subscribers are `Box<dyn FnMut(&mut C, &E)>`: no `Send`, no `Sync`.
//! The boxed closure is `'static` only because a `Box<dyn ..>` defaults
//! to it; it owns what it captures (an `mlua::Function`, a frontend
//! handle) and borrows the owner's state through `C` when called, not
//! through captures.
//!
//! Ids: [`SubscriptionId`] is `Copy`, owns nothing, and comes from one
//! process-wide counter, so an id handed to another bus's `unsubscribe`
//! is a harmless `false`. Unsubscribing is explicit: a drop guard would
//! need a back-reference to the bus. `dispatch` takes `&mut self` and
//! subscribers never see the bus, so they cannot subscribe or
//! unsubscribe mid-dispatch; a subscriber that wants that queues it on
//! `C`.
//!
//! Cross-thread delivery is not built in. A worker thread sends events
//! (they are plain data) over an `mpsc` channel; the owner drains the
//! receiver into the same [`Outbox`] (`outbox.push(event)`) before it
//! dispatches, so subscribers always run on the owner's thread. The
//! only `Send` piece is a waker (e.g. egui's `request_repaint`).

use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// Identifies one subscription for [`EventBus::unsubscribe`]. Unique
/// across all buses in the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubscriptionId(u64);

/// Events a model recorded and its owner has not dispatched yet.
#[derive(Debug)]
pub struct Outbox<E> {
    events: Vec<E>,
}

impl<E> Default for Outbox<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E> Outbox<E> {
    pub const fn new() -> Self {
        Self { events: Vec::new() }
    }

    pub fn push(&mut self, event: E) {
        self.events.push(event);
    }

    /// The newest queued event, to overwrite when it only carries state.
    pub fn last_mut(&mut self) -> Option<&mut E> {
        self.events.last_mut()
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Drops the events, as an owner with no subscribers does.
    pub fn clear(&mut self) {
        self.events.clear();
    }

    pub fn as_slice(&self) -> &[E] {
        &self.events
    }

    /// Moves the events to the end of `into`; both sides keep their
    /// capacity.
    fn move_to(&mut self, into: &mut Vec<E>) {
        into.append(&mut self.events);
    }
}

/// Rounds of delivery one [`EventBus::dispatch`] (and the session's pump)
/// allows before it gives up on subscribers that keep emitting.
pub const MAX_ROUNDS: usize = 64;

/// Subscribers kept emitting for [`MAX_ROUNDS`] rounds; the events still
/// queued were dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Runaway;

impl std::fmt::Display for Runaway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "event subscribers kept emitting for {MAX_ROUNDS} rounds")
    }
}

impl std::error::Error for Runaway {}

type Subscriber<C, E> = Box<dyn FnMut(&mut C, &E)>;

pub struct EventBus<C, E> {
    subscribers: Vec<(SubscriptionId, Subscriber<C, E>)>,
    batch: Vec<E>,
}

impl<C, E> Default for EventBus<C, E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C, E> std::fmt::Debug for EventBus<C, E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventBus")
            .field("subscribers", &self.subscribers.len())
            .field("batch", &self.batch.len())
            .finish()
    }
}

impl<C, E> EventBus<C, E> {
    pub const fn new() -> Self {
        Self {
            subscribers: Vec::new(),
            batch: Vec::new(),
        }
    }

    pub fn subscribe(&mut self, callback: impl FnMut(&mut C, &E) + 'static) -> SubscriptionId {
        let id = SubscriptionId(NEXT_ID.fetch_add(1, Ordering::Relaxed));
        self.subscribers.push((id, Box::new(callback)));
        id
    }

    /// Returns whether `id` was subscribed here. (Python raises
    /// `ValueError` for an unknown callback; a bool is easier to ignore
    /// on purpose.)
    pub fn unsubscribe(&mut self, id: SubscriptionId) -> bool {
        match self.subscribers.iter().position(|(sub, _)| *sub == id) {
            Some(at) => {
                drop(self.subscribers.remove(at));
                true
            }
            None => false,
        }
    }

    /// Calls every subscriber with every event in `events`, event by
    /// event, subscribers in subscription order.
    pub fn deliver(&mut self, ctx: &mut C, events: &[E]) {
        for event in events {
            for (_, callback) in &mut self.subscribers {
                callback(ctx, event);
            }
        }
    }

    /// Drains the outbox that `outbox_of` finds in `ctx` and delivers its
    /// events with `ctx` handed to each subscriber, repeating while the
    /// subscribers' own changes record more, for at most [`MAX_ROUNDS`]
    /// rounds. Nothing is borrowed from `ctx` while a subscriber runs.
    ///
    /// Subscribers that keep answering each other's events (Python would
    /// end in `RecursionError`) stop at the cap: what is still queued is
    /// dropped and the call returns [`Runaway`].
    pub fn dispatch(
        &mut self,
        ctx: &mut C,
        outbox_of: impl Fn(&mut C) -> &mut Outbox<E>,
    ) -> Result<(), Runaway> {
        for _ in 0..MAX_ROUNDS {
            if !self.round(ctx, |ctx| Some(outbox_of(ctx))) {
                return Ok(());
            }
        }
        outbox_of(ctx).clear();
        Err(Runaway)
    }

    /// One round of [`dispatch`](Self::dispatch): delivers what the outbox
    /// holds now (if `outbox_of` finds one) and says whether there was
    /// anything. For an owner that drains several buses in one loop, with
    /// its own cap.
    pub fn round(
        &mut self,
        ctx: &mut C,
        outbox_of: impl FnOnce(&mut C) -> Option<&mut Outbox<E>>,
    ) -> bool {
        let mut batch = std::mem::take(&mut self.batch);
        if let Some(outbox) = outbox_of(ctx) {
            outbox.move_to(&mut batch);
        }
        let any = !batch.is_empty();
        if any {
            self.deliver(ctx, &batch);
            batch.clear();
        }
        self.batch = batch;
        any
    }

    pub fn len(&self) -> usize {
        self.subscribers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.subscribers.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct Ctx {
        outbox: Outbox<i32>,
        log: Vec<String>,
    }

    fn outbox(ctx: &mut Ctx) -> &mut Outbox<i32> {
        &mut ctx.outbox
    }

    #[test]
    fn dispatch_calls_subscribers_in_order() {
        let mut bus = EventBus::<Ctx, i32>::new();
        for name in ["a", "b"] {
            bus.subscribe(move |ctx, value| ctx.log.push(format!("{name}{value}")));
        }
        let mut ctx = Ctx::default();
        ctx.outbox.push(1);
        ctx.outbox.push(2);
        bus.dispatch(&mut ctx, outbox).unwrap();
        assert_eq!(ctx.log, ["a1", "b1", "a2", "b2"]);
        assert!(ctx.outbox.is_empty());
    }

    #[test]
    fn subscribers_need_not_be_send() {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&seen);
        let mut bus = EventBus::<Ctx, i32>::new();
        bus.subscribe(move |_, value| sink.borrow_mut().push(*value));
        let mut ctx = Ctx::default();
        ctx.outbox.push(7);
        bus.dispatch(&mut ctx, outbox).unwrap();
        assert_eq!(*seen.borrow(), [7]);
    }

    #[test]
    fn a_subscriber_may_act_on_the_context_and_queue_more() {
        let mut bus = EventBus::<Ctx, i32>::new();
        bus.subscribe(|ctx, value| {
            ctx.log.push(format!("saw {value}"));
            if *value < 3 {
                ctx.outbox.push(value + 1);
            }
        });
        let mut ctx = Ctx::default();
        ctx.outbox.push(1);
        bus.dispatch(&mut ctx, outbox).unwrap();
        assert_eq!(ctx.log, ["saw 1", "saw 2", "saw 3"]);
    }

    #[test]
    fn unsubscribe_stops_delivery_and_reports() {
        let mut bus = EventBus::<Ctx, i32>::new();
        let id = bus.subscribe(|ctx, value| ctx.log.push(value.to_string()));
        let mut ctx = Ctx::default();
        ctx.outbox.push(1);
        bus.dispatch(&mut ctx, outbox).unwrap();
        assert!(bus.unsubscribe(id));
        assert!(!bus.unsubscribe(id));
        ctx.outbox.push(2);
        bus.dispatch(&mut ctx, outbox).unwrap();
        assert_eq!(ctx.log, ["1"]);
        assert!(bus.is_empty());
    }

    #[test]
    fn subscribers_that_keep_emitting_stop_at_the_cap() {
        let mut bus = EventBus::<Ctx, i32>::new();
        bus.subscribe(|ctx, value| ctx.outbox.push(value + 1));
        let mut ctx = Ctx::default();
        ctx.outbox.push(0);
        assert_eq!(bus.dispatch(&mut ctx, outbox), Err(Runaway));
        assert!(ctx.outbox.is_empty());
        // the bus still works afterwards
        assert_eq!(bus.dispatch(&mut ctx, outbox), Ok(()));
    }

    #[test]
    fn a_round_without_an_outbox_delivers_nothing() {
        let mut bus = EventBus::<Ctx, i32>::new();
        bus.subscribe(|ctx, value| ctx.log.push(value.to_string()));
        let mut ctx = Ctx::default();
        ctx.outbox.push(1);
        assert!(!bus.round(&mut ctx, |_| None));
        assert!(bus.round(&mut ctx, |ctx| Some(&mut ctx.outbox)));
        assert!(!bus.round(&mut ctx, |ctx| Some(&mut ctx.outbox)));
        assert_eq!(ctx.log, ["1"]);
    }

    #[test]
    fn ids_are_not_reused() {
        let mut bus = EventBus::<(), ()>::new();
        let first = bus.subscribe(|(), ()| {});
        bus.unsubscribe(first);
        let second = bus.subscribe(|(), ()| {});
        assert_ne!(first, second);
        assert!(!bus.unsubscribe(first));
        assert_eq!(bus.len(), 1);
    }

    #[test]
    fn a_foreign_id_unsubscribes_nothing() {
        let mut a = EventBus::<(), ()>::new();
        let mut b = EventBus::<(), ()>::new();
        let from_a = a.subscribe(|(), ()| {});
        let from_b = b.subscribe(|(), ()| {});
        assert_ne!(from_a, from_b);
        assert!(!b.unsubscribe(from_a));
        assert!(!a.unsubscribe(from_b));
        assert_eq!((a.len(), b.len()), (1, 1));
    }

    #[test]
    fn callbacks_may_keep_state() {
        let mut bus = EventBus::<Ctx, i32>::new();
        let mut seen = 0;
        bus.subscribe(move |ctx, value| {
            seen += value;
            ctx.log = vec![seen.to_string()];
        });
        let mut ctx = Ctx::default();
        ctx.outbox.push(2);
        ctx.outbox.push(3);
        bus.dispatch(&mut ctx, outbox).unwrap();
        assert_eq!(ctx.log, ["5"]);
    }
}
