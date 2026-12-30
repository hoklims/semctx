import { basename } from "node:path";
import { buildRustFacts } from "./rust-facts";
import type { ExperimentalTypeScriptRuntime } from "./experimental-typescript-runtime";
import {
  boundedContextId,
  capabilityId,
  contractId,
  invariantId,
  moduleId,
  repositoryId,
  riskId,
  symbolId,
  testId,
  type EvidenceRef,
  type SemctxConfig,
} from "@semantic-context/core";
import {
  addAggregatedImportEdges,
  attachPlaneASidecar,
  canonicalSourceText,
  degradeComposedStatementConflicts,
  DeterministicGraphAssembler,
  digestCanonical,
  getPlaneASidecar,
  normalizeDiscoveryLedgerEntry,
  type ArtifactScope,
  type CapabilityProfile,
  type DiscoveryLedgerEntry,
  type FactBatchV1,
  type ImportEdgeOccurrence,
  type PlaneAFact,
  type PlaneASidecarV1,
  type ProducerIdentity,
  type ProducerResult,
  type UnresolvedReference,
} from "@semantic-context/plane-a-internal";
import {
  extractPython,
  type PythonExtraction,
  type PythonImport,
  type PythonLimitation,
  type PythonMarker,
  type PythonSymbol,
} from "@semantic-context/python-analyzer";
import {
  analyzeRepository,
  analyzeRepositoryAsync,
  getQualifiedCallIntegrityReasons,
  degradeDivergentPlaneAFacts,
  detectMarkerDivergence,
  type AnalysisResult,
  type DiscoveredFile,
  type DiscoveryCandidate,
  type DiscoveryResult,
  createDiscoveryPathExclusion,
  TYPESCRIPT_DIALECT_VERSION,
  inspectJavaScriptSource,
  inspectSourceParsing,
  inspectModuleConfiguration,
  createWorkspaceLinkResolver,
  type IndexWorkerSelection,
  type MarkerDeclaration,
  type TypeScriptParallelism,
  type CompilerInputSnapshot,
} from "@semantic-context/ts-analyzer";
import {
  analyzeWorkspaceSync,
  type WorkspaceArtifact,
  type WorkspaceProjection,
} from "@semantic-context/workspace-analyzer-internal";

const TYPESCRIPT_PRODUCER: ProducerIdentity = {
  identity: "@semantic-context/ts-analyzer",
  version: "0.1.0",
};

const PYTHON_PRODUCER: ProducerIdentity = {
  identity: "@semantic-context/python-analyzer",
  version: "0.1.0",
};

const RUST_PRODUCER: ProducerIdentity = { identity: "@semantic-context/rust-analyzer", version: "0.1.0" };

const JAVASCRIPT_PRODUCER: ProducerIdentity = {
  identity: "@semantic-context/ts-analyzer/javascript",
  version: "0.1.0",
};

const RUNTIME_FACT_SCHEMA = {
  schemaVersion: 1,
  facts: ["node", "edge"],
  evidence: "source-lines-v1",
  languages: ["typescript", "python", "rust", "markdown", "sql"],
} as const;

export interface PlaneARuntimeResult {
  readonly analysis: AnalysisResult;
  readonly sidecar: PlaneASidecarV1;
  readonly discoveryLedger: readonly DiscoveryLedgerEntry[];
  readonly workspaceProjection: WorkspaceProjection;
}

export interface AsyncPlaneARuntimeResult extends PlaneARuntimeResult {
  readonly parallelism: TypeScriptParallelism;
}

interface PerPathAnalysis {
  readonly candidate: DiscoveryCandidate;
  readonly file: DiscoveredFile;
  readonly producer: ProducerIdentity;
  readonly facts: readonly PlaneAFact[];
  readonly analysisReasons: readonly string[];
  readonly completenessClaim: string;
  readonly negativeEvidenceEligible: boolean;
  readonly resolutionSemantics: string;
  readonly navigation?: boolean;
}

interface PythonFacts {
  readonly factsByPath: ReadonlyMap<string, readonly PlaneAFact[]>;
  readonly reasonsByPath: ReadonlyMap<string, readonly string[]>;
}

/**
 * Private Plane-A composition seam. This module is intentionally absent from the package root.
 */
export function analyzePlaneARuntime(
  config: SemctxConfig,
  discovery: DiscoveryResult,
  compilerInputs?: CompilerInputSnapshot,
): PlaneARuntimeResult {
  if (String(config.version === 2 ? config.selectionMode : "") === "qualified-static-v1" && compilerInputs === undefined) {
    throw new Error("SOURCE_SNAPSHOT_REQUIRED: qualified analysis requires retained source and configuration inputs");
  }
  const legacyAnalysis = analyzeRepository(config, discovery.files, compilerInputs);
  return composePlaneARuntime(config, discovery, legacyAnalysis, compilerInputs);
}

export async function analyzePlaneARuntimeAsync(
  config: SemctxConfig,
  discovery: DiscoveryResult,
  workers: IndexWorkerSelection,
  compilerInputs?: CompilerInputSnapshot,
  experimentalRuntime?: ExperimentalTypeScriptRuntime,
): Promise<AsyncPlaneARuntimeResult> {
  const qualified = String(config.version === 2 ? config.selectionMode : "") === "qualified-static-v1";
  if (qualified && compilerInputs === undefined) {
    throw new Error("SOURCE_SNAPSHOT_REQUIRED: qualified analysis requires retained source and configuration inputs");
  }
  const result = await (experimentalRuntime?.analyzer.analyzeRepositoryAsync ?? analyzeRepositoryAsync)(config, discovery.files, workers, compilerInputs);
  if (qualified && experimentalRuntime !== undefined && compilerInputs !== undefined) {
    await experimentalRuntime.bindOwnership(result.analysis, compilerInputs);
  }
  const composed = composePlaneARuntime(config, discovery, result.analysis, compilerInputs, experimentalRuntime);
  if (qualified && experimentalRuntime !== undefined && compilerInputs !== undefined) {
    await experimentalRuntime.revalidate(composed.analysis, compilerInputs);
  }
  return {
    ...composed,
    parallelism: result.parallelism,
  };
}

