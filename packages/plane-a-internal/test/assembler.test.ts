import { describe, expect, it } from "bun:test";
import type { PlaneAFact } from "../src/index";

const api = await import("../src/index").catch(() => null);

const scope = {
  repositoryIdentity: "repo:fixture",
  sourceStateDigest: "sha256:source",
  selectedPathSetDigest: "sha256:paths",
  selectedPaths: ["src/a.ts"],
  language: "typescript",
  dialectVersion: "5.6",
} as const;

const producer = {
  identity: "@semantic-context/ts-analyzer",
  version: "0.1.0",
} as const;

interface RejectionCase {
  name: string;
  expectedCode: string;
  facts: readonly PlaneAFact[];
}

function batch(facts: readonly PlaneAFact[]) {
  return {
    schemaVersion: 1 as const,
    batchId: "batch:typescript",
    scope,
    producer,
    producerConfigurationDigest: "sha256:config",
    factSchemaDigest: "sha256:schema",
    sourceDigest: "sha256:source",
    factKinds: ["module", "import"] as const,
    capabilityProfileIds: ["cap:typescript"],
    evidenceContract: "source-lines-v1",
    facts,
  };
}

describe("provisional Plane A graph assembly", () => {
  it("exists only behind the private internal package", () => {
    expect(api).not.toBeNull();
  });

  it("normalizes fact order while preserving legacy compatible enrichment semantics", () => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    const facts = [
      {
        factType: "edge",
        ordinal: 2,
        kind: "belongs_to",
        from: "mod:src/a.ts",
        to: "repo:fixture",
        evidence: [{ filePath: "src/a.ts", sourceKind: "code" }],
        metadata: {},
      },
      {
        factType: "node",
        ordinal: 3,
        id: "mod:src/a.ts",
        kind: "module",
        name: "a.ts",
        filePath: "src/a.ts",
        evidence: [{ filePath: "src/a.ts", startLine: 2, sourceKind: "code" }],
        tags: ["enriched"],
        metadata: { later: true },
      },
      {
        factType: "node",
        ordinal: 0,
        id: "repo:fixture",
        kind: "repository",
        name: "fixture",
        evidence: [],
        tags: [],
        metadata: { root: "/fixture" },
      },
      {
        factType: "node",
        ordinal: 1,
        id: "mod:src/a.ts",
        kind: "module",
        name: "a.ts",
        filePath: "src/a.ts",
        evidence: [{ filePath: "src/a.ts", startLine: 1, sourceKind: "code" }],
        tags: [],
        metadata: { first: true },
      },
    ] as const;

    const forward = api.assembleFactBatches([batch(facts)]);
    const reverse = api.assembleFactBatches([batch([...facts].reverse())]);

    expect(reverse).toEqual(forward);
    expect(forward.graph.nodes.find((node) => node.id === "mod:src/a.ts")).toEqual({
      id: "mod:src/a.ts",
      kind: "module",
      name: "a.ts",
      filePath: "src/a.ts",
      evidence: [
        { filePath: "src/a.ts", startLine: 1, sourceKind: "code" },
        { filePath: "src/a.ts", startLine: 2, sourceKind: "code" },
      ],
      tags: ["enriched"],
      metadata: { first: true, later: true },
    });
  });

  it.each([
    {
      name: "true node id conflicts",
      expectedCode: "FACT_ID_CONFLICT",
      facts: [
        { factType: "node", ordinal: 0, id: "same", kind: "module", name: "a", evidence: [], tags: [], metadata: {} },
        { factType: "node", ordinal: 1, id: "same", kind: "test", name: "b", evidence: [], tags: [], metadata: {} },
      ],
    },
    {
      name: "invalid evidence ranges",
      expectedCode: "INVALID_EVIDENCE_RANGE",
      facts: [
        {
          factType: "node",
          ordinal: 0,
          id: "bad-range",
          kind: "module",
          name: "bad",
          filePath: "src/a.ts",
          evidence: [{ filePath: "src/a.ts", startLine: 4, endLine: 2, sourceKind: "code" }],
          tags: [],
          metadata: {},
        },
      ],
    },
    {
      name: "out-of-scope facts",
      expectedCode: "FACT_OUT_OF_SCOPE",
      facts: [
        {
          factType: "node",
          ordinal: 0,
          id: "outside",
          kind: "module",
          name: "outside",
          filePath: "src/outside.ts",
          evidence: [],
          tags: [],
          metadata: {},
        },
      ],
    },
    {
      name: "edges with missing endpoints",
      expectedCode: "MISSING_ENDPOINT",
      facts: [
        {
          factType: "edge",
          ordinal: 0,
          kind: "imports",
          from: "missing:a",
          to: "missing:b",
          evidence: [{ filePath: "src/a.ts", sourceKind: "code" }],
          metadata: {},
        },
      ],
    },
    {
      // Isolates the target: the source resolves, so only provenance decides. A derived edge is
      // computed from sources the analyzer registered itself, so an absent target is an analyzer
      // contradiction and must never degrade into an unresolved-reference diagnostic.
      name: "derived edges whose target alone is absent",
      expectedCode: "MISSING_ENDPOINT",
      facts: [
        {
          factType: "node",
          ordinal: 0,
          id: "mod:src/a.ts",
          kind: "module",
          name: "a.ts",
          filePath: "src/a.ts",
          evidence: [{ filePath: "src/a.ts", sourceKind: "code" }],
          tags: [],
          metadata: {},
        },
        {
          factType: "edge",
          ordinal: 1,
          kind: "imports",
          from: "mod:src/a.ts",
          to: "mod:src/absent.ts",
          evidence: [{ filePath: "src/a.ts", sourceKind: "code" }],
          metadata: {},
        },
      ],
    },
  ] satisfies readonly RejectionCase[])("rejects $name deterministically", ({ expectedCode, facts }) => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    expect(() => api.assembleFactBatches([batch(facts)])).toThrow(
      expect.objectContaining({ code: expectedCode }),
    );
  });

  // A missing endpoint on an internally derived edge stays fatal (covered above): it means the
  // assembler contradicted itself. An authored cross-reference is different — it is user input, and
  // naming a target this repository does not contain is an unresolved link, not an assembly defect.
  it("records an authored cross-reference to an absent endpoint instead of aborting the assembly", () => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    const evidence = [{ filePath: "src/a.ts", startLine: 1, sourceKind: "document" as const }];
    const facts: readonly PlaneAFact[] = [
      {
        factType: "node",
        ordinal: 0,
        id: "doc:src/a.ts",
        kind: "document",
        name: "a",
        filePath: "src/a.ts",
        evidence,
        tags: [],
        metadata: {},
      },
      {
        factType: "edge",
        ordinal: 1,
        kind: "contradicts",
        from: "doc:src/a.ts",
        to: "doc:docs/absent.md",
        evidence,
        metadata: {},
        provenance: "authored",
      },
    ];

    const assembled = api.assembleFactBatches([batch(facts)]);

    expect(assembled.graph.nodes.map((node) => node.id)).toEqual(["doc:src/a.ts"]);
    expect(assembled.graph.edges).toEqual([]);
    expect(assembled.unresolvedReferences).toEqual([
      expect.objectContaining({
        kind: "contradicts",
        from: "doc:src/a.ts",
        to: "doc:docs/absent.md",
        missing: "doc:docs/absent.md",
      }),
    ]);
  });

  // The source of an authored edge is the declaring document, which the analyzer registers itself.
  // Its absence is an assembly defect whatever the edge's provenance, so it must stay fatal rather
  // than be reported as a reference to a missing target.
  it("keeps a missing source fatal even on an authored edge", () => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    const evidence = [{ filePath: "src/a.ts", startLine: 1, sourceKind: "document" as const }];
    const facts: readonly PlaneAFact[] = [
      {
        factType: "node",
        ordinal: 0,
        id: "doc:src/a.ts",
        kind: "document",
        name: "a",
        filePath: "src/a.ts",
        evidence,
        tags: [],
        metadata: {},
      },
      {
        factType: "edge",
        ordinal: 1,
        kind: "contradicts",
        from: "doc:docs/absent.md",
        to: "doc:src/a.ts",
        evidence,
        metadata: {},
        provenance: "authored",
      },
    ];

    expect(() => api.assembleFactBatches([batch(facts)])).toThrow(
      expect.objectContaining({ code: "MISSING_ENDPOINT" }),
    );
  });

  // Provenance is a typed field the assembler owns, not a key in the open metadata bag. A producer
  // that writes the old switch into metadata gets no relaxation from it.
  it("ignores a metadata key claiming authorship without the typed provenance", () => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    const evidence = [{ filePath: "src/a.ts", startLine: 1, sourceKind: "document" as const }];
    const facts: readonly PlaneAFact[] = [
      {
        factType: "node",
        ordinal: 0,
        id: "doc:src/a.ts",
        kind: "document",
        name: "a",
        filePath: "src/a.ts",
        evidence,
        tags: [],
        metadata: {},
      },
      {
        factType: "edge",
        ordinal: 1,
        kind: "contradicts",
        from: "doc:src/a.ts",
        to: "doc:docs/absent.md",
        evidence,
        metadata: { declared: true, authored: true, provenance: "authored" },
      },
    ];

    expect(() => api.assembleFactBatches([batch(facts)])).toThrow(
      expect.objectContaining({ code: "MISSING_ENDPOINT" }),
    );
  });

  // Two producers disagreeing means at least one derived the edge, so the stricter reading wins.
  it("keeps a contested edge derived when one producer did not claim authorship", () => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    const evidence = [{ filePath: "src/a.ts", startLine: 1, sourceKind: "document" as const }];
    const facts: readonly PlaneAFact[] = [
      {
        factType: "node",
        ordinal: 0,
        id: "doc:src/a.ts",
        kind: "document",
        name: "a",
        filePath: "src/a.ts",
        evidence,
        tags: [],
        metadata: {},
      },
      {
        factType: "edge",
        ordinal: 1,
        kind: "contradicts",
        from: "doc:src/a.ts",
        to: "doc:docs/absent.md",
        evidence,
        metadata: {},
        provenance: "authored",
      },
      {
        factType: "edge",
        ordinal: 2,
        kind: "contradicts",
        from: "doc:src/a.ts",
        to: "doc:docs/absent.md",
        evidence,
        metadata: {},
      },
    ];

    expect(() => api.assembleFactBatches([batch(facts)])).toThrow(
      expect.objectContaining({ code: "MISSING_ENDPOINT" }),
    );
  });

  it("validates every fact against its own batch scope rather than the union of batch paths", () => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    const wrongScopeFact = {
      factType: "node" as const,
      ordinal: 0,
      id: "mod:src/b.ts",
      kind: "module" as const,
      name: "b.ts",
      filePath: "src/b.ts",
      evidence: [{ filePath: "src/b.ts", sourceKind: "code" as const }],
      tags: [],
      metadata: {},
    };
    const secondScope = {
      ...scope,
      selectedPathSetDigest: "sha256:paths-b",
      selectedPaths: ["src/b.ts"],
    };

    expect(() => api.assembleFactBatches([
      batch([wrongScopeFact]),
      {
        ...batch([]),
        batchId: "batch:b",
        scope: secondScope,
      },
    ])).toThrow(expect.objectContaining({ code: "FACT_OUT_OF_SCOPE" }));
  });

  it("rejects colliding node and edge metadata instead of keeping whichever fact arrived first", () => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    const nodes: PlaneAFact[] = [
      {
        factType: "node" as const,
        ordinal: 0,
        id: "repo:fixture",
        kind: "repository" as const,
        name: "fixture",
        evidence: [],
        tags: [],
        metadata: {},
      },
      {
        factType: "node" as const,
        ordinal: 1,
        id: "mod:src/a.ts",
        kind: "module" as const,
        name: "a.ts",
        filePath: "src/a.ts",
        evidence: [],
        tags: [],
        metadata: { owner: "one" },
      },
      {
        factType: "node" as const,
        ordinal: 2,
        id: "mod:src/a.ts",
        kind: "module" as const,
        name: "a.ts",
        filePath: "src/a.ts",
        evidence: [],
        tags: [],
        metadata: { owner: "two" },
      },
    ];
    expect(() => api.assembleFactBatches([batch(nodes)])).toThrow(
      expect.objectContaining({ code: "FACT_ID_CONFLICT" }),
    );

    const edges: PlaneAFact[] = [
      ...nodes.slice(0, 2).map((node, ordinal) => ({ ...node, ordinal })),
      {
        factType: "edge" as const,
        ordinal: 2,
        kind: "belongs_to" as const,
        from: "mod:src/a.ts",
        to: "repo:fixture",
        evidence: [],
        metadata: { source: "one" },
      },
      {
        factType: "edge" as const,
        ordinal: 3,
        kind: "belongs_to" as const,
        from: "mod:src/a.ts",
        to: "repo:fixture",
        evidence: [],
        metadata: { source: "two" },
      },
    ];
    expect(() => api.assembleFactBatches([batch(edges)])).toThrow(
      expect.objectContaining({ code: "FACT_ID_CONFLICT" }),
    );
  });

  it("removes a statement immediately when either side of a merge is already divergent", () => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    const normal = {
      factType: "node" as const,
      ordinal: 0,
      id: "inv:must-hold",
      kind: "invariant" as const,
      name: "must-hold",
      evidence: [],
      tags: [],
      metadata: { statement: "must hold" },
    };
    const divergent = {
      ...normal,
      ordinal: 1,
      tags: ["statement-divergent"],
      metadata: {},
    };

    for (const facts of [[normal, divergent], [divergent, normal]]) {
      const assembler = new api.DeterministicGraphAssembler(scope.selectedPaths);
      for (const fact of facts) assembler.addFact(fact);
      const node = assembler.build().graph.nodes[0];
      expect(node?.tags).toContain("statement-divergent");
      expect(node?.metadata["statement"]).toBeUndefined();
    }
  });

  it("degrades canonical-slug statement conflicts across TypeScript and Python batches", () => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    const invariant = (statement: string): PlaneAFact => ({
      factType: "node",
      ordinal: 0,
      id: "inv:canonical-slug",
      kind: "invariant",
      name: "canonical-slug",
      evidence: [],
      tags: [],
      metadata: { statement },
    });
    const typescript = batch([invariant("TypeScript producer statement")]);
    const python = {
      ...batch([invariant("Python producer statement")]),
      batchId: "batch:python",
      producer: { identity: "@semantic-context/python-analyzer", version: "0.1.0" },
      scope: { ...scope, language: "python", dialectVersion: "3.12" },
    };

    const assembled = api.assembleFactBatches([typescript, python]);
    const node = assembled.graph.nodes.find((candidate) => candidate.id === "inv:canonical-slug");
    expect(node?.tags).toContain("statement-divergent");
    expect(node?.metadata["statement"]).toBeUndefined();
  });

  it("disambiguates colliding FNV-1a edge IDs deterministically without merging distinct endpoints", () => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    const paths = ["src/f7am8in.ts", "src/f10hpgyc.ts", "src/other.ts"];
    const makeFacts = (orderedPaths: readonly string[]): PlaneAFact[] => {
      const facts: PlaneAFact[] = [
        {
          factType: "node",
          ordinal: 0,
          id: "repo:semctx",
          kind: "repository",
          name: "semctx",
          evidence: [],
          tags: [],
          metadata: {},
        },
      ];
      let ordinal = 1;
      for (const path of orderedPaths) {
        const modId = `mod:${path}`;
        facts.push({
          factType: "node",
          ordinal: ordinal++,
          id: modId,
          kind: "module",
          name: path,
          filePath: path,
          evidence: [{ filePath: path, sourceKind: "code" }],
          tags: [],
          metadata: {},
        });
        facts.push({
          factType: "edge",
          ordinal: ordinal++,
          kind: "belongs_to",
          from: modId,
          to: "repo:semctx",
          evidence: [{ filePath: path, sourceKind: "code" }],
          metadata: {},
        });
      }
      return facts;
    };

    const run = (orderedPaths: readonly string[]) => {
      const assembler = new api.DeterministicGraphAssembler(orderedPaths);
      for (const fact of makeFacts(orderedPaths)) assembler.addFact(fact);
      return assembler.build();
    };

    // Singleton keeps historical short FNV-1a ID.
    const singleA = run(["src/f7am8in.ts"]);
    const singleB = run(["src/f10hpgyc.ts"]);
    expect(singleA.graph.edges.map((e) => e.id)).toEqual(["edge:belongs_to:aaf2ebe6"]);
    expect(singleB.graph.edges.map((e) => e.id)).toEqual(["edge:belongs_to:aaf2ebe6"]);

    // Repeated identical tuple still merges evidence and keeps the short ID.
    const repeatedAssembler = new api.DeterministicGraphAssembler(["src/f7am8in.ts"]);
    for (const fact of makeFacts(["src/f7am8in.ts"])) repeatedAssembler.addFact(fact);
    repeatedAssembler.edge("belongs_to", "mod:src/f7am8in.ts", "repo:semctx", [
      { filePath: "src/f7am8in.ts", sourceKind: "code", startLine: 1 },
    ]);
    const repeated = repeatedAssembler.build();
    expect(repeated.graph.edges).toHaveLength(1);
    expect(repeated.graph.edges[0]?.id).toBe("edge:belongs_to:aaf2ebe6");
    expect(repeated.graph.edges[0]?.evidence).toHaveLength(2);

    // Colliding distinct tuples are never merged and receive order-independent canonical SHA-256 suffixes.
    const forward = run(paths);
    const reverse = run([...paths].reverse());
    expect(forward.graph.edges).toEqual(reverse.graph.edges);
    expect(forward.graph.edges).toHaveLength(3);
    const colliding = forward.graph.edges.filter((e) => e.from !== "mod:src/other.ts");
    expect(colliding).toHaveLength(2);
    expect(new Set(colliding.map((e) => e.id)).size).toBe(2);
    for (const edge of colliding) {
      const expectedDigest = api.digestCanonical(["edge-v1", edge.kind, edge.from, edge.to]);
      expect(edge.id).toBe(`edge:belongs_to:aaf2ebe6:${expectedDigest}`);
    }
    const singleton = forward.graph.edges.find((e) => e.from === "mod:src/other.ts");
    expect(singleton?.id).not.toContain(":sha256:");
  });

  it("disambiguates colliding unresolved authored references deterministically", () => {
    if (api === null) throw new Error("internal Plane A API is unavailable");
    const run = (orderedPaths: readonly string[]) => {
      const assembler = new api.DeterministicGraphAssembler(orderedPaths);
      for (const path of orderedPaths) {
        const modId = `mod:${path}`;
        assembler.node({
          id: modId,
          kind: "module",
          name: path,
          filePath: path,
          evidence: [{ filePath: path, sourceKind: "code" }],
        });
        assembler.edge(
          "belongs_to",
          modId,
          "repo:semctx",
          [{ filePath: path, sourceKind: "code" }],
          {},
          "authored",
        );
      }
      return assembler.build();
    };

    const forward = run(["src/f7am8in.ts", "src/f10hpgyc.ts"]);
    const reverse = run(["src/f10hpgyc.ts", "src/f7am8in.ts"]);
    expect(forward.unresolvedReferences).toEqual(reverse.unresolvedReferences);
    expect(forward.unresolvedReferences).toHaveLength(2);
    for (const ref of forward.unresolvedReferences) {
      const expectedDigest = api.digestCanonical(["edge-v1", ref.kind, ref.from, ref.to]);
      expect(ref.edgeId).toBe(`edge:belongs_to:aaf2ebe6:${expectedDigest}`);
    }
  });
});
