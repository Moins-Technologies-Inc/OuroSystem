//! Event subscription fan-out hub backed by [`ouro_runtime::queue::Coalescing`] (CORE-012, R11).
//!
//! Each [`Subscription`] owns a bounded coalescing queue (`system.events.queue_capacity`, default
//! 256 distinct [`EventKey`]s). Newer updates for the same key replace older queued updates in
//! place with zero timers and zero wakeups while idle. When a subscriber's queue overflows,
//! `ouro-runtime` yields [`Item::Resync`], which [`Subscription`] expands into one
//! [`Event::Resync`] per subscribed [`Backend`].

use core::num::NonZeroUsize;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_core::Stream;
use ouro_runtime::RecvError;
use ouro_runtime::queue::{Coalescing, Item, Producer};

use crate::error::{InternalKind, SystemError};
use crate::text::hash_str_u64;
use crate::{Backend, CapState, DomainSet, Event};

/// Coalescing key identifying one logical event slot inside a [`Subscription`] queue (R11).
///
/// ```
/// use ouro_system::Backend;
/// use ouro_system::hub::EventKey;
///
/// let a = EventKey::new(Backend::Power, "/org/freedesktop/UPower", "OnBattery");
/// let b = EventKey::new(Backend::Power, "/org/freedesktop/UPower", "OnBattery");
/// assert_eq!(a, b);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EventKey {
    /// Backend family that produced the event.
    pub backend: Backend,
    /// Deterministic hash of the target object path or identifier (`0` for global events).
    pub object_hash: u64,
    /// Static field or event kind name.
    pub field: &'static str,
}

impl EventKey {
    /// Build a coalescing key for a specific object (hashed deterministically) and field.
    #[must_use]
    pub fn new(backend: Backend, object: &str, field: &'static str) -> Self {
        Self {
            backend,
            object_hash: hash_str_u64(object),
            field,
        }
    }

    /// Build a backend-wide coalescing key (`object_hash = 0`).
    #[must_use]
    pub const fn global(backend: Backend, field: &'static str) -> Self {
        Self {
            backend,
            object_hash: 0,
            field,
        }
    }
}

/// Optional lifecycle hook invoked when a domain transitions between 0 and 1 active subscribers.
///
/// Used by backends to register D-Bus match rules, `FdWatch` descriptors, or stream child
/// processes on first subscriber and tear them down when the last subscriber drops.
pub trait DomainLifecycle: Send + Sync {
    /// Called outside the hub mutex when one or more domain bits become active (`0 -> 1`).
    fn on_domains_activated(&self, newly_active: DomainSet);
    /// Called outside the hub mutex when one or more domain bits become inactive (`1 -> 0`).
    fn on_domains_deactivated(&self, newly_inactive: DomainSet);
}

struct SubscriberEntry {
    id: u64,
    domains: DomainSet,
    tx: Producer<EventKey, Event>,
}

struct HubState {
    subscribers: Vec<SubscriberEntry>,
    domain_refs: [usize; 14],
    lifecycle: Option<Arc<dyn DomainLifecycle>>,
}

struct HubInner {
    capacity: NonZeroUsize,
    next_id: AtomicU64,
    state: Mutex<HubState>,
}

/// Shared event fan-out hub distributing [`Event`]s to active [`Subscription`]s.
///
/// Owns no threads and no timers; idle subscriptions cause zero wakeups.
///
/// ```
/// use ouro_system::{Backend, CapState, DomainSet, Event};
/// use ouro_system::hub::Hub;
///
/// let hub = Hub::new(64);
/// let sub = hub.subscribe(DomainSet::POWER);
/// hub.publish_capability(Backend::Power, CapState::Available);
/// assert_eq!(
///     sub.try_recv().unwrap(),
///     Some(Event::Capability { backend: Backend::Power, state: CapState::Available })
/// );
/// ```
pub struct Hub {
    inner: Arc<HubInner>,
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub")
            .field("capacity", &self.inner.capacity)
            .field("subscribers", &self.subscriber_count())
            .finish()
    }
}

impl Hub {
    /// Create a new event hub where each [`Subscription`] holds up to `queue_capacity`
    /// distinct coalescing keys (clamped to at least 1).
    #[must_use]
    pub fn new(queue_capacity: usize) -> Self {
        let capacity = NonZeroUsize::new(queue_capacity).unwrap_or(NonZeroUsize::MIN);
        Self {
            inner: Arc::new(HubInner {
                capacity,
                next_id: AtomicU64::new(1),
                state: Mutex::new(HubState {
                    subscribers: Vec::new(),
                    domain_refs: [0; 14],
                    lifecycle: None,
                }),
            }),
        }
    }

    /// Install a [`DomainLifecycle`] hook to manage per-domain sources on subscribe/teardown.
    pub fn set_lifecycle(&self, hook: Arc<dyn DomainLifecycle>) {
        let mut st = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st.lifecycle = Some(hook);
    }