function composePlaneARuntime(
  config: SemctxConfig,
  discovery: DiscoveryResult,
  legacyAnalysis: AnalysisResult,
  compilerInputs?: CompilerInputSnapshot,
  experimentalRuntime?: ExperimentalTypeScriptRuntime,
): PlaneARuntimeResult {
  const compiler = experimentalRuntime?.analyzer.compiler;
  const typescriptProducer = compiler?.producerIdentity("typescript") ?? TYPESCRIPT_PRODUCER;
  const javascriptProducer = compiler?.producerIdentity("javascript") ?? JAVASCRIPT_PRODUCER;
  const dialectVersion = compiler?.dialectVersion ?? TYPESCRIPT_DIALECT_VERSION;
  const legacySidecar = getPlaneASidecar(legacyAnalysis);
  if (legacySidecar === undefined) {
    throw new Error("TypeScript analysis did not provide its private Plane-A sidecar");
  }

  const repositoryIdentity = repositoryId(config.repositoryRoot);
  const producerConfigurationDigest = digestCanonical(config);
  const factSchemaDigest = config.version === 1
    ? legacySidecar.factSchemaDigest
    : digestCanonical(RUNTIME_FACT_SCHEMA);
  const filesByPath = new Map(discovery.files.map((file) => [file.relPath, file]));
  const selectedAnalyzable = discovery.candidates.filter((candidate) =>
    candidate.selectionDecision === "selected"
    && candidate.analysisOutcome === undefined
    && filesByPath.has(candidate.relPath));
  const forcedOutcomes = new Map<string, DiscoveryLedgerEntry["analysisOutcome"]>();
  const forcedAnalysisReasons = new Map<string, readonly string[]>();
  const legacyFacts = legacySidecar.factBatches.flatMap((batch) => batch.facts);
  const legacyFactsByPath = partitionFacts(legacySidecar.factBatches);
  const repositoryFacts = legacyFacts.filter((fact) =>
    fact.factType === "node"
    && fact.filePath === undefined
    && fact.evidence.length === 0);
  const repositoryFactBatches = legacySidecar.factBatches.filter((batch) =>
    batch.facts.some((fact) => repositoryFacts.includes(fact)));
  if (
    repositoryFacts.length > 0
    && (
      repositoryFactBatches.length !== 1
      || repositoryFactBatches[0]!.facts.some((fact) => !repositoryFacts.includes(fact))
    )
  ) {
    throw new Error("TypeScript repository facts are not isolated in one producer batch");
  }
  let pythonFacts: PythonFacts | undefined;
  if (config.version === 2) {
    const pythonFiles = selectedAnalyzable
      .filter((candidate) => candidate.language === "python")
      .map((candidate) => filesByPath.get(candidate.relPath))
      .filter((file): file is DiscoveredFile => file !== undefined)
      .filter((file) => {
        if (isCanonicalRepositoryRelativePath(file.relPath)) return true;
        forcedOutcomes.set(file.relPath, "failed");
        forcedAnalysisReasons.set(file.relPath, [
          "PRODUCER_FAILED",
          "invalid-repository-relative-path",
        ]);
        return false;
      });
    if (pythonFiles.length > 0) {
      pythonFacts = buildPythonFacts(pythonFiles, repositoryIdentity);
    }
  }

  const rustFiles = selectedAnalyzable.filter((candidate) => candidate.language === "rust")
    .map((candidate) => filesByPath.get(candidate.relPath)!);
  const rustFacts = rustFiles.length === 0 ? undefined : buildRustFacts(rustFiles, repositoryIdentity, config, compilerInputs);
  const perPath: PerPathAnalysis[] = [];
  const localCallReasons = getQualifiedCallIntegrityReasons(legacyAnalysis);
  const workspaceLinks = createWorkspaceLinkResolver();
  for (const candidate of selectedAnalyzable) {
    const file = filesByPath.get(candidate.relPath);
    if (file === undefined) continue;
    if (candidate.language === "rust") {
      if (rustFacts === undefined) throw new Error("Rust analysis missing for selected sources");
      const reasons = rustFacts.reasonsByPath.get(candidate.relPath) ?? [];
      if (rustFacts.failedPaths.has(candidate.relPath)) {
        forcedOutcomes.set(candidate.relPath, "failed");
        forcedAnalysisReasons.set(candidate.relPath, ["PRODUCER_FAILED", ...reasons]);
        continue;
      }
      if (rustFacts.unsupportedPaths.has(candidate.relPath)) {
        forcedOutcomes.set(candidate.relPath, "unsupported");
        forcedAnalysisReasons.set(candidate.relPath, ["RUST_TARGET_WORLD_AMBIGUOUS", ...reasons]);
        continue;
      }
      if (!rustFacts.editionsByPath.has(candidate.relPath)) {
        forcedOutcomes.set(candidate.relPath, "unsupported");
        forcedAnalysisReasons.set(candidate.relPath, ["RUST_CRATE_MEMBERSHIP_UNPROVEN", ...reasons]);
        continue;
      }
      perPath.push({ candidate, file: { ...file, role: rustFacts.testPaths.has(file.relPath) ? "test" : "source" }, producer: RUST_PRODUCER,
        facts: rustFacts.factsByPath.get(candidate.relPath) ?? [], analysisReasons: reasons,
        completenessClaim: "partial", negativeEvidenceEligible: false,
        resolutionSemantics: "rust-source-structure-v1", navigation: rustFacts.navigation });
      continue;
    }
    if (config.version === 2 && candidate.language === "typescript") {
      if (config.selectionMode === "qualified-static-v1" && config.analysisProfile === "public-monorepo-static-v1" && file.role === "migration") {
        forcedOutcomes.set(candidate.relPath, "unsupported");
        forcedAnalysisReasons.set(candidate.relPath, ["SOURCE_MIGRATION_SOURCE_UNSUPPORTED"]);
        continue;
      }
      if (/\.d\.(?:ts|mts|cts)$/.test(file.relPath)) {
        forcedOutcomes.set(candidate.relPath, "unsupported");
        forcedAnalysisReasons.set(candidate.relPath, ["SOURCE_DECLARATION_FILE_UNSUPPORTED"]);
        continue;
      }
      const reasons = experimentalRuntime === undefined
        ? [...inspectSourceParsing(file.absPath, file.content), ...inspectModuleConfiguration(file.absPath, config.repositoryRoot, compilerInputs, undefined, workspaceLinks)]
        : [...experimentalRuntime.sourceParsingReasons(file), ...experimentalRuntime.configurationReasons(file)];
      if (reasons.length > 0) {
        forcedOutcomes.set(candidate.relPath, "failed");
        forcedAnalysisReasons.set(candidate.relPath, ["PRODUCER_FAILED", ...reasons]);
        continue;
      }
    }
    if (candidate.language === "javascript") {
      const diagnostics = (compiler?.inspectJavaScriptSource ?? inspectJavaScriptSource)(file.absPath, file.content, config.repositoryRoot, compilerInputs, workspaceLinks);
      const combinedReasons = [...diagnostics.reasons, ...(localCallReasons.get(candidate.relPath) ?? []), ...(experimentalRuntime?.analysisReasons(file) ?? [])];
      const reasons = experimentalRuntime === undefined ? combinedReasons : [...new Set(combinedReasons)].sort(compareText);
      if (diagnostics.parseFailed) {
        forcedOutcomes.set(candidate.relPath, "failed");
        forcedAnalysisReasons.set(candidate.relPath, ["PRODUCER_FAILED", ...diagnostics.reasons]);
        continue;
      }
      perPath.push({
        candidate, file, producer: javascriptProducer,
        facts: legacyFactsByPath.get(candidate.relPath) ?? [],
        analysisReasons: reasons,
        completenessClaim: reasons.length === 0 ? "producer-declared" : "partial",
        negativeEvidenceEligible: false,
        resolutionSemantics: compiler?.resolutionSemantics("javascript") ?? "javascript-static-esm-v1",
      });
      continue;
    }
    if (candidate.language === "python") {
      if (config.version === 1) continue;
      if (forcedOutcomes.has(candidate.relPath)) {
        continue;
      }
      if (pythonFacts === undefined) {
        throw new Error("Python analysis did not return facts for an admitted scope");
      }
      const reasons = pythonFacts.reasonsByPath.get(candidate.relPath) ?? [];
      perPath.push({
        candidate,
        file,
        producer: PYTHON_PRODUCER,
        facts: pythonFacts.factsByPath.get(candidate.relPath) ?? [],
        analysisReasons: reasons,
        completenessClaim: reasons.length === 0 ? "producer-declared" : "partial",
        negativeEvidenceEligible: false,
        resolutionSemantics: "python-static-local-imports-v1",
      });
      continue;
    }
    if (
      candidate.language === "typescript"
      || candidate.language === "markdown"
      || candidate.language === "sql"
    ) {
      const combinedReasons = [...(localCallReasons.get(candidate.relPath) ?? []), ...(candidate.language === "typescript" ? experimentalRuntime?.analysisReasons(file) ?? [] : [])];
      const analysisReasons = experimentalRuntime === undefined ? combinedReasons : [...new Set(combinedReasons)].sort(compareText);
      perPath.push({
        candidate,
        file,
        producer: candidate.language === "typescript" ? typescriptProducer : TYPESCRIPT_PRODUCER,
        facts: legacyFactsByPath.get(candidate.relPath) ?? [],
        analysisReasons,
        completenessClaim: analysisReasons.length === 0 ? "producer-declared" : "partial",
        negativeEvidenceEligible: false,
        resolutionSemantics: candidate.language === "typescript"
          ? compiler?.resolutionSemantics("typescript") ?? "typescript-static-v1"
          : "structural-source-v1",
      });
    }
  }

  const provisionalArtifacts = mergeWorkspaceArtifacts(
    workspaceArtifacts(legacyAnalysis),
    workspaceArtifactsFromFacts(
      [...(pythonFacts?.factsByPath.values() ?? []), ...(rustFacts === undefined ? []
        : [...rustFacts.factsByPath].filter(([path]) => rustFacts.editionsByPath.has(path)).map(([, facts]) => facts))].flat(),
    ),
  );
  const workspaceProjection = analyzeWorkspaceSync({
    repositoryRoot: config.repositoryRoot,
    cargo: config.version === 2 && config.languages.rust === "on",
    repositoryId: repositoryIdentity,
    artifacts: provisionalArtifacts,
    excludePath: createDiscoveryPathExclusion(config),
    ...(compilerInputs === undefined ? {} : { manifestContents: compilerInputs }),
  });
  const workspaceUnitByPath = workspaceUnitsByPath(
    workspaceProjection,
    provisionalArtifacts,
  );

  const capabilityProfiles: CapabilityProfile[] = [];
  const factBatches: FactBatchV1[] = [];
  const producerResults: ProducerResult[] = [];
  const completedByPath = new Map<string, {
    scope: ArtifactScope;
    producer: ProducerIdentity;
  }>();

  const repositoryBatchIds = new Set(
    repositoryFactBatches.map((batch) => batch.batchId),
  );
  const repositoryProfileIds = new Set(
    repositoryFactBatches.flatMap((batch) => batch.capabilityProfileIds),
  );
  capabilityProfiles.push(...legacySidecar.capabilityProfiles.filter((profile) =>
    repositoryProfileIds.has(profile.profileId)));
  factBatches.push(...repositoryFactBatches);
  producerResults.push(...legacySidecar.producerResults.filter((result) =>
    repositoryBatchIds.has(result.factBatchId)));

  const failedProducerByPath = new Map<string, ProducerIdentity>();
  for (const candidate of discovery.candidates) {
    if (candidate.selectionDecision !== "selected"
      || (candidate.analysisOutcome !== "failed" && !(candidate.language === "rust" && forcedOutcomes.get(candidate.relPath) === "failed"))) continue;
    const producer = candidate.language === "python" ? PYTHON_PRODUCER
      : candidate.language === "javascript" ? javascriptProducer
      : candidate.language === "rust" ? RUST_PRODUCER : typescriptProducer;
    const rawFile = filesByPath.get(candidate.relPath);
    const scopeFile = rawFile !== undefined && candidate.language === "rust" && rustFacts !== undefined
      ? { ...rawFile, role: rustFacts.testPaths.has(rawFile.relPath) ? "test" as const : "source" as const }
      : rawFile;
    const scope = scopeForCandidate(
      repositoryIdentity,
      candidate,
      scopeFile,
      workspaceUnitByPath.get(candidate.relPath),
      rustFacts?.editionsByPath.get(candidate.relPath),
      dialectVersion,
    );
    const failureId = digestCanonical({
      status: "failed",
      producer,
      scope,
      reason: candidate.reason,
      producerConfigurationDigest,
      factSchemaDigest,
    });
    producerResults.push({
      resultId: failureId,
      status: "failed",
      producer,
      scope,
      factBatchId: failureId,
    });
    failedProducerByPath.set(candidate.relPath, producer);
  }

  const orderedPerPath = [...perPath].sort((left, right) =>
    compareText(left.candidate.relPath, right.candidate.relPath));
  for (const item of orderedPerPath) {
    const scope = scopeForCandidate(
      repositoryIdentity,
      item.candidate,
      item.file,
      workspaceUnitByPath.get(item.candidate.relPath),
      rustFacts?.editionsByPath.get(item.candidate.relPath),
      dialectVersion,
    );
    const facts = canonicalizeFacts(item.facts);
    const factKinds = [...new Set(facts.map((fact) => fact.kind))].sort(compareText);
    const profiles = factKinds.map((factKind): CapabilityProfile => {
      const profileId = digestCanonical({
        factKind,
        scope,
        producer: item.producer,
        producerConfigurationDigest,
        factSchemaDigest,
      });
      return {
        profileId,
        factKind,
        scope,
        producer: item.producer,
        producerConfigurationDigest,
        factSchemaDigest,
        evidenceContract: "source-lines-v1",
        resolutionSemantics: item.candidate.language === "rust" && factKind === "imports"
          ? "rust-module-imports-partial-v1"
          : item.navigation && ["calls", "references", "tested_by", "covers"].includes(factKind)
            ? "rust-navigation-test-v1" : item.resolutionSemantics,
        soundnessClaim: "best-effort-static",
        completenessClaim: item.completenessClaim,
        negativeEvidenceEligible: item.negativeEvidenceEligible,
        label: item.analysisReasons.length === 0 ? "structural" : "partial",
      };
    });
    const sourceDigest = scope.sourceStateDigest;
    const batchId = digestCanonical({
      scope,
      producer: item.producer,
      producerConfigurationDigest,
      factSchemaDigest,
      facts,
    });
    const batch: FactBatchV1 = {
      schemaVersion: 1,
      batchId,
      scope,
      producer: item.producer,
      producerConfigurationDigest,
      factSchemaDigest,
      sourceDigest,
      factKinds,
      capabilityProfileIds: profiles.map((profile) => profile.profileId),
      evidenceContract: "source-lines-v1",
      facts,
    };
    const result: ProducerResult = {
      resultId: digestCanonical({
        batchId,
        sourceDigest,
        producerConfigurationDigest,
        factSchemaDigest,
      }),
      status: "completed",
      producer: item.producer,
      scope,
      factBatchId: batchId,
    };
    capabilityProfiles.push(...profiles);
    factBatches.push(batch);
    producerResults.push(result);
    completedByPath.set(item.candidate.relPath, { scope, producer: item.producer });
  }

  const discoveryLedger = discovery.candidates
    .map((candidate): DiscoveryLedgerEntry => {
      const completed = completedByPath.get(candidate.relPath);
      const outcome = forcedOutcomes.get(candidate.relPath)
        ?? candidate.analysisOutcome
        ?? (completed === undefined ? "failed" : "analyzed");
      const analysisReasons = outcome === "analyzed"
        ? perPath.find((item) => item.candidate.relPath === candidate.relPath)?.analysisReasons ?? []
        : forcedAnalysisReasons.get(candidate.relPath) ?? (outcome === "failed"
          ? ["PRODUCER_FAILED", candidate.reason] : [candidate.reason]);
      const selectedProducer = completed?.producer ?? failedProducerByPath.get(candidate.relPath);
      const rawFile = filesByPath.get(candidate.relPath);
      const ledgerFile = rawFile !== undefined && candidate.language === "rust" && rustFacts !== undefined
        ? { ...rawFile, role: rustFacts.testPaths.has(rawFile.relPath) ? "test" as const : "source" as const }
        : rawFile;
      return normalizeDiscoveryLedgerEntry({
        candidateIdentity: `${candidate.language}:${candidate.relPath}`,
        scope: scopeForCandidate(
          repositoryIdentity,
          candidate,
          ledgerFile,
          workspaceUnitByPath.get(candidate.relPath),
          rustFacts?.editionsByPath.get(candidate.relPath),
          dialectVersion,
        ),
        selectionDecision: candidate.selectionDecision,
        analysisOutcome: outcome,
        selectionReasons: candidate.reason === "SELECTED" ? [] : [candidate.reason],
        analysisReasons,
        ...(selectedProducer === undefined ? {} : { selectedProducer }),
      });
    })
    .sort((left, right) => compareText(left.candidateIdentity, right.candidateIdentity));

  const assembled = config.version === 1
    ? legacyAnalysis
    : extendLegacyAnalysis(
        legacyAnalysis,
        factBatches
          .filter((batch) => batch.producer.identity === PYTHON_PRODUCER.identity || batch.producer.identity === RUST_PRODUCER.identity)
          .flatMap((batch) => batch.facts),
        discovery.files.map((file) => file.relPath),
      );
  const analysis: AnalysisResult = assembled;
  const selectedPaths = discovery.candidates
    .filter((candidate) => candidate.selectionDecision === "selected")
    .map((candidate) => candidate.relPath)
    .sort(compareText);
  const sourceDigest = digestCanonical(discovery.files
    .map(sourceInput)
    .sort((left, right) => compareText(left.relPath, right.relPath)));
  const sidecar: PlaneASidecarV1 = {
    schemaVersion: 1,
    scope: {
      repositoryIdentity,
      sourceStateDigest: sourceDigest,
      selectedPathSetDigest: digestCanonical(selectedPaths),
      selectedPaths,
      language: "repository",
    },
    producerConfigurationDigest,
    factSchemaDigest,
    sourceDigest,
    capabilityProfiles: capabilityProfiles.sort((left, right) =>
      compareText(left.profileId, right.profileId)),
    discoveryLedger,
    producerResults: producerResults.sort((left, right) =>
      compareText(left.resultId, right.resultId)),
    factBatches: factBatches.sort((left, right) => compareText(left.batchId, right.batchId)),
  };
  attachPlaneASidecar(analysis, sidecar);

  return { analysis, sidecar, discoveryLedger, workspaceProjection };
}

