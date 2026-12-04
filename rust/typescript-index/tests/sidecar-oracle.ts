import { digestCanonical, type ArtifactScope, type PlaneASidecarV1, type ProducerIdentity } from "../../../packages/plane-a-internal/src/index";

export function referenceSidecarForNativeCoordinates(
  reference: PlaneASidecarV1,
  producer: ProducerIdentity,
  dialectVersion: string,
): PlaneASidecarV1 {
  const scopeWithNativeDialect = (scope: ArtifactScope): ArtifactScope =>
    scope.language === "typescript" || scope.language === "javascript" ? { ...scope, dialectVersion } : scope;
  const scopeOrder = <Row>(rows: Row[], id: (row: Row) => string): Row[] => rows.sort((a, b) => id(a) < id(b) ? -1 : id(a) > id(b) ? 1 : 0);
  const producerConfigurationDigest = reference.producerConfigurationDigest;
  const factSchemaDigest = reference.factSchemaDigest;
  const profileIds = new Map<string, string>();
  const capabilityProfiles = reference.capabilityProfiles.map(profile => {
    const scope = scopeWithNativeDialect(profile.scope);
    const profileId = scope.language === "typescript"
      ? digestCanonical({ factKind: profile.factKind, scope, producer, producerConfigurationDigest, factSchemaDigest })
      : profile.profileId;
    profileIds.set(profile.profileId, profileId);
    return {
      ...profile,
      scope,
      producer,
      profileId,
      resolutionSemantics: scope.language === "typescript" ? "typescript-static-r0-v1" : profile.resolutionSemantics,
    };
  });
  const batchIds = new Map<string, string>();
  const factBatches = reference.factBatches.map(batch => {
    const scope = scopeWithNativeDialect(batch.scope);
    const batchId = digestCanonical({ scope, producer, producerConfigurationDigest, factSchemaDigest, facts: batch.facts });
    batchIds.set(batch.batchId, batchId);
    return { ...batch, scope, producer, batchId, capabilityProfileIds: batch.capabilityProfileIds.map(id => profileIds.get(id)!) };
  });
  const producerResults = reference.producerResults.map(result => {
    const factBatchId = batchIds.get(result.factBatchId)!;
    const scope = scopeWithNativeDialect(result.scope);
    const resultId = digestCanonical({ batchId: factBatchId, sourceDigest: scope.sourceStateDigest, producerConfigurationDigest, factSchemaDigest });
    return { ...result, scope, producer, resultId, factBatchId };
  });
  const discoveryLedger = reference.discoveryLedger.map(entry => ({
    ...entry,
    scope: scopeWithNativeDialect(entry.scope),
    ...(entry.selectedProducer === undefined ? {} : { selectedProducer: producer }),
  }));
  return {
    ...reference,
    capabilityProfiles: scopeOrder(capabilityProfiles, profile => profile.profileId),
    factBatches: scopeOrder(factBatches, batch => batch.batchId),
    producerResults: scopeOrder(producerResults, result => result.resultId),
    discoveryLedger,
  };
}
