//! Cross-thread event dispatcher for the native GUI.
//!
//! v0.16 FIX: the egui `Context` is shared through an `Arc<OnceLock>`. In v0.15 each clone
//! stored its own `Option<Context>`; the clones handed to the control thread, the tray and
//! the hotkey handler were made BEFORE `set_context()`, so they never woke the UI: events
//! (engine state, devices, voice-test done, tray clicks) waited until the mouse moved.

use std::sync::mpsc::{SendError, Sender};
use std::sync::{Arc, OnceLock};

use crate::UserEvent;

#[derive(Clone)]
pub struct AppEventSender {
    tx: Sender<UserEvent>,
    ctx: Arc<OnceLock<egui::Context>>,
}

impl AppEventSender {
    pub fn new(tx: Sender<UserEvent>) -> Self {
        Self {
            tx,
            ctx: Arc::new(OnceLock::new()),
        }
    }

    /// Call once from the eframe creation closure; affects ALL existing clones.
    pub fn set_context(&self, ctx: egui::Context) {
        let _ = self.ctx.set(ctx);
    }

    #[allow(clippy::result_large_err)]
    pub fn send_event(&self, event: UserEvent) -> Result<(), SendError<UserEvent>> {
        let res = self.tx.send(event);
        if let Some(ctx) = self.ctx.get() {
            ctx.request_repaint(); // also runs App::logic while hidden
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_made_before_set_context_share_it() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let a = AppEventSender::new(tx);
        let b = a.clone(); // e.g. handed to the control thread first
        a.set_context(egui::Context::default());
        assert!(b.ctx.get().is_some());
    }
}
