//! Nonblocking Discord publication. Each channel has one batching worker, with
//! reserved capacity for interactive messages and a bounded FIFO event-log lane.
//! Dashboard updates replace pending state rather than building a backlog.
use super::diagnostics;
use crate::unchained::events::models::GameEvent;
use crate::unchained::modules::discord::event_log::{
    batch::{Batch, MAX_CHARACTERS},
    EventLogSubscriber,
};
use futures::FutureExt;
use serenity::all::{ChannelId, CreateEmbed, CreateMessage, EditMessage, Http, MessageId};
use serenity::http::Route;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

const MESSAGE_CAPACITY: usize = 64;
const EVENT_CAPACITY: usize = 256;
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
const DASHBOARD_INTERVAL: Duration = Duration::from_secs(5);
const SLOW_SEND: Duration = Duration::from_secs(10);
const MESSAGE_BURST: usize = 4;
const MAX_OUTSTANDING: usize = 64;

/// One queue per channel, shared by all subscribers targeting that channel.
pub struct DiscordOutbox {
    messages: mpsc::Sender<Queued<CreateMessage>>,
    events: mpsc::Sender<Queued<GameEvent>>,
    dashboard: watch::Sender<Option<CreateEmbed>>,
    drops: Mutex<(usize, Instant)>,
}

struct ChannelReceiver {
    worker: u64,
    messages: mpsc::Receiver<Queued<CreateMessage>>,
    events: mpsc::Receiver<Queued<GameEvent>>,
    dashboard: watch::Receiver<Option<CreateEmbed>>,
}

#[derive(Debug)]
struct Queued<T> {
    value: T,
    published: Instant,
}

impl<T> Queued<T> {
    fn new(value: T) -> Self {
        Self {
            value,
            published: Instant::now(),
        }
    }
}

enum Delivery {
    Message(CreateMessage),
    Dashboard(Option<MessageId>, CreateEmbed),
}

fn channel() -> (Arc<DiscordOutbox>, ChannelReceiver) {
    let (messages, message_rx) = mpsc::channel(MESSAGE_CAPACITY);
    let (events, event_rx) = mpsc::channel(EVENT_CAPACITY);
    let (dashboard, dashboard_rx) = watch::channel(None);
    (
        Arc::new(DiscordOutbox {
            messages,
            events,
            dashboard,
            drops: Mutex::new((0, Instant::now() - Duration::from_secs(5))),
        }),
        ChannelReceiver {
            worker: diagnostics::next_send(),
            messages: message_rx,
            events: event_rx,
            dashboard: dashboard_rx,
        },
    )
}

pub(super) fn outboxes(http: Arc<Http>) -> impl FnMut(ChannelId) -> Arc<DiscordOutbox> {
    let mut channels = HashMap::new();
    move |id| {
        channels.entry(id).or_insert_with(|| {
            let (sender, receiver) = channel();
            sdebug!("Discord worker configured: worker={} channel={}", receiver.worker, id);
            let http = http.clone();
            tokio::spawn(run(receiver, move |delivery| {
                let http = http.clone();
                async move { deliver(&http, id, delivery).await }
            }));
            sender
        }).clone()
    }
}

impl DiscordOutbox {
    /// Full queues drop new publications; never wait for HTTP or queue capacity.
    pub fn send(&self, message: CreateMessage) {
        if self.messages.try_send(Queued::new(message)).is_err() {
            self.dropped("messages");
        }
    }

    pub fn log(&self, event: &GameEvent) {
        match self.events.try_reserve() {
            Ok(permit) => permit.send(Queued::new(event.clone())),
            Err(_) => self.dropped("events"),
        }
    }

    pub fn dashboard(&self, embed: CreateEmbed) {
        self.dashboard.send_replace(Some(embed));
    }

    fn dropped(&self, kind: &str) {
        let mut drops = self.drops.lock().unwrap();
        drops.0 = drops.0.saturating_add(1);
        if drops.1.elapsed() >= Duration::from_secs(5) {
            swarn!(
                "Discord outbound queue dropped {} publications (latest: {}): full or closed",
                drops.0,
                kind
            );
            *drops = (0, Instant::now());
        }
    }
}