    /// Create a new [`Subscription`] for `domains`.
    ///
    /// Dropping the returned [`Subscription`] unsubscribes and triggers domain teardown when the
    /// last subscriber for a domain drops.
    #[must_use]
    pub fn subscribe(&self, domains: DomainSet) -> Subscription {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = Coalescing::new(self.inner.capacity);
        let (newly_active, lifecycle) = {
            let mut st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            st.subscribers.push(SubscriberEntry { id, domains, tx });
            let mut newly_bits: u16 = 0;
            for bit in 0..14u16 {
                let mask = 1u16 << bit;
                if (domains.bits() & mask) != 0
                    && let Some(slot) = st.domain_refs.get_mut(usize::from(bit))
                {
                    if *slot == 0 {
                        newly_bits |= mask;
                    }
                    *slot = slot.saturating_add(1);
                }
            }
            (DomainSet::from_bits(newly_bits), st.lifecycle.clone())
        };

        if !newly_active.is_empty()
            && let Some(hook) = lifecycle
        {
            hook.on_domains_activated(newly_active);
        }

        Subscription {
            rx,
            domains,
            pending_resyncs: Mutex::new(VecDeque::new()),
            guard: SubDropGuard {
                id,
                domains,
                inner: Arc::clone(&self.inner),
            },
        }
    }

    /// Publish an [`Event`] under `key` to every active subscriber whose [`DomainSet`] intersects
    /// `domain`.
    pub fn publish(&self, domain: DomainSet, key: EventKey, event: Event) {
        let targets: Vec<(u64, Producer<EventKey, Event>)> = {
            let st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            st.subscribers
                .iter()
                .filter(|s| s.domains.intersects(domain))
                .map(|s| (s.id, s.tx.clone()))
                .collect()
        };

        let mut gone_ids = Vec::new();
        for (id, tx) in targets {
            if tx.push(key, event.clone()).is_err() {
                gone_ids.push(id);
            }
        }

        if !gone_ids.is_empty() {
            let mut st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            st.subscribers.retain(|s| !gone_ids.contains(&s.id));
        }
    }

    /// Publish a [`Event::Capability`] transition for `backend`.
    pub fn publish_capability(&self, backend: Backend, state: CapState) {
        self.publish(
            backend.domain(),
            EventKey::global(backend, "capability"),
            Event::Capability { backend, state },
        );
    }

    /// Publish an explicit [`Event::Resync`] for `backend` (for example after daemon restart).
    pub fn publish_resync(&self, backend: Backend) {
        self.publish(
            backend.domain(),
            EventKey::global(backend, "resync"),
            Event::Resync(backend),
        );
    }

    /// Return the number of currently active subscriptions.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .subscribers
            .len()
    }

    /// Return the union of all domains that currently have at least one active subscriber.
    #[must_use]
    pub fn active_domains(&self) -> DomainSet {
        let st = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut bits: u16 = 0;
        for (idx, &count) in st.domain_refs.iter().enumerate() {
            if count > 0
                && let Ok(bit) = u16::try_from(idx)
            {
                bits |= 1u16 << bit;
            }
        }
        DomainSet::from_bits(bits)
    }
}

struct SubDropGuard {
    id: u64,
    domains: DomainSet,
    inner: Arc<HubInner>,
}

impl Drop for SubDropGuard {
    fn drop(&mut self) {
        let (removed, newly_inactive, lifecycle) = {
            let mut st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut removed_entry = None;
            if let Some(pos) = st.subscribers.iter().position(|s| s.id == self.id) {
                removed_entry = Some(st.subscribers.swap_remove(pos));
            }
            let mut inactive_bits: u16 = 0;
            for bit in 0..14u16 {
                let mask = 1u16 << bit;
                if (self.domains.bits() & mask) != 0
                    && let Some(slot) = st.domain_refs.get_mut(usize::from(bit))
                {
                    *slot = slot.saturating_sub(1);
                    if *slot == 0 {
                        inactive_bits |= mask;
                    }
                }
            }
            (
                removed_entry,
                DomainSet::from_bits(inactive_bits),
                st.lifecycle.clone(),
            )
        };
        drop(removed);
        if !newly_inactive.is_empty()
            && let Some(hook) = lifecycle
        {
            hook.on_domains_deactivated(newly_inactive);
        }
    }
}

/// Active subscription to a [`DomainSet`] of [`Event`]s backed by [`Coalescing`].
///
/// Dropping a `Subscription` unsubscribes from the [`Hub`] and tears down domain sources when
/// no subscribers remain for a domain.
pub struct Subscription {
    rx: Coalescing<EventKey, Event>,
    domains: DomainSet,
    pending_resyncs: Mutex<VecDeque<Backend>>,
    guard: SubDropGuard,
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("domains", &self.domains)
            .finish_non_exhaustive()
    }
}