/**
 * Assign the canonical symbol id each Python declaration is addressable by.
 *
 * Python has no overload-signature concept in this analyzer — every `def`/`class` carries a full
 * body — so, unlike `ts-analyzer/symbol-grouping.ts`'s overload sets, there is no case where two
 * declarations under one (kind, relPath, scope, name) key legitimately fold into one logical
 * symbol. A redefinition (conditional `def`, re-decoration, shadowing) is therefore always a
 * genuine structural collision: every member gets an ordinal-suffixed id and none keeps the bare,
 * addressable coordinate — the same doctrine `groupSymbols` applies to TypeScript homonyms.
 */
function groupPythonSymbolIds(symbols: readonly PythonSymbol[]): Map<PythonSymbol, string> {
  const groups = new Map<string, PythonSymbol[]>();
  for (const symbol of symbols) {
    const key = [symbol.kind, symbol.relPath, symbol.scope.join("."), symbol.name].join("\0");
    const bucket = groups.get(key);
    if (bucket === undefined) groups.set(key, [symbol]);
    else bucket.push(symbol);
  }
  const idBySymbol = new Map<PythonSymbol, string>();
  for (const members of groups.values()) {
    const first = members[0]!;
    const baseId = symbolId(first.kind, first.relPath, first.name, first.scope);
    if (members.length === 1) {
      idBySymbol.set(first, baseId);
      continue;
    }
    [...members]
      .sort((left, right) => left.range.startOffset - right.range.startOffset)
      .forEach((member, index) => idBySymbol.set(member, `${baseId}#${index + 1}`));
  }
  return idBySymbol;
}

