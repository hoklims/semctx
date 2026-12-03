use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

use crate::{Submission, ToolCalls, serve_messages, tool_reply, write_reply};

const MAX_WAITING_CALLS: usize = 4;

pub struct Cancellation(Mutex<bool>);

impl Cancellation {
    pub fn is_cancelled(&self) -> bool {
        *self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn publish_if_active<T>(&self, publish: impl FnOnce() -> T) -> Option<T> {
        let cancelled = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if *cancelled {
            return None;
        }
        let output = publish();
        drop(cancelled);
        Some(output)
    }

    fn cancel(&self) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = true;
    }
}

struct Job {
    id: Value,
    modern: bool,
    name: String,
    arguments: Value,
    cancellation: Arc<Cancellation>,
}

type Pending = Mutex<HashMap<String, Arc<Cancellation>>>;

struct Queue<'a> {
    sender: SyncSender<Job>,
    pending: &'a Pending,
}

impl ToolCalls for Queue<'_> {
    fn submit(&mut self, id: &Value, modern: bool, name: &str, arguments: Value) -> Submission {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let key = id.to_string();
        if pending.contains_key(&key) {
            return Submission::Busy;
        }
        let cancellation = Arc::new(Cancellation(Mutex::new(false)));
        let job = Job {
            id: id.clone(),
            modern,
            name: name.into(),
            arguments,
            cancellation: Arc::clone(&cancellation),
        };
        if self.sender.try_send(job).is_err() {
            return Submission::Busy;
        }
        pending.insert(key, cancellation);
        Submission::Deferred
    }

    fn cancel(&mut self, id: &Value) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(cancellation) = pending.remove(&id.to_string()) {
            cancellation.cancel();
        }
    }
}

pub fn serve_cancellable(
    input: impl BufRead,
    output: impl Write + Send,
    diagnostics: impl Write,
    version: &str,
    catalogue: &[Value],
    mut call: impl FnMut(&str, Value, &Cancellation) -> Option<Value> + Send,
) -> io::Result<()> {
    let identity = json!({"name":"semctx","version":version});
    let output = Mutex::new(output);
    let pending = Pending::default();
    let send = |reply: &Value| {
        let mut out = output
            .lock()
            .map_err(|_| io::Error::other("tool output lock poisoned"))?;
        write_reply(&mut *out, reply)
    };
    thread::scope(|scope| {
        let (sender, receiver) = mpsc::sync_channel::<Job>(MAX_WAITING_CALLS);
        let pending = &pending;
        let identity = &identity;
        let worker = scope.spawn(move || {
            for job in receiver {
                if job.cancellation.is_cancelled() {
                    continue;
                }
                let result = call(&job.name, job.arguments, &job.cancellation);
                let mut pending = pending
                    .lock()
                    .map_err(|_| io::Error::other("tool state lock poisoned"))?;
                if job.cancellation.is_cancelled() {
                    continue;
                }
                pending.remove(&job.id.to_string());
                drop(pending);
                send(&tool_reply(
                    &job.id, job.modern, identity, &job.name, result,
                ))?;
            }
            Ok(())
        });
        let mut queue = Queue { sender, pending };
        let outcome = serve_messages(input, diagnostics, identity, catalogue, &mut queue, send);
        {
            let mut active = pending.lock().unwrap_or_else(|error| error.into_inner());
            for cancellation in active.drain().map(|(_, token)| token) {
                cancellation.cancel();
            }
        }
        drop(queue);
        let worker_outcome = worker
            .join()
            .map_err(|_| io::Error::other("tool worker panicked"))?;
        outcome.and(worker_outcome)
    })
}
