//! Ordered event delivery for gameplay and broadcasts. Only the gameplay bus needs ticks.
use std::any::{Any, TypeId};
use std::sync::Arc;
use std::time::Duration;
use async_trait::async_trait;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct EventPublisher<T> {
    bus: UnboundedSender<T>
}
impl<T> EventPublisher<T> {
    pub(crate) fn channel() -> (Self, tokio::sync::mpsc::UnboundedReceiver<T>) {
        let (bus, receiver) = tokio::sync::mpsc::unbounded_channel();
        (Self { bus }, receiver)
    }

    pub fn publish(&self, event: T) {
        let _ = self.bus.send(event);
    }
}

#[async_trait]
pub trait Subscriber<T>: Any + Send + Sync {
    async fn on_event(&mut self, _event: &T) {}

    /// Called periodically at the bus's tick rate.
    async fn on_tick(&mut self) {}
}

pub struct EventBus<E> {
    subscribers: Mutex<Vec<Box<dyn Subscriber<E>>>>,
}

impl<E: Send + Sync + 'static> EventBus<E> {
    pub fn new() -> Self {
        Self { subscribers: Mutex::new(Vec::new()) }
    }

    pub fn with_subscriber(subscriber: impl Subscriber<E> + 'static) -> Self {
        Self { subscribers: Mutex::new(vec![Box::new(subscriber)]) }
    }

    /// Returns false if this subscriber is already installed.
    pub async fn subscribe<S: Subscriber<E>>(&self, subscriber: S) -> bool {
        let mut subscribers = self.subscribers.lock().await;
        if subscribers.iter().any(|s| s.as_ref().type_id() == TypeId::of::<S>()) {
            serror!("Duplicate subscriber: {}", std::any::type_name::<S>());
            return false;
        }
        subscribers.push(Box::new(subscriber));
        true
    }

    pub fn start(self: &Arc<Self>, tick_rate: Option<Duration>) -> EventPublisher<E> {
        let (publisher, mut receiver) = EventPublisher::channel();
        let bus = self.clone();

        let handle = tokio::runtime::Handle::try_current()
            .unwrap_or_else(|_| crate::unchained::features::tokio_runtime::TOKIO_RUNTIME.handle().clone());

        handle.spawn(async move {
            let Some(rate) = tick_rate else {
                while let Some(event) = receiver.recv().await {
                    bus.dispatch(event).await;
                }
                return;
            };
            let mut ticks = tokio::time::interval(rate);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    event = receiver.recv() => match event {
                        Some(event) => bus.dispatch(event).await,
                        None => break,
                    },
                    _ = ticks.tick() => {
                        for subscriber in bus.subscribers.lock().await.iter_mut() {
                            subscriber.on_tick().await;
                        }
                    }
                }
            }
        });
        publisher
    }

    async fn dispatch(&self, event: E) {
        for subscriber in self.subscribers.lock().await.iter_mut() {
            subscriber.on_event(&event).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Recorder<const ID: u8>(EventPublisher<(u8, &'static str)>);

    #[async_trait]
    impl<const ID: u8> Subscriber<&'static str> for Recorder<ID> {
        async fn on_event(&mut self, event: &&'static str) {
            self.0.publish((ID, *event));
        }

        async fn on_tick(&mut self) {
            self.0.publish((ID, "tick"));
        }
    }

    #[tokio::test]
    async fn ordered_delivery_includes_late_subscribers_once() {
        let (log, mut recorded) = EventPublisher::channel();
        let bus = Arc::new(EventBus::with_subscriber(Recorder::<1>(log.clone())));
        let publisher = bus.start(None);
        publisher.publish("first");
        assert_eq!(recorded.recv().await, Some((1, "first")));
        assert!(bus.subscribe(Recorder::<2>(log.clone())).await);
        assert!(!bus.subscribe(Recorder::<1>(log)).await);
        publisher.publish("second");
        publisher.publish("third");
        drop(publisher);
        drop(bus);
        for event in ["second", "third"] {
            assert_eq!(recorded.recv().await, Some((1, event)));
            assert_eq!(recorded.recv().await, Some((2, event)));
        }
        assert_eq!(recorded.recv().await, None);
    }

    #[tokio::test(start_paused = true)]
    async fn ticks_reach_each_subscriber_and_stop_when_the_channel_closes() {
        let (log, mut recorded) = EventPublisher::channel();
        let bus = Arc::new(EventBus::new());
        assert!(bus.subscribe(Recorder::<1>(log.clone())).await);
        assert!(bus.subscribe(Recorder::<2>(log)).await);
        let publisher = bus.start(Some(Duration::from_millis(100)));
        for _ in 0..2 {
            assert_eq!(recorded.recv().await, Some((1, "tick")));
            assert_eq!(recorded.recv().await, Some((2, "tick")));
        }
        drop(publisher);
        drop(bus);
        assert_eq!(recorded.recv().await, None);
    }
}
