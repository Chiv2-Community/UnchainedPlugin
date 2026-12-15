//! Ordered event delivery for gameplay and broadcasts. Only the gameplay bus needs ticks.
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
pub trait Subscriber<T>: Send + Sync {
    /// Override only for multiple instances of one type on the same bus.
    fn identifier(&self) -> &'static str { std::any::type_name::<Self>() }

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
    pub async fn subscribe(&self, subscriber: impl Subscriber<E> + 'static) -> bool {
        let mut subscribers = self.subscribers.lock().await;
        let id = subscriber.identifier();
        if subscribers.iter().any(|s| s.identifier() == id) {
            serror!("Duplicate subscriber identifier: {id}");
            return false;
        }
        subscribers.push(Box::new(subscriber));
        true
    }

    pub async fn unsubscribe_by_id(&self, name: &str) {
        let mut subscribers = self.subscribers.lock().await;
        subscribers.retain(|s| s.identifier() != name);
    }

    pub fn start(self: &Arc<Self>, tick_rate: Option<Duration>) -> EventPublisher<E> {
        let (publisher, mut receiver) = EventPublisher::channel();
        let bus = self.clone();

        let handle = tokio::runtime::Handle::try_current()
            .unwrap_or_else(|_| crate::unchained::features::tokio_runtime::TOKIO_RUNTIME.handle().clone());
        
        handle.spawn(async move {
            while let Some(event) = receiver.recv().await {
                bus.dispatch(event).await;
            }
        });

        let Some(tick_rate) = tick_rate else { return publisher };
        let bus = self.clone();
        handle.spawn(async move {
            let mut interval = tokio::time::interval(tick_rate);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                interval.tick().await;
                let mut subscribers = bus.subscribers.lock().await;
                for subscriber in subscribers.iter_mut() {
                    subscriber.on_tick().await;
                }
            }
        });

        publisher
    }


    async fn dispatch(&self, event: E) {
        let mut subscribers = self.subscribers.lock().await;
        for subscriber in subscribers.iter_mut() {
            subscriber.on_event(&event).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Mutex;

    #[derive(Clone, Debug, PartialEq)]
    enum TestEvent {
        Hello,
        World,
    }

    struct TestSubscriber {
        name: &'static str,
        events: Arc<Mutex<Vec<TestEvent>>>,
        ticks: Arc<Mutex<u32>>,
    }

    #[async_trait]
    impl Subscriber<TestEvent> for TestSubscriber {
        fn identifier(&self) -> &'static str {
            self.name
        }

        async fn on_event(&mut self, event: &TestEvent) {
            let mut events = self.events.lock().await;
            events.push(event.clone());
        }

        async fn on_tick(&mut self) {
            let mut ticks = self.ticks.lock().await;
            *ticks += 1;
        }
    }

    fn sub(name: &'static str) -> TestSubscriber {
        TestSubscriber {
            name,
            events: Arc::new(Mutex::new(Vec::new())),
            ticks: Arc::new(Mutex::new(0)),
        }
    }

    #[tokio::test]
    async fn initial_subscriber_receives_first_event() {
        let subscriber = sub("initial");
        let events = subscriber.events.clone();
        let bus = EventBus::with_subscriber(subscriber);
        bus.dispatch(TestEvent::Hello).await;
        assert_eq!(*events.lock().await, vec![TestEvent::Hello]);
    }

    #[tokio::test(start_paused = true)]
    async fn test_event_dispatch() {
        let sub = sub("test_subscriber");
        let events = Arc::clone(&sub.events);

        let bus = Arc::new(EventBus::new());
        assert!(bus.subscribe(sub).await);
        let publisher = bus.start(None);

        publisher.publish(TestEvent::Hello);
        publisher.publish(TestEvent::World);

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(*events.lock().await, [TestEvent::Hello, TestEvent::World]);
    }

    #[tokio::test(start_paused = true)]
    async fn test_multiple_subscribers_same_rate() {
        let sub1 = sub("sub1");
        let ticks1 = Arc::clone(&sub1.ticks);

        let sub2 = sub("sub2");
        let ticks2 = Arc::clone(&sub2.ticks);

        let bus = Arc::new(EventBus::<TestEvent>::new());
        let _publisher = bus.start(Some(Duration::from_millis(100)));

        assert!(bus.subscribe(sub1).await);
        assert!(bus.subscribe(sub2).await);

        tokio::time::sleep(Duration::from_millis(350)).await;

        let count1 = *ticks1.lock().await;
        let count2 = *ticks2.lock().await;

        assert!(count1 >= 2, "Subscriber 1 expected at least 2 ticks, got {}", count1);
        assert!(count2 >= 2, "Subscriber 2 expected at least 2 ticks, got {}", count2);
    }

    #[tokio::test]
    async fn test_identifier_uniqueness() {
        let bus = EventBus::new();
        assert!(bus.subscribe(sub("duplicate")).await);
        assert!(!bus.subscribe(sub("duplicate")).await);
    }

    #[tokio::test]
    async fn test_subscribe_unsubscribe() {
        let sub = sub("test_subscriber");
        let events = Arc::clone(&sub.events);

        let bus = EventBus::new();
        let id = sub.identifier();

        assert!(bus.subscribe(sub).await);
        bus.dispatch(TestEvent::Hello).await;
        bus.unsubscribe_by_id(id).await;
        bus.dispatch(TestEvent::World).await;
        assert_eq!(*events.lock().await, [TestEvent::Hello]);
    }

}