function buildPythonFacts(
  files: readonly DiscoveredFile[],
  repositoryIdentity: string,
): PythonFacts {
  const extraction = extractPython(files.map((file) => ({
    relPath: file.relPath,
    source: file.content,
  })));
  const builder = new DeterministicGraphAssembler(files.map((file) => file.relPath));
  const filesByPath = new Map(files.map((file) => [file.relPath, file]));
  const moduleIds = new Map<string, string>();

  for (const module of extraction.modules) {
    const file = filesByPath.get(module.relPath);
    if (file === undefined) continue;
    const id = file.role === "test" ? testId(file.relPath) : moduleId(file.relPath);
    moduleIds.set(file.relPath, id);
    const sourceKind = file.role === "test" ? "test" : "code";
    const evidence: EvidenceRef[] = [{ filePath: file.relPath, sourceKind }];
    builder.node({
      id,
      kind: file.role === "test" ? "test" : "module",
      name: basename(file.relPath),
      filePath: file.relPath,
      evidence,
    });
    builder.edge("belongs_to", id, repositoryIdentity, evidence);
  }

  const symbolIds = groupPythonSymbolIds(extraction.symbols);
  const markerDeclarations: MarkerDeclaration[] = [];
  for (const symbol of extraction.symbols) {
    const ownerId = moduleIds.get(symbol.relPath);
    if (ownerId === undefined) continue;
    const file = filesByPath.get(symbol.relPath);
    const sourceKind = file?.role === "test" ? "test" : "code";
    const evidence: EvidenceRef[] = [{
      filePath: symbol.relPath,
      startLine: symbol.range.startLine,
      endLine: symbol.range.endLine,
      sourceKind,
    }];
    const tags = symbol.markers
      .filter((marker) => marker.tag === "tag")
      .map((marker) => marker.slug)
      .sort(compareText);
    const boundedContext = symbol.markers.find((marker) =>
      marker.tag === "boundedContext")?.slug;
    const id = symbolIds.get(symbol)!;
    builder.node({
      id,
      kind: symbol.kind,
      name: symbol.name,
      filePath: symbol.relPath,
      ...(boundedContext === undefined ? {} : { boundedContext }),
      evidence,
      tags,
      metadata: symbol.scope.length > 0 ? { scope: symbol.scope.join(".") } : {},
    });
    builder.edge("declares", ownerId, id, evidence);
    for (const marker of symbol.markers) {
      markerDeclarations.push({
        tag: marker.tag,
        slug: marker.slug,
        ...(marker.statement !== undefined ? { statement: marker.statement } : {}),
        relPath: symbol.relPath,
        startLine: symbol.range.startLine,
      });
      addPythonMarker(builder, marker, id, evidence);
    }
  }
  // Composed across every Python declaration before any fact leaves this producer's scope, so a
  // slug redeclared with a different statement in two Python files degrades here — the same
  // doctrine `assembleRepository` applies for TypeScript, applied to the second-language vertical.
  const pythonMarkerDivergences = detectMarkerDivergence(markerDeclarations);

  const unresolvedByPath = new Map<string, string[]>();
  const resolvedImportEdges: ImportEdgeOccurrence[] = [];
  for (const item of extraction.imports) {
    const fromId = moduleIds.get(item.fromRelPath);
    if (fromId === undefined) continue;
    const targetPath = resolvePythonImport(item, [...moduleIds.keys()]);
    if (targetPath === undefined) {
      pushReason(
        unresolvedByPath,
        item.fromRelPath,
        `unresolved-import:${item.range.startLine}:${importDescriptor(item)}`,
      );
      continue;
    }
    const toId = moduleIds.get(targetPath);
    if (toId === undefined || toId === fromId) continue;
    const evidence: EvidenceRef = {
      filePath: item.fromRelPath,
      startLine: item.range.startLine,
      endLine: item.range.endLine,
      sourceKind: filesByPath.get(item.fromRelPath)?.role === "test" ? "test" : "code",
    };
    resolvedImportEdges.push({
      from: fromId,
      to: toId,
      evidence: [evidence],
      specifier: importDescriptor(item),
    });
  }
  addAggregatedImportEdges(builder, resolvedImportEdges);

  const factsByPath = new Map<string, PlaneAFact[]>();
  for (const fact of degradeDivergentPlaneAFacts(builder.facts(), pythonMarkerDivergences)) {
    const path = fact.factType === "node"
      ? fact.filePath ?? fact.evidence[0]?.filePath
      : fact.evidence[0]?.filePath;
    if (path === undefined) continue;
    const group = factsByPath.get(path) ?? [];
    group.push(fact);
    factsByPath.set(path, group);
  }

  const reasonsByPath = limitationReasons(extraction, unresolvedByPath);
  return { factsByPath, reasonsByPath };
}

