import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";

type Run = (args: string[], code?: number) => { stdout: string; stderr: string };

export function compareRepeatedPythonRecord(workspace: string, native: Run, reference: Run) {
  const database = join(workspace, "semctx.db");
  const baseline = join(workspace, "verification-state.json");
  const originalDatabase = readFileSync(database);
  const originalFiles = readdirSync(workspace).sort();

  function observedBaseline() {
    const bytes = readFileSync(baseline, "utf8");
    const state = JSON.parse(bytes) as { recordedAt: string };
    assert.match(state.recordedAt, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/u);
    return {
      clock: state.recordedAt,
      normalized: bytes.replace(`"recordedAt": "${state.recordedAt}"`, '"recordedAt": "<clock>"'),
    };
  }

  const original = observedBaseline();
  let lastClock = original.clock;
  for (const flags of [["--json"], [], ["--format", "github"], ["--root", "."]]) {
    const args = ["verify", "diff", "--record", ...flags];
    const nativeReport = native(args);
    const nativeState = observedBaseline();
    assert.notEqual(nativeState.clock, lastClock);
    assert.equal(nativeState.normalized, original.normalized);

    const referenceReport = reference(args);
    const referenceState = observedBaseline();
    assert.notEqual(referenceState.clock, nativeState.clock);
    assert.equal(referenceState.normalized, nativeState.normalized);
    assert.deepEqual(nativeReport, referenceReport);
    lastClock = referenceState.clock;
  }
  assert.deepEqual(readFileSync(database), originalDatabase);
  assert.deepEqual(readdirSync(workspace).sort(), originalFiles);
}
