use std::time::Duration;

use marka_system::bounded;
use smol::stream::{Stream, StreamExt};
use zbus::fdo::PropertiesProxy;
use zbus::names::InterfaceName;
use zbus::{Connection, MatchRule, MessageStream};

use crate::{Item, ItemId};

pub const CALL_TIMEOUT: Duration = Duration::from_secs(2);

const INTERFACE: &str = "org.kde.StatusNotifierItem";

#[zbus::proxy(interface = "org.kde.StatusNotifierItem", assume_defaults = false)]
pub(crate) trait StatusNotifierItem {
    fn activate(&self, x: i32, y: i32) -> zbus::Result<()>;
    fn secondary_activate(&self, x: i32, y: i32) -> zbus::Result<()>;
    fn context_menu(&self, x: i32, y: i32) -> zbus::Result<()>;
    fn scroll(&self, delta: i32, orientation: &str) -> zbus::Result<()>;
}

pub(crate) async fn fetch(conn: &Connection, id: &ItemId, limit: Duration) -> Result<Item, String> {
    let props = bounded(limit, async {
        let proxy = PropertiesProxy::builder(conn)
            .destination(id.bus.as_str())?
            .path(id.path.as_str())?
            .build()
            .await?;
        let all = proxy
            .get_all(InterfaceName::from_static_str_unchecked(INTERFACE))
            .await?;
        Ok::<_, zbus::Error>(all)
    })
    .await?;
    Ok(Item::from_props(id.clone(), &props))
}

pub(crate) async fn changes(conn: &Connection, id: &ItemId) -> zbus::Result<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(id.bus.as_str())?
        .path(id.path.as_str())?
        .interface(INTERFACE)?
        .build();
    MessageStream::for_match_rule(rule, conn, None).await
}

/// Waits for one message, then swallows what is already queued: one change arrives as several
/// `New*` signals. `false` when the stream ended.
pub(crate) async fn next_burst(s: &mut (impl Stream + Unpin)) -> bool {
    if s.next().await.is_none() {
        return false;
    }
    while let Some(Some(_)) = smol::future::poll_once(s.next()).await {}
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_burst_drains() {
        smol::block_on(async {
            let (tx, rx) = smol::channel::unbounded();
            let queue = rx.clone();
            let mut rx = Box::pin(rx);
            for n in 0..3 {
                tx.send(n).await.unwrap();
            }
            assert!(next_burst(&mut rx).await);
            assert!(queue.is_empty());
            drop(tx);
            assert!(!next_burst(&mut rx).await);
        });
    }
}