function addPythonMarker(
  builder: DeterministicGraphAssembler,
  marker: PythonMarker,
  symbolNodeId: string,
  evidence: readonly EvidenceRef[],
): void {
  if (marker.tag === "tag") return;
  const metadata: Readonly<Record<string, string>> =
    marker.statement === undefined ? {} : { statement: marker.statement };
  if (marker.tag === "capability") {
    const id = capabilityId(marker.slug);
    builder.node({ id, kind: "capability", name: marker.slug, evidence, tags: ["from-code"], metadata });
    builder.edge("implements_capability", symbolNodeId, id, evidence);
  } else if (marker.tag === "invariant") {
    const id = invariantId(marker.slug);
    builder.node({ id, kind: "invariant", name: marker.slug, evidence, tags: ["from-code"], metadata });
    builder.edge("constrained_by", symbolNodeId, id, evidence);
  } else if (marker.tag === "contract") {
    const id = contractId(marker.slug);
    builder.node({ id, kind: "contract", name: marker.slug, evidence, tags: ["from-code"], metadata });
    builder.edge("declares", symbolNodeId, id, evidence);
  } else if (marker.tag === "risk") {
    const id = riskId(marker.slug);
    builder.node({ id, kind: "risk", name: marker.slug, evidence, tags: ["from-code"], metadata });
    builder.edge("related_to", symbolNodeId, id, evidence);
  } else {
    const id = boundedContextId(marker.slug);
    builder.node({ id, kind: "bounded_context", name: marker.slug, evidence });
    builder.edge("belongs_to", symbolNodeId, id, evidence);
  }
}

