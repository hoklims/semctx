use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use serde_json::{Value, json};

use crate::{
    RecoveredToolCall, Reply, Submission, ToolCalls, serve_messages, tool_reply, write_reply,
};

const MAX_WAITING_CALLS: usize = 4;

pub struct Cancellation(Mutex<bool>);

impl Cancellation {
    pub fn active() -> Self {
        Self(Mutex::new(false))
    }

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

struct Job<R> {
    id: Value,
    modern: bool,
    name: String,
    arguments: Value,
    recovered: Option<R>,
    cancellation: Arc<Cancellation>,
}

type Pending = Mutex<HashMap<String, Arc<Cancellation>>>;

struct Queue<'a, R> {
    sender: SyncSender<Job<R>>,
    pending: &'a Pending,
}

impl<R> ToolCalls<R> for Queue<'_, R> {
    fn submit(
        &mut self,
        id: &Value,
        modern: bool,
        name: &str,
        arguments: Value,
        recovered: Option<R>,
    ) -> Submission {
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
            recovered,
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
    serve_cancellable_recovering(
        input,
        output,
        diagnostics,
        version,
        catalogue,
        |_| None,
        |name, arguments, _recovered: Option<()>, cancellation| call(name, arguments, cancellation),
    )
}

pub fn serve_cancellable_recovering<R: Send>(
    input: impl BufRead,
    output: impl Write + Send,
    diagnostics: impl Write,
    version: &str,
    catalogue: &[Value],
    recover: impl Fn(&[u8]) -> Option<RecoveredToolCall<R>>,
    mut call: impl FnMut(&str, Value, Option<R>, &Cancellation) -> Option<Value> + Send,
) -> io::Result<()> {
    let identity = json!({"name":"semctx","version":version});
    let output = Mutex::new(output);
    let pending = Pending::default();
    let lock_output = || {
        output
            .lock()
            .map_err(|_| io::Error::other("tool output lock poisoned"))
    };
    let send = |reply: &Reply<'_>| write_reply(&mut *lock_output()?, reply);
    thread::scope(|scope| {
        let (sender, receiver) = mpsc::sync_channel::<Job<R>>(MAX_WAITING_CALLS);
        let pending = &pending;
        let identity = &identity;
        let worker = scope.spawn(move || {
            for job in receiver {
                if job.cancellation.is_cancelled() {
                    continue;
                }
                let result = call(&job.name, job.arguments, job.recovered, &job.cancellation);
                send_deferred(
                    pending,
                    &job.id,
                    &job.cancellation,
                    &tool_reply(&job.id, job.modern, identity, &job.name, result),
                    lock_output,
                )?;
            }
            Ok(())
        });
        let mut queue = Queue { sender, pending };
        let outcome = serve_messages(
            input,
            diagnostics,
            identity,
            catalogue,
            &mut queue,
            recover,
            send,
        );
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

fn send_deferred<'a, W: Write + 'a>(
    pending: &Pending,
    id: &Value,
    cancellation: &Cancellation,
    reply: &Reply<'_>,
    lock_output: impl FnOnce() -> io::Result<MutexGuard<'a, W>>,
) -> io::Result<()> {
    let mut out = lock_output()?;
    let mut pending = pending
        .lock()
        .map_err(|_| io::Error::other("tool state lock poisoned"))?;
    if cancellation.is_cancelled() {
        return Ok(());
    }
    pending.remove(&id.to_string());
    drop(pending);
    write_reply(&mut *out, reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn cancellation_while_reply_awaits_output_suppresses_the_reply() {
        let id = json!(2);
        let token = Arc::new(Cancellation(Mutex::new(false)));
        let pending = Pending::new(HashMap::from([(id.to_string(), Arc::clone(&token))]));
        let output = Mutex::new(Vec::new());
        let blocked_output = output.lock().unwrap();
        let (sender, _) = mpsc::sync_channel::<Job<()>>(1);
        let mut queue = Queue {
            sender,
            pending: &pending,
        };
        let (waiting, arrived) = mpsc::channel();

        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                send_deferred(
                    &pending,
                    &id,
                    &token,
                    &Reply::Value(json!({"id":2})),
                    || {
                        waiting.send(()).unwrap();
                        Ok(output.lock().unwrap())
                    },
                )
            });
            let admission_attempted = arrived.recv_timeout(Duration::from_secs(5));
            queue.cancel(&id);
            drop(blocked_output);
            worker.join().unwrap().unwrap();
            admission_attempted.unwrap();
        });

        assert_eq!(output.into_inner().unwrap(), b"");
        assert!(token.is_cancelled());
    }
}
