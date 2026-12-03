//! Minimal Chrome DevTools Protocol client over one WebSocket.

use crate::runtime::util::{Error, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

/// Called for every CDP event: (method, params).
pub type EventHandler = Box<dyn Fn(&str, &Value) + Send + Sync>;

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>;

const CLOSED: &str = "WebSocket is not open: readyState 3 (CLOSED)";

pub struct Cdp {
    out: mpsc::UnboundedSender<Message>,
    pending: Pending,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    reader: JoinHandle<()>,
    events: broadcast::Sender<(String, Value)>,
    listeners: Listeners,
}

type Listeners = Arc<Mutex<Vec<mpsc::UnboundedSender<(String, Value)>>>>;

impl Cdp {
    pub async fn connect(url: &str, on_event: Option<EventHandler>) -> Result<Cdp> {
        let (ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|e| Error::from(format!("WebSocket connect to {url} failed: {e}")))?;
        let (mut sink, mut stream) = ws.split();
        let (out, mut rx) = mpsc::unbounded_channel::<Message>();
        let pending: Pending = Arc::default();
        let closed = Arc::new(AtomicBool::new(false));

        // The writer ends on its own once the Cdp is dropped (channel closed) or
        // after sending Close, so a closing session is shut down gracefully.
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                let close = matches!(msg, Message::Close(_));
                if sink.send(msg).await.is_err() || close {
                    break;
                }
            }
        });

        let events = broadcast::channel::<(String, Value)>(64).0;
        let listeners: Listeners = Arc::default();
        let (p, c, ev, ls) = (
            pending.clone(),
            closed.clone(),
            events.clone(),
            listeners.clone(),
        );
        let reader = tokio::spawn(async move {
            while let Some(msg) = stream.next().await {
                let Ok(msg) = msg else { break };
                let Message::Text(text) = msg else { continue };
                let Ok(v) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                if let Some(id) = v.get("id").and_then(Value::as_u64) {
                    let Some(tx) = p.lock().unwrap().remove(&id) else {
                        continue;
                    };
                    let res = match v.get("error") {
                        Some(err) => {
                            let mut message =
                                err["message"].as_str().unwrap_or("CDP error").to_string();
                            if let Some(data) = err.get("data") {
                                let data = data.as_str().map_or(data.to_string(), String::from);
                                message = format!("{message} ({data})");
                            }
                            Err(Error {
                                message,
                                code: err["code"].as_i64(),
                            })
                        }
                        None => Ok(v.get("result").cloned().unwrap_or(json!({}))),
                    };
                    let _ = tx.send(res);
                } else if let Some(method) = v.get("method").and_then(Value::as_str) {
                    let params = v.get("params").unwrap_or(&Value::Null);
                    if let Some(handler) = on_event.as_ref() {
                        handler(method, params);
                    }
                    if ev.receiver_count() > 0 {
                        let _ = ev.send((method.to_string(), params.clone()));
                    }
                    ls.lock()
                        .unwrap()
                        .retain(|l| l.send((method.to_string(), params.clone())).is_ok());
                }
            }
            c.store(true, Ordering::SeqCst);
            for (_, tx) in p.lock().unwrap().drain() {
                let _ = tx.send(Err(CLOSED.into()));
            }
        });

        Ok(Cdp {
            out,
            pending,
            next_id: AtomicU64::new(1),
            closed,
            reader,
            events,
            listeners,
        })
    }

    pub async fn send(&self, method: &str, params: Value) -> Result<Value> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(CLOSED.into());
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let msg = json!({ "id": id, "method": method, "params": params });
        if self.out.send(Message::text(msg.to_string())).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(CLOSED.into());
        }
        let res = rx.await.unwrap_or_else(|_| Err(CLOSED.into()));
        self.pending.lock().unwrap().remove(&id);
        res
    }

    /// Every CDP event on this connection, for listeners added after connect
    /// (`client.on(...)` in the Node server).
    pub fn subscribe(&self) -> broadcast::Receiver<(String, Value)> {
        self.events.subscribe()
    }

    /// Every later CDP event, unbounded: for bulk streams (heap snapshot
    /// chunks, trace data) that would overrun the broadcast channel. Drop the
    /// receiver to stop listening.
    pub fn listen(&self) -> mpsc::UnboundedReceiver<(String, Value)> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.listeners.lock().unwrap().push(tx);
        rx
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.out.send(Message::Close(None));
    }
}

impl Drop for Cdp {
    fn drop(&mut self) {
        self.reader.abort();
    }
}