function resolvePythonImport(
  item: PythonImport,
  paths: readonly string[],
): string | undefined {
  const targetNames: string[] = [];
  if (item.relativeLevel > 0) {
    const importerModule = pythonModuleName(item.fromRelPath);
    const importerPackage = item.fromRelPath.endsWith("/__init__.py")
      ? importerModule
      : importerModule.split(".").slice(0, -1).join(".");
    const packageParts = importerPackage.split(".").filter(Boolean);
    const retained = packageParts.slice(0, Math.max(0, packageParts.length - item.relativeLevel + 1));
    if (item.module !== undefined) {
      targetNames.push([...retained, item.module].filter(Boolean).join("."));
    } else {
      for (const name of item.names) {
        if (name.name !== "*") targetNames.push([...retained, name.name].join("."));
      }
    }
  } else if (item.module !== undefined) {
    targetNames.push(item.module);
  }

  const matches = new Set<string>();
  for (const target of targetNames) {
    for (const path of paths) {
      const module = pythonModuleName(path);
      if (module === target) matches.add(path);
    }
  }
  return matches.size === 1 ? [...matches][0] : undefined;
}

function pythonModuleName(relPath: string): string {
  return relPath
    .replace(/\.py$/u, "")
    .replace(/\/__init__$/u, "")
    .replaceAll("/", ".");
}

