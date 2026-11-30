//! Connection to `sabled`: one multiplexed client used for both calls and events.

use std::sync::Arc;
use std::time::Duration;

use iced::futures::{SinkExt, Stream};
use sable_ipc::client::Client;
use sable_ipc::{Event, LogFilter, Subscription};

#[derive(Debug, Clone)]
pub enum Link {
    Connected(Arc<Client>),
    Event(Box<Event>),
    Disconnected(String),
}

async fn session() -> Result<(Arc<Client>, tokio::sync::mpsc::UnboundedReceiver<Event>), String> {
    let client = Arc::new(
        Client::connect_or_spawn()
            .await
            .map_err(|e| e.to_string())?,
    );
    let sub = Subscription {
        logs: LogFilter::All,
    };
    let events = client.subscribe(sub).await.map_err(|e| e.to_string())?;
    Ok((client, events))
}

/// Connects (starting `sabled` if needed), forwards events, and reconnects after failures.
pub fn connect() -> impl Stream<Item = Link> {
    iced::stream::channel(256, async move |mut output| {
        loop {
            let reason = match session().await {
                Ok((client, mut events)) => {
                    let _ = output.send(Link::Connected(client)).await;
                    while let Some(event) = events.recv().await {
                        if output.send(Link::Event(Box::new(event))).await.is_err() {
                            return;
                        }
                    }
                    "sabled closed the connection".into()
                }
                Err(reason) => reason,
            };
            let _ = output.send(Link::Disconnected(reason)).await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}