impl Subscription {
    /// Return the [`DomainSet`] this subscription receives.
    #[must_use]
    pub const fn domains(&self) -> DomainSet {
        self.domains
    }

    fn pop_pending_resync(&self) -> Option<Event> {
        self.pending_resyncs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .map(Event::Resync)
    }

    fn expand_item(&self, item: Item<EventKey, Event>) -> Option<Event> {
        match item {
            Item::Value(_, ev) => Some(ev),
            Item::Resync { dropped } => {
                tracing::warn!(
                    target: "ouro_system",
                    dropped,
                    "event queue overflow; emitting Resync per subscribed backend"
                );
                let mut backends = self.domains.backends();
                let first = backends.first().copied();
                if backends.len() > 1 {
                    let mut pending = self
                        .pending_resyncs
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for backend in backends.drain(1..) {
                        pending.push_back(backend);
                    }
                }
                first.map(Event::Resync)
            }
        }
    }

    /// Block the current thread until the next [`Event`] arrives (zero-wakeup while idle).
    ///
    /// Returns [`SystemError::Internal`] with [`InternalKind::Reentrant`] if called on an
    /// `ouro-runtime` async worker thread (R10).
    pub fn recv(&self) -> Result<Event, SystemError> {
        if let Some(ev) = self.pop_pending_resync() {
            return Ok(ev);
        }
        loop {
            match self.rx.recv() {
                Ok(item) => {
                    if let Some(ev) = self.expand_item(item) {
                        return Ok(ev);
                    }
                }
                Err(RecvError::Reentrant { trace }) => {
                    return Err(SystemError::Internal {
                        kind: InternalKind::Reentrant,
                        what: "hub",
                        trace,
                    });
                }
                Err(RecvError::Closed) => {
                    return Err(SystemError::Gone {
                        what: "subscription",
                    });
                }
                Err(RecvError::Timeout) => {
                    return Err(SystemError::Timeout { op: "hub" });
                }
                Err(_) => {
                    return Err(SystemError::Internal {
                        kind: InternalKind::Runtime,
                        what: "hub",
                        trace: ouro_runtime::error::Trace::capture(),
                    });
                }
            }
        }
    }

    /// Block up to `timeout` for the next [`Event`], returning `Ok(None)` on timeout.
    ///
    /// Refused on `ouro-runtime` async worker threads with [`InternalKind::Reentrant`] (R10).
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<Event>, SystemError> {
        if let Some(ev) = self.pop_pending_resync() {
            return Ok(Some(ev));
        }
        match self.rx.recv_timeout(timeout) {
            Ok(item) => Ok(self.expand_item(item)),
            Err(RecvError::Timeout) => Ok(None),
            Err(RecvError::Reentrant { trace }) => Err(SystemError::Internal {
                kind: InternalKind::Reentrant,
                what: "hub",
                trace,
            }),
            Err(RecvError::Closed) => Err(SystemError::Gone {
                what: "subscription",
            }),
            Err(_) => Err(SystemError::Internal {
                kind: InternalKind::Runtime,
                what: "hub",
                trace: ouro_runtime::error::Trace::capture(),
            }),
        }
    }

    /// Return the next queued [`Event`] without blocking, or `Ok(None)` if empty.
    pub fn try_recv(&self) -> Result<Option<Event>, SystemError> {
        if let Some(ev) = self.pop_pending_resync() {
            return Ok(Some(ev));
        }
        Ok(self.rx.try_recv().and_then(|item| self.expand_item(item)))
    }

    /// Convert this subscription into an async [`futures_core::Stream`] (suitable for iced).
    pub fn into_stream(self) -> impl Stream<Item = Event> + Send {
        let pending = self
            .pending_resyncs
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        HubStream {
            inner: Box::pin(self.rx.into_stream()),
            domains: self.domains,
            pending_resyncs: pending,
            _guard: self.guard,
        }
    }
}

struct HubStream {
    inner: Pin<Box<dyn Stream<Item = Item<EventKey, Event>> + Send>>,
    domains: DomainSet,
    pending_resyncs: VecDeque<Backend>,
    _guard: SubDropGuard,
}

impl Stream for HubStream {
    type Item = Event;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(backend) = self.pending_resyncs.pop_front() {
            return Poll::Ready(Some(Event::Resync(backend)));
        }
        match self.inner.as_mut().poll_next(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Ready(Some(Item::Value(_, ev))) => Poll::Ready(Some(ev)),
            Poll::Ready(Some(Item::Resync { dropped })) => {
                tracing::warn!(
                    target: "ouro_system",
                    dropped,
                    "event stream overflow; emitting Resync per subscribed backend"
                );
                let mut backends = self.domains.backends();
                let first = backends.first().copied();
                for backend in backends.drain(1..) {
                    self.pending_resyncs.push_back(backend);
                }
                match first {
                    Some(backend) => Poll::Ready(Some(Event::Resync(backend))),
                    None => Poll::Pending,
                }
            }
        }
    }
}