function importDescriptor(item: PythonImport): string {
  const prefix = ".".repeat(item.relativeLevel);
  const module = item.module ?? "";
  return `${prefix}${module}:${item.names.map((name) => name.name).join(",")}`;
}

function limitationReasons(
  extraction: PythonExtraction,
  additional: ReadonlyMap<string, readonly string[]>,
): ReadonlyMap<string, readonly string[]> {
  const result = new Map<string, string[]>();
  for (const limitation of extraction.limitations) {
    pushReason(result, limitation.relPath, limitationReason(limitation));
  }
  for (const [path, reasons] of additional) {
    for (const reason of reasons) pushReason(result, path, reason);
  }
  for (const [path, reasons] of result) {
    result.set(path, [...new Set(reasons)].sort(compareText));
  }
  return result;
}

function limitationReason(limitation: PythonLimitation): string {
  return `${limitation.kind}:${limitation.range.startLine}:${limitation.detail}`;
}

function pushReason(map: Map<string, string[]>, path: string, reason: string): void {
  const reasons = map.get(path) ?? [];
  reasons.push(reason);
  map.set(path, reasons);
}

function partitionFacts(
  batches: readonly FactBatchV1[],
): ReadonlyMap<string, readonly PlaneAFact[]> {
  const result = new Map<string, PlaneAFact[]>();
  for (const fact of batches.flatMap((batch) => batch.facts)) {
    const path = fact.factType === "node"
      ? fact.filePath ?? fact.evidence[0]?.filePath
      : fact.evidence[0]?.filePath;
    if (path === undefined) continue;
    const group = result.get(path) ?? [];
    group.push(fact);
    result.set(path, group);
  }
  return result;
}

function scopeForCandidate(
  repositoryIdentity: string,
  candidate: DiscoveryCandidate,
  file: DiscoveredFile | undefined,
  workspaceUnitId: string | undefined,
  rustEdition?: string,
  typescriptDialectVersion = TYPESCRIPT_DIALECT_VERSION,
): ArtifactScope {
  const selectedPaths = [candidate.relPath];
  return {
    repositoryIdentity,
    sourceStateDigest: digestCanonical(file === undefined ? candidate : sourceInput(file)),
    selectedPathSetDigest: digestCanonical(selectedPaths),
    selectedPaths,
    ...(workspaceUnitId === undefined ? {} : { workspaceUnitId }),
    language: candidate.language,
    ...(candidate.language === "typescript" || candidate.language === "javascript"
      ? { dialectVersion: typescriptDialectVersion }
      : {}),
    ...(candidate.language === "python" ? { dialectVersion: "<=3.12" } : {}),
    ...(candidate.language === "rust" && rustEdition !== undefined ? { dialectVersion: rustEdition } : {}),
  };
}

function sourceInput(file: DiscoveredFile) {
  return {
    relPath: file.relPath,
    role: file.role,
    language: file.language ?? null,
    content: canonicalSourceText(file.content),
  };
}

function workspaceArtifacts(analysis: AnalysisResult): WorkspaceArtifact[] {
  const artifacts = new Map<string, WorkspaceArtifact>();
  for (const node of analysis.graph.nodes) {
    if (
      node.filePath === undefined
      || (
        node.kind !== "module"
        && node.kind !== "test"
        && node.kind !== "document"
        && node.kind !== "migration"
      )
    ) continue;
    artifacts.set(node.id, {
      id: node.id,
      kind: node.kind,
      filePath: node.filePath,
    });
  }
  return [...artifacts.values()].sort((left, right) => compareText(left.id, right.id));
}

function workspaceArtifactsFromFacts(facts: readonly PlaneAFact[]): WorkspaceArtifact[] {
  const artifacts = new Map<string, WorkspaceArtifact>();
  for (const fact of facts) {
    if (
      fact.factType !== "node"
      || fact.filePath === undefined
      || (
        fact.kind !== "module"
        && fact.kind !== "test"
        && fact.kind !== "document"
        && fact.kind !== "migration"
      )
    ) continue;
    artifacts.set(fact.id, {
      id: fact.id,
      kind: fact.kind,
      filePath: fact.filePath,
    });
  }
  return [...artifacts.values()].sort((left, right) => compareText(left.id, right.id));
}

function mergeWorkspaceArtifacts(
  ...groups: readonly WorkspaceArtifact[][]
): WorkspaceArtifact[] {
  const artifacts = new Map<string, WorkspaceArtifact>();
  for (const artifact of groups.flat()) artifacts.set(artifact.id, artifact);
  return [...artifacts.values()].sort((left, right) => compareText(left.id, right.id));
}

