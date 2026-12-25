//! The open connections, one for each server, started when first needed.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use crate::link::{Link, LinkError, Reach};

type Slot = Arc<tokio::sync::Mutex<Option<(Reach, Arc<Link>)>>>;

#[derive(Default)]
pub struct Links {
    open: Mutex<HashMap<String, Slot>>,
}

impl Links {
    fn slot(&self, id: &str) -> Slot {
        Arc::clone(self.open.lock().unwrap().entry(id.into()).or_default())
    }

    /// The server's link: the open one if it still works and is reached the same way, else a new one.
    async fn link(&self, id: &str, reach: &Reach) -> Result<Arc<Link>, LinkError> {
        let slot = self.slot(id);
        let mut held = slot.lock().await;
        if let Some((was, link)) = held.as_ref()
            && was == reach
            && !link.is_gone()
        {
            return Ok(Arc::clone(link));
        }
        *held = None;
        let fresh = Arc::new(Link::open(reach).await?);
        *held = Some((reach.clone(), Arc::clone(&fresh)));
        Ok(fresh)
    }

    /// Asks the server. A connection that broke is started again once, but a request that may
    /// have arrived is only repeated when `repeatable`: sending it twice could do the work twice.
    pub async fn ask(&self, id: &str, reach: &Reach, method: &str, params: Value, limit: Duration, repeatable: bool) -> Result<Value, LinkError> {
        let link = self.link(id, reach).await?;
        match link.ask(method, params.clone(), limit).await {
            Err(LinkError::Gone { sent, .. }) if !sent || repeatable => {
                self.forget(id, &link).await;
                self.link(id, reach).await?.ask(method, params, limit).await
            }
            Err(LinkError::Gone { why, .. }) => {
                self.forget(id, &link).await;
                Err(LinkError::Gone { why: format!("{why}. It may or may not have done this: check before trying again"), sent: true })
            }
            other => other,
        }
    }

    /// Drops this link, unless another request already replaced it.
    async fn forget(&self, id: &str, link: &Arc<Link>) {
        let slot = self.slot(id);
        let mut held = slot.lock().await;
        if held.as_ref().is_some_and(|(_, now)| Arc::ptr_eq(now, link)) {
            *held = None;
        }
    }

    /// Whether the server said its tools changed.
    pub async fn take_tools_changed(&self, id: &str) -> bool {
        let slot = self.open.lock().unwrap().get(id).cloned();
        let Some(slot) = slot else { return false };
        // A link that is being started right now has nothing to say yet.
        slot.try_lock().is_ok_and(|held| held.as_ref().is_some_and(|(_, l)| l.take_tools_changed()))
    }

    /// Ends one connection: its command stops.
    pub async fn close(&self, id: &str) {
        let slot = self.open.lock().unwrap().remove(id);
        if let Some(slot) = slot
            && let Some((_, link)) = slot.lock().await.take()
        {
            link.close().await;
        }
    }

    /// Ends them all, when Catbot stops.
    pub async fn close_all(&self) {
        let ids: Vec<String> = self.open.lock().unwrap().keys().cloned().collect();
        for id in ids {
            self.close(&id).await;
        }
    }
}
