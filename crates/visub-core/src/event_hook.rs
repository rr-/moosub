//! Port of `bubblesub2/event_hook.py`.
//!
//! A multi-subscriber callback list. Python's `EventHook` takes any
//! arguments; here the hook is generic over one payload type `A`
//! (`()` for none, a tuple for several) and callbacks receive `&A`.
//!
//! # Design: how subscribers are held
//!
//! The hook owns its callbacks as `Box<dyn FnMut(&A) + Send>` in a `Vec`,
//! each tagged with a [`SubscriptionId`] handed back by
//! [`EventHook::subscribe`]. Unsubscribing is explicit, by id.
//!
//! A drop-guard (`Subscription` that unsubscribes when dropped) was
//! rejected: it would need a back-reference to the hook, i.e. the very
//! `Rc<RefCell<EventHook>>` web this design avoids. An id is `Copy`, owns
//! nothing, and stays valid to hold after the hook is gone (unsubscribing
//! from a different hook, or twice, is a harmless `false`).
//!
//! Consequences worth knowing:
//!
//! - `emit` takes `&mut self`, so a callback cannot subscribe, unsubscribe
//!   or emit on the same hook while it runs. The borrow checker rules out
//!   the reentrancy that Python handled by iterating over a copy of the
//!   list. A subscriber that needs to react by changing a hook queues the
//!   work and does it after `emit` returns.
//! - Callbacks are `'static` and `Send`: they cannot borrow the owner's
//!   state. A subscriber shares state with its owner through a channel, an
//!   `Arc<Mutex<_>>` or an atomic, which makes the sharing explicit at
//!   each site instead of hidden in the hook. `Send` keeps a hook
//!   usable from another thread (see `changes::ChangeBus`).
//! - Emitting with no subscribers walks an empty `Vec`: no allocation.
//! - Python's rule "a subscriber tied to the hook's own lifetime may skip
//!   `unsubscribe()`" holds trivially: callbacks are dropped with the hook.

/// Identifies one subscription for [`EventHook::unsubscribe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubscriptionId(u64);

type Callback<A> = Box<dyn FnMut(&A) + Send>;

pub struct EventHook<A> {
    subscribers: Vec<(SubscriptionId, Callback<A>)>,
    next_id: u64,
}

impl<A> Default for EventHook<A> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A> std::fmt::Debug for EventHook<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventHook")
            .field("next_id", &self.next_id)
            .field("subscribers", &self.subscribers.len())
            .finish()
    }
}

impl<A> EventHook<A> {
    pub const fn new() -> Self {
        Self {
            subscribers: Vec::new(),
            next_id: 0,
        }
    }

    pub fn subscribe(&mut self, callback: impl FnMut(&A) + Send + 'static) -> SubscriptionId {
        let id = SubscriptionId(self.next_id);
        self.next_id += 1;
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

    /// Calls every subscriber, in subscription order.
    pub fn emit(&mut self, args: &A) {
        for (_, callback) in &mut self.subscribers {
            callback(args);
        }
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
    use std::sync::{Arc, Mutex};

    fn recorder() -> (Arc<Mutex<Vec<String>>>, impl FnMut(&i32) + Send + 'static) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log);
        (log, move |value: &i32| {
            sink.lock().unwrap().push(format!("{value}"));
        })
    }

    #[test]
    fn emit_calls_subscribers_in_order() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut hook = EventHook::<i32>::new();
        for name in ["a", "b"] {
            let sink = Arc::clone(&log);
            hook.subscribe(move |value| sink.lock().unwrap().push(format!("{name}{value}")));
        }
        hook.emit(&1);
        hook.emit(&2);
        assert_eq!(*log.lock().unwrap(), ["a1", "b1", "a2", "b2"]);
    }

    #[test]
    fn unsubscribe_stops_delivery_and_reports() {
        let (log, callback) = recorder();
        let mut hook = EventHook::new();
        let id = hook.subscribe(callback);
        hook.emit(&1);
        assert!(hook.unsubscribe(id));
        assert!(!hook.unsubscribe(id));
        hook.emit(&2);
        assert_eq!(*log.lock().unwrap(), ["1"]);
        assert!(hook.is_empty());
    }

    #[test]
    fn ids_are_not_reused() {
        let mut hook = EventHook::<()>::new();
        let first = hook.subscribe(|()| {});
        hook.unsubscribe(first);
        let second = hook.subscribe(|()| {});
        assert_ne!(first, second);
        assert!(!hook.unsubscribe(first));
        assert_eq!(hook.len(), 1);
    }

    #[test]
    fn callbacks_may_keep_state() {
        let total = Arc::new(Mutex::new(0));
        let sink = Arc::clone(&total);
        let mut hook = EventHook::<i32>::new();
        let mut seen = 0;
        hook.subscribe(move |value| {
            seen += value;
            *sink.lock().unwrap() = seen;
        });
        hook.emit(&2);
        hook.emit(&3);
        assert_eq!(*total.lock().unwrap(), 5);
    }
}
