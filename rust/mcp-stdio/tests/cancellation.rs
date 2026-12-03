use std::io::{BufReader, Cursor, Read};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use semctx_mcp_stdio::serve_cancellable;
use serde_json::{Value, json};

const DEADLINE: Duration = Duration::from_secs(5);

type Chunk = (Cursor<Vec<u8>>, Option<Receiver<()>>);

struct Chunks {
    chunks: std::vec::IntoIter<Chunk>,
    active: Cursor<Vec<u8>>,
}

impl Read for Chunks {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.active.read(buffer)?;
        if read != 0 {
            return Ok(read);
        }
        let Some((chunk, wait)) = self.chunks.next() else {
            return Ok(0);
        };
        if let Some(wait) = wait {
            wait.recv_timeout(DEADLINE).expect("tool phase");
        }
        self.active = chunk;
        self.active.read(buffer)
    }
}

fn chunk(wire: Value, wait: Option<Receiver<()>>) -> Chunk {
    (Cursor::new(format!("{wire}\n").into_bytes()), wait)
}

#[test]
fn active_call_receives_cancellation_and_never_replies_in_either_era() {
    let recording = include_str!("fixtures/in-flight-cancellation.stdout")
        .lines()
        .map(|case| serde_json::from_str::<Value>(case).expect("recorded cancellation"));
    for (modern, expected) in [false, true].into_iter().zip(recording) {
        let meta = json!({
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientCapabilities":{}
        });
        let (started, wait_started) = channel();
        let (stopped, wait_stopped) = channel();
        let handshake = if modern {
            json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":meta}})
        } else {
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}
            }})
        };
        let request = |id, method, mut params: Value| {
            if modern {
                params["_meta"] = meta.clone();
            }
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        };
        let chunks = vec![
            chunk(handshake, None),
            chunk(
                request(2, "tools/call", json!({"name":"cancel_witness"})),
                None,
            ),
            chunk(
                json!({
                    "jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2,"reason":"fixture"}
                }),
                Some(wait_started),
            ),
            chunk(request(3, "tools/list", json!({})), Some(wait_stopped)),
        ];
        let stream = BufReader::new(Chunks {
            chunks: chunks.into_iter(),
            active: Cursor::default(),
        });
        let mut output = Vec::new();
        serve_cancellable(
            stream,
            &mut output,
            Vec::new(),
            "0.4.5",
            &[json!({"name":"cancel_witness"})],
            |_, _, token| {
                started.send(()).expect("start indication");
                let started_at = Instant::now();
                while !token.is_cancelled() {
                    assert!(
                        started_at.elapsed() < DEADLINE,
                        "cancellation never arrived"
                    );
                    std::thread::park_timeout(Duration::from_millis(1));
                }
                stopped.send(()).expect("cancellation indication");
                Some(json!({"content":[{"type":"text","text":"completed"}]}))
            },
        )
        .expect("stdio exchange");
        let ids = String::from_utf8(output)
            .expect("UTF-8 JSON-RPC")
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["id"].clone())
            .collect::<Vec<_>>();
        assert_eq!(ids.first(), Some(&json!(1)));
        assert_eq!(
            json!({
                "era": if modern { "modern" } else { "legacy" },
                "state": "cancelled",
                "postCancelReplies": &ids[1..]
            }),
            expected
        );
    }
}

#[cfg(unix)]
#[test]
fn in_flight_cancellation_orders_the_immutable_link_in_both_eras() {
    use std::{fs, path::PathBuf};

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    for modern in [false, true] {
        for cancel_before_publish in [true, false] {
            let path = std::env::temp_dir().join(format!(
                "semctx-cutoff-{}-{modern}-{cancel_before_publish}",
                std::process::id(),
            ));
            fs::create_dir(&path).unwrap();
            let directory = Fixture(path);
            let temporary = directory.0.join("temporary");
            let destination = directory.0.join("r1.target.json");
            fs::write(&temporary, b"immutable proposal").unwrap();

            let (reached_boundary, boundary_reached) = channel();
            let (finished, wait_finished) = channel();
            let meta = json!({
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}
            });
            let handshake = if modern {
                json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":meta}})
            } else {
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                    "protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}
                }})
            };
            let args = if modern {
                json!({"_meta":meta})
            } else {
                json!({})
            };
            let mut call_args = args.clone();
            call_args["name"] = json!("cancel_witness");
            let chunks = vec![
                chunk(handshake, None),
                chunk(
                    json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":call_args}),
                    None,
                ),
                chunk(
                    json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2,"reason":"fixture"}}),
                    Some(boundary_reached),
                ),
                chunk(
                    json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":args}),
                    Some(wait_finished),
                ),
            ];
            let mut output = Vec::new();
            serve_cancellable(
                BufReader::new(Chunks {
                    chunks: chunks.into_iter(),
                    active: Cursor::default(),
                }),
                &mut output,
                Vec::new(),
                "0.4.5",
                &[json!({"name":"cancel_witness"})],
                |_, _, token| {
                    let wait_for_cancellation = || {
                        let started_at = Instant::now();
                        while !token.is_cancelled() {
                            assert!(
                                started_at.elapsed() < DEADLINE,
                                "cancellation never arrived"
                            );
                            std::thread::park_timeout(Duration::from_millis(1));
                        }
                    };
                    if cancel_before_publish {
                        reached_boundary.send(()).unwrap();
                        wait_for_cancellation();
                    }
                    let publication =
                        token.publish_if_active(|| fs::hard_link(&temporary, &destination));
                    if !cancel_before_publish {
                        reached_boundary.send(()).unwrap();
                        wait_for_cancellation();
                    }
                    fs::remove_file(&temporary).unwrap();
                    finished.send(()).unwrap();
                    assert_eq!(
                        publication.transpose().unwrap().is_none(),
                        cancel_before_publish
                    );
                    Some(json!({"content":[{"type":"text","text":"completed"}]}))
                },
            )
            .expect("stdio exchange");
            let ids = String::from_utf8(output)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap()["id"].clone())
                .collect::<Vec<_>>();
            assert_eq!(ids, [json!(1), json!(3)]);
            assert!(!temporary.exists());
            if cancel_before_publish {
                assert!(!destination.exists());
            } else {
                assert_eq!(fs::read(destination).unwrap(), b"immutable proposal");
            }
        }
    }
}