async fn deliver(http: &Http, id: ChannelId, delivery: Delivery) -> Result<MessageId, ()> {
    let started = Instant::now();
    let send = diagnostics::next_send();
    let kind = match &delivery {
        Delivery::Message(_) => "message",
        Delivery::Dashboard(None, _) => "dashboard_create",
        Delivery::Dashboard(Some(_), _) => "dashboard_edit",
    };
    let route = match &delivery {
        Delivery::Dashboard(Some(message), _) => Route::ChannelMessage {
            channel_id: id,
            message_id: *message,
        },
        _ => Route::ChannelMessages { channel_id: id },
    };
    sdebug!(
        "Discord send starting: send={} channel={} kind={}",
        send,
        id,
        kind
    );
    diagnostics::log_bucket(http, route, send, "before_request");
    let request = async {
        match delivery {
            Delivery::Message(message) => id.send_message(http, message).await,
            Delivery::Dashboard(Some(message), embed) => {
                id.edit_message(http, message, EditMessage::new().embed(embed))
                    .await
            }
            Delivery::Dashboard(None, embed) => {
                id.send_message(http, CreateMessage::new().embed(embed))
                    .await
            }
        }
    };
    tokio::pin!(request);
    let result = diagnostics::trace(send, async {
        tokio::select! {
            result = &mut request => result,
            _ = tokio::time::sleep(SLOW_SEND) => {
                swarn!("Discord {} to channel {} still pending after {}s: send={} (not proof of rate limiting)", kind, id, SLOW_SEND.as_secs(), send);
                diagnostics::log_bucket(http, route, send, "pending");
                request.await
            }
        }
    }).await;
    diagnostics::log_bucket(http, route, send, "after_request");
    sdebug!(
        "Discord {} to channel {} completed in {:?}: send={}",
        kind,
        id,
        started.elapsed(),
        send
    );
    match result {
        Ok(message) => Ok(message.id),
        Err(error) => {
            diagnostics::log_error(send, &error);
            swarn!(
                "Discord {} to channel {} failed: send={} {}",
                kind,
                id,
                send,
                error
            );
            Err(())
        }
    }
}

async fn run<F, Fut>(mut rx: ChannelReceiver, mut send: F)
where
    F: FnMut(Delivery) -> Fut,
    Fut: Future<Output = Result<MessageId, ()>> + Send + 'static,
{
    let mut requests = JoinSet::new();
    let mut dashboard_busy = false;
    let mut batch = Batch::default();
    let mut deadline = Instant::now() + FLUSH_INTERVAL;
    let mut dashboard_id = None;
    let mut next_dashboard = Instant::now();
    let mut dashboard_pending = false;
    let mut dashboard_open = true;
    let mut message_burst = 0;
    let worker = rx.worker;
    let mut first_event = None;
    sdebug!("Discord worker started: worker={}", worker);
    loop {
        if rx.messages.is_closed()
            && rx.messages.is_empty()
            && rx.events.is_closed()
            && rx.events.is_empty()
            && !dashboard_open
            && !dashboard_pending
        {
            if !batch.is_empty() {
                send_batch(
                    &mut send,
                    &mut requests,
                    &mut batch,
                    worker,
                    "shutdown",
                    first_event,
                    (rx.events.len(), rx.messages.len()),
                );
            }
            // Only shutdown drains requests; normal collection never awaits HTTP.
            while let Some(result) = requests.join_next().await {
                if let Err(error) = result {
                    swarn!("Discord request task failed during shutdown: {}", error);
                }
            }
            sdebug!("Discord worker stopped: worker={}", worker);
            return;
        }
        tokio::select! {
            biased;
            Some(result) = requests.join_next(), if !requests.is_empty() => {
                match result {
                    Ok((true, result)) => {
                        dashboard_busy = false;
                        if let Ok(id) = result { dashboard_id = Some(id); }
                    }
                    Ok((false, _)) => {}
                    Err(error) => {
                        swarn!("Discord request task failed: worker={} {}; dashboard state may be unavailable", worker, error);
                    }
                }
            }
            _ = tokio::time::sleep_until(deadline), if !batch.is_empty() => {
                send_batch(&mut send, &mut requests, &mut batch, worker, "inactivity", first_event, (rx.events.len(), rx.messages.len()));
                message_burst = 0;
            }
            changed = rx.dashboard.changed(), if dashboard_open => {
                sdebug!("Discord dashboard state received: worker={} coalesced={} closed={}", worker, dashboard_pending, changed.is_err());
                dashboard_open = changed.is_ok();
                if dashboard_open { dashboard_pending = true; }
            }
            _ = tokio::time::sleep_until(next_dashboard), if dashboard_pending && !dashboard_busy => {
                let embed = rx.dashboard.borrow_and_update().clone();
                dashboard_pending = false;
                if let Some(embed) = embed {
                    dashboard_busy = dispatch(&mut send, &mut requests, Delivery::Dashboard(dashboard_id, embed), worker);
                    if !dashboard_busy {
                        dashboard_pending = true;
                    }
                }
                next_dashboard = Instant::now() + DASHBOARD_INTERVAL;
            }
            Some(message) = rx.messages.recv(), if message_burst < MESSAGE_BURST || rx.events.is_empty() => {
                sdebug!("Discord interactive dequeue: worker={} queue_age={:?} interactive_pending={} events_pending={}", worker, message.published.elapsed(), rx.messages.len(), rx.events.len());
                dispatch(&mut send, &mut requests, Delivery::Message(message.value), worker);
                message_burst += 1;
            }
            Some(event) = rx.events.recv() => {
                message_burst = 0;
                let entry = EventLogSubscriber::build_embed(&event.value);
                deadline = Instant::now() + FLUSH_INTERVAL;
                if !batch.fits(&entry) {
                    send_batch(&mut send, &mut requests, &mut batch, worker, "character_limit", first_event, (rx.events.len(), rx.messages.len()));
                }
                if batch.is_empty() {
                    first_event = Some(event.published);
                    sdebug!("Discord batch opened: worker={} first_event_queue_age={:?} events_pending={} flush_in={:?}", worker, event.published.elapsed(), rx.events.len(), deadline.saturating_duration_since(Instant::now()));
                }
                batch.push(entry);
                if batch.is_full() {
                    let reason = if batch.characters() >= MAX_CHARACTERS { "character_limit" } else { "embed_limit" };
                    send_batch(&mut send, &mut requests, &mut batch, worker, reason, first_event, (rx.events.len(), rx.messages.len()));
                }
            }
        }
    }
}

