import { z } from "zod";

export const NodeKindValues = [
  "repository",
  "package",
  "module",
  "symbol",
  "type",
  "function",
  "class",
  "interface",
  "enum",
  "test",
  "migration",
  "document",
  "contract",
  "invariant",
  "capability",
  "bounded_context",
  "decision",
  "risk",
  "external_integration",
] as const;
export const NodeKindSchema = z.enum(NodeKindValues);

export const EdgeKindValues = [
  "imports",
  "exports",
  "calls",
  "references",
  "extends",
  "implements",
  "declares",
  "tested_by",
  "covers",
  "depends_on",
  "belongs_to",
  "implements_capability",
  "constrained_by",
  "verifies",
  "documents",
  "decides",
  "changes",
  "contradicts",
  "related_to",
] as const;
export const EdgeKindSchema = z.enum(EdgeKindValues);

export const EvidenceSourceKindValues = [
  "code",
  "test",
  "document",
  "git",
  "runtime",
  "manual",
] as const;
export const EvidenceSourceKindSchema = z.enum(EvidenceSourceKindValues);

export const ClaimKindSchema = z.enum([
  "contract",
  "invariant",
  "decision",
  "capability",
  "behavior",
  "risk",
  "ownership",
  "deprecation",
  "assumption",
]);

export const VerificationStatusSchema = z.enum([
  "unverified",
  "inferred",
  "documented",
  "tested",
  "statically_verified",
  "runtime_verified",
  "contradicted",
  "deprecated",
]);

export const QuestionKindSchema = z.enum([
  "public_api",
  "persistence",
  "business_rule",
  "runtime_behavior",
  "historical_reason",
  "style",
  "security",
]);
