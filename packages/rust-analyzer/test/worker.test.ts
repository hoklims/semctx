import { expect, test } from "bun:test";
import { extractRust, extractRustSync } from "../src/index";

test("the real Bun worker retains extraction bytes and refuses invalid input", async () => {
  const files = [{ relPath: "src/lib.rs", source: "pub fn quote() -> u32 { 3 }" }];
  expect(extractRustSync(files)).toEqual(await extractRust(files));
  expect(() => extractRustSync([{ relPath: "../escape.rs", source: "fn f() {}" }])).toThrow("RUST_WORKER_FAILED");
});

test("a worker deadline fails visibly", () => {
  expect(() => extractRustSync([{ relPath: "lib.rs", source: "fn f() {}" }], { budgetMs: 1 })).toThrow("RUST_WORKER_TIMEOUT");
});

test("multi-batch extraction preserves exact parity with single-pass extractRust and fails closed on invalid or duplicate paths", async () => {
  const files = [
    { relPath: "crates/b/src/macros.rs", source: "pub fn run() { println!(\"ok\"); }\n" },
    { relPath: "crates/a/src/sub.rs", source: "pub struct Token { pub id: u64 }\nimpl Token { pub fn valid(&self) -> bool { self.id > 0 } }\n" },
    { relPath: "crates/b/src/lib.rs", source: "pub enum Plan { Free, Vip }\npub fn gate(p: Plan) -> bool { matches!(p, Plan::Vip) }\n" },
    { relPath: "crates/a/src/lib.rs", source: "pub mod sub;\npub fn alpha(x: u32) -> u32 { x + 1 }\n" },
  ];
  const expected = await extractRust(files);
  const batched = extractRustSync(files, { maxBatchBytes: 64 });
  expect(batched).toEqual(expected);
  expect(() => extractRustSync([...files, { relPath: "../escape.rs", source: "fn bad() {}" }], { maxBatchBytes: 64 })).toThrow("RUST_WORKER_FAILED");
  expect(() => extractRustSync([
    { relPath: "crates/a/src/lib.rs", source: "pub fn first() {}\n" },
    { relPath: "crates/b/src/lib.rs", source: "pub fn middle() {}\n" },
    { relPath: "crates/a/src/lib.rs", source: "pub fn duplicate() {}\n" },
  ], { maxBatchBytes: 1 })).toThrow("RUST_DUPLICATE_SOURCE");
});