fn send_batch<F, Fut>(
    send: &mut F,
    requests: &mut JoinSet<(bool, Result<MessageId, ()>)>,
    batch: &mut Batch,
    worker: u64,
    reason: &str,
    first: Option<Instant>,
    queued: (usize, usize),
) where
    F: FnMut(Delivery) -> Fut,
    Fut: Future<Output = Result<MessageId, ()>> + Send + 'static,
{
    sdebug!("Discord batch flush: worker={} reason={} embeds={} utf16_units={} oldest_event_age={:?} events_pending={} interactive_pending={}", worker, reason, batch.len(), batch.characters(), first.map(|time| time.elapsed()), queued.0, queued.1);
    dispatch(
        send,
        requests,
        Delivery::Message(CreateMessage::new().embeds(batch.take())),
        worker,
    );
}

fn dispatch<F, Fut>(
    send: &mut F,
    requests: &mut JoinSet<(bool, Result<MessageId, ()>)>,
    delivery: Delivery,
    worker: u64,
) -> bool
where
    F: FnMut(Delivery) -> Fut,
    Fut: Future<Output = Result<MessageId, ()>> + Send + 'static,
{
    if requests.len() >= MAX_OUTSTANDING {
        swarn!(
            "Discord dispatch dropped: worker={} outstanding request limit={}",
            worker,
            MAX_OUTSTANDING
        );
        return false;
    }
    let dashboard = matches!(&delivery, Delivery::Dashboard(..));
    let request = send(delivery);
    requests.spawn(async move {
        let result = std::panic::AssertUnwindSafe(request).catch_unwind().await;
        let result = result.unwrap_or_else(|_| {
            swarn!(
                "Discord request task panicked: worker={} dashboard={}",
                worker,
                dashboard
            );
            Err(())
        });
        (dashboard, result)
    });
    sdebug!(
        "Discord request dispatched: worker={} outstanding={}",
        worker,
        requests.len()
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use unchained_sdk::Chivalry2::TBL::EChatType::EChatType;

    #[tokio::test]
    async fn denied_map_query_replies_only_in_the_originating_channel() {
        use crate::unchained::events::broadcast_message::discord::DiscordChat;
        use crate::unchained::events::bus::{EventPublisher, Subscriber};
        use crate::unchained::events::models::{ActorIdentity, CommandSource};
        use crate::unchained::modules::{command::CommandSubscriber, mod_list_maps::ListModMapsCommand};
        use crate::unchained::test_utils::{mock_actor, mock_command_request};

        let (publisher, mut events) = EventPublisher::channel();
        let (broadcast, mut public) = EventPublisher::channel();
        let (general, mut general_rx) = channel();
        let (admin, mut admin_rx) = channel();
        let mut commands = CommandSubscriber::new(&broadcast, &publisher);
        commands.set_discord_channels([(1, DiscordChat(general)), (2, DiscordChat(admin))].into());
        commands.register(ListModMapsCommand);
        let mut req = mock_command_request(mock_actor("Member"), "listmodmaps", vec![]);
        req.source = CommandSource::Discord;
        req.actor.identity = ActorIdentity::DiscordUser { user_id: 3, channel_id: 2, roles: vec![] };
        commands.on_event(&GameEvent::CommandRequestEvent(req)).await;
        let rejection = events.try_recv().unwrap();
        assert!(matches!(rejection, GameEvent::CommandRejectedEvent(_)));
        commands.on_event(&rejection).await;
        let reply = serde_json::to_value(admin_rx.messages.try_recv().unwrap().value).unwrap();
        assert!(reply.to_string().contains("Discord access requires the admin role"));
        assert!(general_rx.messages.try_recv().is_err());
        assert!(public.try_recv().is_err());
        assert!(events.try_recv().is_err());
    }

    fn event(name: impl Into<String>) -> GameEvent {
        GameEvent::JoinEvent(name.into())
    }

    fn start() -> (
        Arc<DiscordOutbox>,
        mpsc::UnboundedReceiver<serde_json::Value>,
        tokio::task::JoinHandle<()>,
    ) {
        let (sender, receiver) = channel();
        let (output, received) = mpsc::unbounded_channel();
        let task = tokio::spawn(run(receiver, move |delivery| {
            let value = match delivery {
                Delivery::Message(message) => serde_json::to_value(message).unwrap(),
                Delivery::Dashboard(id, embed) => serde_json::json!({"dashboard": embed, "id": id}),
            };
            output.send(value).unwrap();
            std::future::ready(Ok(MessageId::new(99)))
        }));
        (sender, received, task)
    }

    #[tokio::test]
    async fn batches_in_fifo_order_and_flushes_tail_on_close() {
        let (sender, mut received, task) = start();
        for i in 0..23 {
            sender
                .events
                .try_send(Queued::new(event(format!("event-{i}:"))))
                .unwrap();
        }
        drop(sender);
        task.await.unwrap();
        let mut descriptions = Vec::new();
        for expected in [10, 10, 3] {
            let value = received.recv().await.unwrap();
            let embeds = value["embeds"].as_array().unwrap();
            assert_eq!(embeds.len(), expected);
            descriptions.extend(
                embeds
                    .iter()
                    .map(|e| e["description"].as_str().unwrap().to_owned()),
            );
        }
        for (i, description) in descriptions.iter().enumerate() {
            assert!(description.contains(&format!("event-{i}:")));
        }
        assert!(received.recv().await.is_none());
    }

    #[tokio::test]
    async fn batches_respect_aggregate_character_limit() {
        let (sender, mut received, task) = start();
        for _ in 0..3 {
            sender
                .events
                .try_send(Queued::new(event("🩸".repeat(1700))))
                .unwrap();
        }
        drop(sender);
        task.await.unwrap();
        for _ in 0..3 {
            let value = received.recv().await.unwrap();
            let embeds = value["embeds"].as_array().unwrap();
            assert_eq!(embeds.len(), 1);
            let e = &embeds[0];
            let units: usize = [
                e["title"].as_str().unwrap(),
                e["description"].as_str().unwrap(),
                e["footer"]["text"].as_str().unwrap(),
            ]
            .iter()
            .map(|s| s.encode_utf16().count())
            .sum();
            assert!(units <= 6000);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn exact_character_limit_flushes_immediately_with_formatted_chat_events() {
        use crate::unchained::events::models::{ChatSource, GameChatMessage};

        let mut chat = GameChatMessage {
            chat_source: ChatSource::Discord,
            sender: "Player".into(),
            message: String::new(),
        };
        let overhead =
            EventLogSubscriber::build_embed(&GameEvent::GameChatMessageEvent(chat.clone()))
                .characters;
        chat.message = "🩸".repeat((2000 - overhead) / 2);
        if (2000 - overhead) % 2 != 0 {
            chat.message.push('a');
        }
        let event = GameEvent::GameChatMessageEvent(chat);
        assert_eq!(EventLogSubscriber::build_embed(&event).characters, 2000);

        let (sender, mut received, task) = start();
        let started = Instant::now();
        for _ in 0..2 {
            sender.events.try_send(Queued::new(event.clone())).unwrap();
        }
        tokio::task::yield_now().await;
        assert!(received.try_recv().is_err());
        sender.events.try_send(Queued::new(event)).unwrap();
        tokio::task::yield_now().await;
        let value = received
            .try_recv()
            .expect("6000 UTF-16 units must flush without waiting");
        assert_eq!(Instant::now(), started, "no inactivity time has elapsed");
        let embeds = value["embeds"].as_array().unwrap();
        assert_eq!(embeds.len(), 3);
        for embed in embeds {
            let units: usize = [
                embed["title"].as_str().unwrap(),
                embed["description"].as_str().unwrap(),
                embed["footer"]["text"].as_str().unwrap(),
            ]
            .iter()
            .map(|text| text.encode_utf16().count())
            .sum();
            assert_eq!(units, 2000);
        }
        drop(sender);
        task.await.unwrap();
        assert!(received.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn partial_batch_flushes_one_second_after_last_arrival() {
        let (sender, mut received, task) = start();
        sender.events.try_send(Queued::new(event("first"))).unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(900)).await;
        sender
            .events
            .try_send(Queued::new(event("second")))
            .unwrap();
        tokio::task::yield_now().await;
        assert!(received.try_recv().is_err());
        tokio::time::advance(Duration::from_millis(100)).await;
        tokio::task::yield_now().await;
        assert!(
            received.try_recv().is_err(),
            "new arrival must reset the inactivity deadline"
        );
        tokio::time::advance(Duration::from_millis(899)).await;
        tokio::task::yield_now().await;
        assert!(received.try_recv().is_err());
        tokio::time::advance(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            received.try_recv().unwrap()["embeds"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        drop(sender);
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn ten_events_flush_immediately_and_next_batch_gets_its_own_idle_timer() {
        let (sender, mut received, task) = start();
        for i in 0..9 {
            sender
                .events
                .try_send(Queued::new(event(format!("{i}:"))))
                .unwrap();
        }
        tokio::task::yield_now().await;
        assert!(received.try_recv().is_err());
        tokio::time::advance(Duration::from_millis(900)).await;
        sender.events.try_send(Queued::new(event("tenth"))).unwrap();
        tokio::task::yield_now().await;
        assert_eq!(
            received.try_recv().unwrap()["embeds"]
                .as_array()
                .unwrap()
                .len(),
            10
        );
        // A long empty interval must not cause the next event to flush early.
        tokio::time::advance(Duration::from_secs(10)).await;
        sender.events.try_send(Queued::new(event("tail"))).unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(999)).await;
        tokio::task::yield_now().await;
        assert!(received.try_recv().is_err());
        tokio::time::advance(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            received.try_recv().unwrap()["embeds"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        // A later partial batch also waits a full second after its arrival.
        tokio::time::advance(Duration::from_secs(1)).await;
        sender
            .events
            .try_send(Queued::new(event("next tail")))
            .unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(999)).await;
        tokio::task::yield_now().await;
        assert!(received.try_recv().is_err());
        tokio::time::advance(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            received.try_recv().unwrap()["embeds"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        drop(sender);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn blocked_send_bounds_logs_and_reserves_interactive_capacity() {
        let (outbox, receiver) = channel();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let worker_gate = gate.clone();
        let (output, mut received) = mpsc::unbounded_channel();
        let task = tokio::spawn(run(receiver, move |delivery| {
            let gate = worker_gate.clone();
            let kind = match delivery {
                Delivery::Message(m) => serde_json::to_value(m).unwrap(),
                Delivery::Dashboard(..) => serde_json::json!("dashboard"),
            };
            output.send(kind).unwrap();
            async move {
                gate.acquire().await.unwrap().forget();
                Ok(MessageId::new(99))
            }
        }));
        outbox.send(CreateMessage::new().content("blocking"));
        assert_eq!(received.recv().await.unwrap()["content"], "blocking");
        tokio::time::timeout(Duration::from_secs(1), async {
            for _ in 0..EVENT_CAPACITY + 5 {
                outbox.log(&event("queued"));
            }
            for _ in 0..MESSAGE_CAPACITY + 5 {
                outbox.send(CreateMessage::new().content("interactive"));
            }
            for i in 0..100 {
                outbox.dashboard(CreateEmbed::new().title(i.to_string()));
            }
        })
        .await
        .expect("publication must not wait for Discord");
        assert_eq!(outbox.events.capacity(), 0);
        assert_eq!(outbox.messages.capacity(), 0);
        // The first drop is reported immediately; the remaining nine aggregate.
        assert_eq!(outbox.drops.lock().unwrap().0, 9);
        // Requests dispatch while the first HTTP future is still blocked.
        for _ in 0..32 {
            tokio::task::yield_now().await;
        }
        let mut dispatched = 1;
        while received.try_recv().is_ok() {
            dispatched += 1;
        }
        assert_eq!(dispatched, MAX_OUTSTANDING);
        assert_eq!(outbox.events.capacity(), EVENT_CAPACITY);
        assert_eq!(outbox.messages.capacity(), MESSAGE_CAPACITY);
        gate.add_permits(EVENT_CAPACITY + MESSAGE_CAPACITY + 5);
        drop(outbox);
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn dashboard_coalesces_pending_state_and_reuses_message_id() {
        let (sender, mut received, task) = start();
        sender
            .dashboard
            .send_replace(Some(CreateEmbed::new().title("old")));
        sender
            .dashboard
            .send_replace(Some(CreateEmbed::new().title("latest")));
        assert_eq!(
            received.recv().await.unwrap()["dashboard"]["title"],
            "latest"
        );
        sender
            .dashboard
            .send_replace(Some(CreateEmbed::new().title("next")));
        tokio::task::yield_now().await;
        assert!(received.try_recv().is_err());
        tokio::time::advance(DASHBOARD_INTERVAL).await;
        tokio::task::yield_now().await;
        let next = received.try_recv().unwrap();
        assert_eq!(next["dashboard"]["title"], "next");
        assert_eq!(next["id"], "99");
        drop(sender);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn failures_do_not_stop_later_publications_and_empty_shutdown_sends_nothing() {
        let (sender, mut received, task) = start();
        drop(sender);
        task.await.unwrap();
        assert!(received.recv().await.is_none());
        let (sender, receiver) = channel();
        let (output, mut received) = mpsc::unbounded_channel();
        let task = tokio::spawn(run(receiver, move |_| {
            output.send(()).unwrap();
            std::future::ready(Err(()))
        }));
        sender
            .messages
            .try_send(Queued::new(CreateMessage::new().content("first")))
            .unwrap();
        sender
            .messages
            .try_send(Queued::new(CreateMessage::new().content("second")))
            .unwrap();
        drop(sender);
        task.await.unwrap();
        assert_eq!(received.recv().await, Some(()));
        assert_eq!(received.recv().await, Some(()));
        assert_eq!(received.recv().await, None);
    }

    #[tokio::test(start_paused = true)]
    async fn pending_dashboard_does_not_block_messages_or_create_duplicates() {
        let (sender, receiver) = channel();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let request_gate = gate.clone();
        let (output, mut received) = mpsc::unbounded_channel();
        let task = tokio::spawn(run(receiver, move |delivery| {
            let dashboard = matches!(&delivery, Delivery::Dashboard(..));
            let value = match delivery {
                Delivery::Message(message) => serde_json::to_value(message).unwrap(),
                Delivery::Dashboard(id, embed) => serde_json::json!({"id": id, "dashboard": embed}),
            };
            output.send(value).unwrap();
            let gate = request_gate.clone();
            async move {
                if dashboard {
                    gate.acquire().await.unwrap().forget();
                }
                Ok(MessageId::new(99))
            }
        }));
        sender
            .dashboard
            .send_replace(Some(CreateEmbed::new().title("first")));
        assert!(received.recv().await.unwrap()["id"].is_null());
        sender
            .dashboard
            .send_replace(Some(CreateEmbed::new().title("latest")));
        sender
            .messages
            .try_send(Queued::new(CreateMessage::new().content("independent")))
            .unwrap();
        assert_eq!(received.recv().await.unwrap()["content"], "independent");
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::task::yield_now().await;
        assert!(
            received.try_recv().is_err(),
            "must not duplicate a pending dashboard create"
        );
        gate.add_permits(2);
        let update = received.recv().await.unwrap();
        assert_eq!(update["id"], "99");
        assert_eq!(update["dashboard"]["title"], "latest");
        drop(sender);
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_request_does_not_block_same_channel_batches_or_partial_timer() {
        let (slow, slow_rx) = channel();
        let (fast, mut fast_output, fast_task) = start();
        let (output, mut received) = mpsc::unbounded_channel();
        let mut first = true;
        let slow_task = tokio::spawn(run(slow_rx, move |delivery| {
            let delay = std::mem::replace(&mut first, false);
            let output = output.clone();
            async move {
                if delay {
                    tokio::time::sleep(Duration::from_secs(300)).await;
                }
                if let Delivery::Message(message) = delivery {
                    output.send(serde_json::to_value(message).unwrap()).unwrap();
                }
                Ok(MessageId::new(99))
            }
        }));
        for i in 0..20 {
            slow.events
                .try_send(Queued::new(event(format!("{i}:"))))
                .unwrap();
        }
        tokio::task::yield_now().await;
        fast.messages
            .try_send(Queued::new(CreateMessage::new().content("unaffected")))
            .unwrap();
        assert_eq!(fast_output.recv().await.unwrap()["content"], "unaffected");
        // The second full batch completes before the first request returns.
        assert_eq!(
            received.try_recv().unwrap()["embeds"]
                .as_array()
                .unwrap()
                .len(),
            10
        );
        slow.messages
            .try_send(Queued::new(CreateMessage::new().content("same channel")))
            .unwrap();
        assert_eq!(received.recv().await.unwrap()["content"], "same channel");
        slow.events.try_send(Queued::new(event("partial"))).unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(FLUSH_INTERVAL).await;
        tokio::task::yield_now().await;
        assert_eq!(
            received.try_recv().unwrap()["embeds"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        tokio::time::advance(Duration::from_secs(300)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            received.try_recv().unwrap()["embeds"]
                .as_array()
                .unwrap()
                .len(),
            10
        );
        drop(slow);
        drop(fast);
        slow_task.await.unwrap();
        fast_task.await.unwrap();
    }

    #[cfg(feature = "server_registration")]
    #[tokio::test]
    async fn dashboard_keeps_server_details_across_live_map_and_player_updates() {
        use crate::unchained::events::bus::Subscriber;
        use crate::unchained::features::server_browser::server_metadata::ServerStatus;
        use crate::unchained::modules::discord::dashboard::DashboardSubscriber;

        let (outbox, _) = channel();
        let mut dashboard = DashboardSubscriber::new(outbox.clone());
        dashboard.on_event(&GameEvent::ServerStatusEvent(ServerStatus {
            name: "Test server".into(), description: "Public".into(), password_protected: false,
            current_map: "First".into(), player_count: 2, max_players: 16,
            all_mods: vec![], active_mods: vec![],
        })).await;
        dashboard.on_tick().await;
        dashboard.on_event(&GameEvent::MapChangeEvent("Second".into())).await;
        dashboard.on_event(&event("Player")).await;
        dashboard.on_tick().await;
        let embed = serde_json::to_value(outbox.dashboard.borrow().as_ref().unwrap()).unwrap();
        assert_eq!(embed["title"], "🛡️ Test server");
        assert_eq!(embed["description"], "Public");
        let fields = embed["fields"].as_array().unwrap();
        assert_eq!(fields.len(), 3);
        for (name, value) in [("Map", "Second"), ("Players", "3/16"), ("Active Mods", "None")] {
            assert!(fields.iter().any(|field| field["name"] == name && field["value"] == value));
        }
    }

    #[tokio::test]
    async fn discord_callbacks_never_wait_for_a_blocked_transport() {
        use crate::unchained::events::broadcast::BroadcastMessage;
        use crate::unchained::events::broadcast_message::discord::DiscordChat;
        use crate::unchained::events::bus::{EventPublisher, Subscriber};
        use crate::unchained::events::models::{
            AdminAlert, ChatSource, CommandSource, GameChatMessage,
        };
        use crate::unchained::modules::command::CommandSubscriber;
        use crate::unchained::modules::discord::{
            admin_alert::AdminAlertModule, dashboard::DashboardSubscriber,
        };

        let (outbox, receiver) = channel();
        let (started, mut sending) = mpsc::unbounded_channel();
        let task = tokio::spawn(run(receiver, move |_| {
            started.send(()).unwrap();
            std::future::pending::<Result<MessageId, ()>>()
        }));
        outbox.send(CreateMessage::new().content("blocking"));
        sending.recv().await.unwrap();
        let (publisher, _) = EventPublisher::channel();
        let (broadcast, mut general_messages) = EventPublisher::channel();
        let mut relay = DiscordChat(outbox.clone());
        let mut alerts = AdminAlertModule { outbox: outbox.clone(), mention: None, events: publisher.clone() };
        let mut dashboard = DashboardSubscriber::new(outbox.clone());
        let mut logs = EventLogSubscriber(outbox.clone());
        let mut commands = CommandSubscriber::new(&broadcast, &publisher);
        commands.set_discord_channels([(2, relay.clone())].into());
        commands.register(crate::unchained::modules::say::SayCommand::new(&broadcast));
        let mut help = crate::unchained::test_utils::mock_command_request(
            crate::unchained::test_utils::mock_actor("Admin"),
            "help",
            vec![],
        );
        help.source = CommandSource::Discord;
        help.actor.identity = crate::unchained::events::models::ActorIdentity::DiscordUser {
            user_id: 1, channel_id: 2, roles: vec![],
        };
        tokio::time::timeout(Duration::from_secs(1), async {
            relay.on_event(&GameEvent::GameChatMessageEvent(GameChatMessage {
                chat_source: ChatSource::Discord,
                sender: "Member".into(),
                message: "Do not echo".into(),
            })).await;
            assert_eq!(outbox.messages.capacity(), MESSAGE_CAPACITY);
            relay
                .on_event(&GameEvent::GameChatMessageEvent(GameChatMessage {
                    chat_source: ChatSource::Player {
                        channel: unchained_sdk::Chivalry2::TBL::EChatType::EChatType::AllSay, faction: None,
                    },
                    sender: "Player".into(),
                    message: "chat".into(),
                }))
                .await;
            alerts
                .on_event(&GameEvent::AdminAlertEvent(AdminAlert {
                    reporter: "Player".into(),
                    reason: "help".into(),
                }))
                .await;
            dashboard.on_event(&event("Player")).await;
            dashboard.on_tick().await;
            logs.on_event(&event("Player")).await;
            relay.on_event(&BroadcastMessage::new().content("broadcast")).await;
            commands
                .on_event(&GameEvent::CommandRequestEvent(help))
                .await;
        })
        .await
        .expect("Discord callbacks must not await network I/O");
        assert!(general_messages.try_recv().is_err(), "Discord help leaked to general broadcasts");
        // All publication paths reached their queues while the first send stayed blocked.
        assert_eq!(
            outbox.messages.capacity(),
            MESSAGE_CAPACITY - 4
        );
        assert_eq!(outbox.events.capacity(), EVENT_CAPACITY - 1);
        assert!(outbox.dashboard.borrow().is_some());
        task.abort();
        let _ = task.await;
    }

    #[test_case::test_case(EChatType::AllSay, false; "player_all_say_command")]
    #[test_case::test_case(EChatType::TeamSay, false; "player_team_say")]
    #[test_case::test_case(EChatType::Whisper, false; "player_whisper")]
    #[test_case::test_case(EChatType::Admin, false; "player_admin")]
    #[test_case::test_case(EChatType::Objective, false; "player_objective")]
    #[test_case::test_case(EChatType::System, false; "player_system")]
    #[test_case::test_case(EChatType::ServerSay, false; "player_server_say")]
    #[test_case::test_case(EChatType::Debug, false; "player_debug")]
    #[test_case::test_case(EChatType::CrosshairMsg, false; "player_crosshair_msg")]
    #[test_case::test_case(EChatType::Backend, false; "player_backend")]
    #[test_case::test_case(EChatType::Party, false; "player_party")]
    #[test_case::test_case(EChatType::Spectator, false; "player_spectator")]
    #[test_case::test_case(EChatType::ClosedCaption, false; "player_closed_caption")]
    #[test_case::test_case(EChatType::ClosedCaptionMason, false; "player_closed_caption_mason")]
    #[test_case::test_case(EChatType::ClosedCaptionAgatha, false; "player_closed_caption_agatha")]
    #[test_case::test_case(EChatType::AllSay, true; "system_all_say")]
    #[test_case::test_case(EChatType::TeamSay, true; "system_team_say")]
    #[test_case::test_case(EChatType::Whisper, true; "system_whisper")]
    #[test_case::test_case(EChatType::Admin, true; "system_admin")]
    #[test_case::test_case(EChatType::Objective, true; "system_objective")]
    #[test_case::test_case(EChatType::System, true; "system_system")]
    #[test_case::test_case(EChatType::ServerSay, true; "system_server_say")]
    #[test_case::test_case(EChatType::Debug, true; "system_debug")]
    #[test_case::test_case(EChatType::CrosshairMsg, true; "system_crosshair_msg")]
    #[test_case::test_case(EChatType::Backend, true; "system_backend")]
    #[test_case::test_case(EChatType::Party, true; "system_party")]
    #[test_case::test_case(EChatType::Spectator, true; "system_spectator")]
    #[test_case::test_case(EChatType::ClosedCaption, true; "system_closed_caption")]
    #[test_case::test_case(EChatType::ClosedCaptionMason, true; "system_closed_caption_mason")]
    #[test_case::test_case(EChatType::ClosedCaptionAgatha, true; "system_closed_caption_agatha")]
    #[tokio::test]
    async fn native_private_chat_never_reaches_discord_chat_or_event_log_queues(channel: EChatType, system: bool) {
        use crate::unchained::events::bus::Subscriber;
        use crate::unchained::events::models::{ChatSource, GameChatMessage};
        use crate::unchained::events::broadcast_message::discord::DiscordChat;
        let (outbox, _receiver) = super::channel();
        let mut relay = DiscordChat(outbox.clone());
        let mut logs = EventLogSubscriber(outbox.clone());
        let (chat_source, text) = if system {
            (ChatSource::System { channel }, "system text")
        } else {
            (ChatSource::Player { channel, faction: None }, if channel == EChatType::AllSay { "!help" } else { "hello" })
        };
        let chat = GameChatMessage {
            chat_source,
            sender: "Player".into(), message: text.into(),
        };
        let event = GameEvent::GameChatMessageEvent(chat);
        relay.on_event(&event).await;
        logs.on_event(&event).await;
        assert_eq!(outbox.messages.capacity(), MESSAGE_CAPACITY);
        assert_eq!(outbox.events.capacity(), EVENT_CAPACITY);
    }

    #[tokio::test]
    async fn only_admin_alerts_can_mention_the_configured_role() {
        use crate::unchained::events::broadcast::BroadcastMessage;
        use crate::unchained::events::broadcast_message::discord::DiscordChat;
        use crate::unchained::events::bus::{EventPublisher, Subscriber};
        use crate::unchained::events::models::AdminAlert;
        use crate::unchained::modules::discord::admin_alert::AdminAlertModule;
        use crate::unchained::features::discord::DiscordConfig;
        for mentions in [false, true] {
            let config = DiscordConfig {
                moderator_mention_role_id: Some(7),
                mention_on_admin: mentions,
                ..Default::default()
            };
            let (outbox, mut receiver) = channel();
            let mut chat = DiscordChat(outbox.clone());
            chat.on_event(&BroadcastMessage::new().content("<@&7>")).await;
            let public = serde_json::to_value(receiver.messages.try_recv().unwrap().value).unwrap();
            assert_eq!(public["allowed_mentions"]["parse"], serde_json::json!([]));
            assert_eq!(public["allowed_mentions"]["roles"], serde_json::json!([]));

            let (events, _) = EventPublisher::channel();
            let mut alerts = AdminAlertModule { outbox, mention: config.admin_mention(), events };
            alerts.on_event(&GameEvent::AdminAlertEvent(AdminAlert {
                reporter: "Player".into(), reason: "help".into(),
            })).await;
            let value = serde_json::to_value(receiver.messages.try_recv().unwrap().value).unwrap();
            assert_eq!(value["content"].as_str().unwrap_or_default().contains("<@&7>"), mentions);
            assert_eq!(
                value["allowed_mentions"]["roles"].as_array().map_or(0, Vec::len),
                usize::from(mentions)
            );
        }
    }
}