function workspaceUnitsByPath(
  projection: WorkspaceProjection,
  artifacts: readonly WorkspaceArtifact[],
): ReadonlyMap<string, string> {
  const pathById = new Map(artifacts.map((artifact) => [artifact.id, artifact.filePath]));
  const result = new Map<string, string>();
  for (const edge of projection.edges) {
    if (edge.kind !== "contained_in_workspace") continue;
    const path = pathById.get(edge.from);
    if (path !== undefined) result.set(path, edge.to);
  }
  return result;
}

function compareFacts(left: PlaneAFact, right: PlaneAFact): number {
  const leftIdentity = left.factType === "node"
    ? left.id
    : `${left.kind}:${left.from}:${left.to}`;
  const rightIdentity = right.factType === "node"
    ? right.id
    : `${right.kind}:${right.from}:${right.to}`;
  return compareText(leftIdentity, rightIdentity)
    || compareText(digestCanonical({ ...left, ordinal: 0 }), digestCanonical({ ...right, ordinal: 0 }));
}

function canonicalizeFacts(facts: readonly PlaneAFact[]): PlaneAFact[] {
  return [...facts]
    .sort(compareFacts)
    .map((fact, ordinal) => ({ ...fact, ordinal }));
}

/**
 * Compatibility projector: retain every existing TypeScript/document/migration byte and append
 * only second-language facts through the validating assembler.
 */
function extendLegacyAnalysis(
  legacy: AnalysisResult,
  additionalFacts: readonly PlaneAFact[],
  selectedPaths: readonly string[],
): AnalysisResult {
  if (additionalFacts.length === 0) return legacy;
  const assembler = new DeterministicGraphAssembler(selectedPaths);
  let ordinal = 0;
  for (const node of legacy.graph.nodes) {
    assembler.addFact({
      factType: "node",
      ordinal: ordinal++,
      id: node.id,
      kind: node.kind,
      name: node.name,
      ...(node.filePath === undefined ? {} : { filePath: node.filePath }),
      ...(node.boundedContext === undefined ? {} : { boundedContext: node.boundedContext }),
      ...(node.exported === undefined ? {} : { exported: node.exported }),
      evidence: node.evidence,
      tags: node.tags,
      metadata: node.metadata,
    });
  }
  for (const edge of legacy.graph.edges) {
    // Every edge still in the legacy graph resolved on both endpoints, so re-feeding it as derived
    // cannot turn a resolved reference into a fatal one: extension only ever adds nodes.
    assembler.addFact({
      factType: "edge",
      ordinal: ordinal++,
      kind: edge.kind,
      from: edge.from,
      to: edge.to,
      evidence: edge.evidence,
      metadata: edge.metadata,
    });
  }
  for (const fact of canonicalizeFacts(additionalFacts)) {
    assembler.addFact({ ...fact, ordinal: ordinal++ });
  }
  const assembled = assembler.build();
  // Both producers' facts just passed through one assembler: a node id that received more than one
  // distinct statement disagrees across producers even though each side, alone, looked consistent.
  degradeComposedStatementConflicts(assembled.graph.nodes, assembler.statementSightingsByNodeId());
  const legacyNodes = new Map(legacy.graph.nodes.map((node) => [node.id, node]));
  const legacyEdges = new Map(legacy.graph.edges.map((edge) => [edge.id, edge]));
  return {
    graph: {
      nodes: assembled.graph.nodes.map((node) => {
        const original = legacyNodes.get(node.id);
        return original === undefined
          ? node
          : {
              ...original,
              evidence: node.evidence,
              tags: node.tags,
              metadata: node.metadata,
              ...(node.boundedContext === undefined
                ? {}
                : { boundedContext: node.boundedContext }),
              ...(node.exported === undefined ? {} : { exported: node.exported }),
            };
      }),
      edges: assembled.graph.edges.map((edge) => {
        const original = legacyEdges.get(edge.id);
        return original === undefined
          ? edge
          : {
              ...original,
              evidence: edge.evidence,
              metadata: edge.metadata,
            };
      }),
    },
    evidence: assembled.evidence,
    // The legacy pass already removed its unresolved edges from `legacy.graph`, so this assembler
    // never sees them and cannot re-derive them. Carrying the legacy diagnostics forward is the
    // only thing that keeps a second language from erasing the first one's gaps.
    unresolvedReferences: mergeUnresolvedReferences(
      legacy.unresolvedReferences,
      assembled.unresolvedReferences,
    ),
  };
}

/** Union by edge identity, deterministically ordered. Both passes describe the same repository, so
 *  the same authored reference reported twice is one gap, not two. */
export function mergeUnresolvedReferences(
  ...groups: readonly (readonly UnresolvedReference[])[]
): UnresolvedReference[] {
  const byEdgeId = new Map<string, UnresolvedReference>();
  for (const group of groups) {
    for (const reference of group) {
      if (!byEdgeId.has(reference.edgeId)) byEdgeId.set(reference.edgeId, reference);
    }
  }
  return [...byEdgeId.values()].sort((left, right) => compareText(left.edgeId, right.edgeId));
}

function compareText(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

function isCanonicalRepositoryRelativePath(path: string): boolean {
  if (
    path.length === 0
    || path.includes("\\")
    || path.startsWith("/")
    || /^[A-Za-z]:/u.test(path)
  ) {
    return false;
  }
  return path.split("/").every((part) =>
    part.length > 0 && part !== "." && part !== "..");
}
