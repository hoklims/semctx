import { expect, test } from "bun:test";
import * as guard from "./legacy-typescript-direct-claims";

const retained = [{ relPath: "src/hello.ts", absPath: "/checkout/src/hello.ts", content: "const greeting = 'Hello';\n" }];
const discovered = retained.map(file => ({ ...file, role: "source" as const }));
const graph = { nodes: [{ id: "mod:src/hello.ts", kind: "module" as const, name: "hello.ts", filePath: "src/hello.ts", tags: [], metadata: {}, evidence: [] }], edges: [] };

test("closed claimless admission checks independent source and graph coordinates", () => {
  const prove = guard.verifyClosedClaimlessTypeScript;
  expect(prove(retained, discovered, graph, [])).toBe("claimless");
  expect(prove(retained, [], graph, [])).toBe("refused");
  expect(prove([], discovered, graph, [])).toBe("refused");
  expect(prove(retained, [{ ...discovered[0]!, content: "" }], graph, [])).toBe("refused");
  expect(prove(retained, [{ ...discovered[0]!, role: "test" }], graph, [])).toBe("refused");
  expect(prove(retained, [{ ...discovered[0]!, absPath: "/elsewhere/hello.ts" }], graph, [])).toBe("refused");
  expect(prove(retained, [...discovered, ...discovered], graph, [])).toBe("refused");
  expect(prove(retained, discovered, { nodes: [], edges: [] }, [])).toBe("refused");
  for (const content of ["export type Hidden = string;", "/** @CONTRACT Greeting */\nconst greeting = 'Hello';", "import { test } from 'node:test';", "const broken ="]) {
    const source = [{ ...retained[0]!, content }];
    const projection = source.map(file => ({ ...file, role: "source" as const }));
    expect(prove(source, projection, graph, [])).toBe("refused");
  }
  expect(guard.verifyRetainedDirectTypeClaims(retained, [], graph, [], [])).toBe("claimless");
});

test("binds an ordinary README and admits marker-like text in a source string", () => {
  const sources = [
    { ...retained[0]!, content: "const text = '@contract Greeting';" },
    { relPath: "README.md", absPath: "/checkout/README.md", content: "# Hello" },
  ];
  const discovery = [
    { ...sources[0]!, role: "source" as const },
    { ...sources[1]!, role: "document" as const },
  ];
  const facts = {
    nodes: [...graph.nodes, { id: "doc:README.md", kind: "document" as const, name: "Hello", filePath: "README.md", tags: [], metadata: {}, evidence: [] }],
    edges: [],
  };
  expect(guard.verifyClosedClaimlessTypeScript(sources, discovery, facts, [])).toBe("claimless");
  expect(guard.verifyClosedClaimlessTypeScript(sources, [discovery[0]!], facts, [])).toBe("refused");
  const document = { ...sources[1]!, content: "---\ntype: adr\ndecision: Hidden\n---\n# Hello" };
  expect(guard.verifyClosedClaimlessTypeScript([sources[0]!, document],
    [discovery[0]!, { ...document, role: "document" }], facts, [])).toBe("refused");
});
