import assert from "node:assert/strict";
import { verifyRetainedDirectTypeClaims } from "../../../../scripts/legacy-typescript-direct-claims";

assert.equal(Bun.version, "1.4.3");
type Inputs = Parameters<typeof verifyRetainedDirectTypeClaims>;
const { retained, observation } = JSON.parse(await Bun.stdin.text()) as {
  retained: Inputs[0];
  observation: {
    discovery: { files: Inputs[1] };
    rows: { graph: Inputs[2]; evidence: Inputs[3]; claims: Inputs[4] };
  };
};
const files = observation.discovery.files;
const { graph, evidence, claims } = observation.rows;
const path = "test/array-at.ts";
const isTest = (file: { relPath: string }) => file.relPath === path;
assert.equal(files.find(isTest)?.role, "test");
assert.equal(retained.find(isTest)?.content, files.find(isTest)?.content);
assert.equal(verifyRetainedDirectTypeClaims(retained, files, graph, evidence, claims), "refused");
const options = { includeRetainedTests: true };
assert.equal(verifyRetainedDirectTypeClaims(retained, files, graph, evidence, claims, options), "direct-types");

const forgedRole = files.map(file => isTest(file) ? { ...file, role: "source" } : file);
assert.equal(verifyRetainedDirectTypeClaims(retained, forgedRole, graph, evidence, claims, options), "refused");
const newExport = <T extends { relPath: string; content: string }>(file: T): T =>
  isTest(file) ? { ...file, content: file.content + "\nexport type Unexpected = string;\n" } : file;
assert.equal(verifyRetainedDirectTypeClaims(retained.map(newExport), files.map(newExport), graph, evidence, claims, options), "refused");
const missingTest = retained.filter(file => !isTest(file));
assert.equal(verifyRetainedDirectTypeClaims(missingTest, files, graph, evidence, claims, options), "refused");
const omittedTest = files.filter(file => !isTest(file));
assert.equal(verifyRetainedDirectTypeClaims(missingTest, omittedTest, graph, evidence, claims, options), "refused");

const [claim, ...otherClaims] = claims;
assert(claim);
assert.equal(verifyRetainedDirectTypeClaims(retained, files, graph, evidence, [{ ...claim, authority: 0 }, ...otherClaims], options), "refused");
console.log("Default refused; diagnostic direct types admitted; changed test role, test export, omitted retained test and forged claim refused");
