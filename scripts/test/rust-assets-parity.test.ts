import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { QUALIFIED_ANALYZER_IDENTITY } from "../../packages/app-services/src/analyzer-identity-generated";
import {
  CONTROL_EXPLORER_HTML,
  CONTROL_EXPLORER_RESOURCE_MIME,
  CONTROL_EXPLORER_RESOURCE_URI,
} from "../../packages/mcp-server/src/control-explorer-app";
import { SCHEMA_SQL, SCHEMA_VERSION } from "../../packages/repository-store/src/schema";
import { generatedRustAnalyzerIdentity } from "../analyzer-identity";

const REPO_ROOT = resolve(import.meta.dir, "../..");

function readUtf8(relPath: string): string {
  return readFileSync(resolve(REPO_ROOT, relPath), "utf8");
}

function readJson<T>(relPath: string): T {
  return JSON.parse(readUtf8(relPath)) as T;
}

interface PackageManifest {
  readonly name: string;
  readonly version: string;
  readonly dependencies?: Readonly<Record<string, string>>;
}

interface ProductVersionsAsset {
  readonly schemaVersion: number;
  readonly cli: { readonly name: string; readonly version: string };
  readonly appServices: { readonly name: string; readonly version: string };
  readonly mcpServer: { readonly name: string; readonly version: string };
  readonly tsAnalyzer: { readonly name: string; readonly version: string; readonly typescriptVersion: string };
  readonly pythonAnalyzer: { readonly name: string; readonly version: string };
}

interface AnalyzerIdentityAsset {
  readonly schemaVersion: number;
  readonly profile: string;
  readonly engine: string;
  readonly digest: string;
}

describe("rust/assets parity with monorepo sources", () => {
  const mirroredFiles: readonly [string, string][] = [
    ["rust/assets/cli-help.json", "apps/cli/src/help.json"],
    ["rust/assets/config-defaults-v1.json", "packages/core/src/config-defaults-v1.json"],
    ["rust/assets/scaffold-files.json", "packages/semantic-engine/src/scaffold-files.json"],
    ["rust/assets/host-compatibility.json", "compatibility.json"],
  ];

  for (const [assetPath, sourcePath] of mirroredFiles) {
    test(`${assetPath} matches ${sourcePath} byte-for-byte in canonical LF`, () => {
      const assetBytes = readFileSync(resolve(REPO_ROOT, assetPath));
      const sourceBytes = readFileSync(resolve(REPO_ROOT, sourcePath));
      expect(assetBytes.includes("\r\n")).toBe(false);
      expect(assetBytes.equals(sourceBytes)).toBe(true);
      expect(JSON.parse(assetBytes.toString("utf8"))).toEqual(JSON.parse(sourceBytes.toString("utf8")));
    });
  }

  test("rust/assets/product-versions.json matches workspace package manifests", () => {
    const raw = readFileSync(resolve(REPO_ROOT, "rust/assets/product-versions.json"));
    expect(raw.includes("\r\n")).toBe(false);
    const asset = JSON.parse(raw.toString("utf8")) as ProductVersionsAsset;
    const cli = readJson<PackageManifest>("apps/cli/package.json");
    const appServices = readJson<PackageManifest>("packages/app-services/package.json");
    const mcpServer = readJson<PackageManifest>("packages/mcp-server/package.json");
    const tsAnalyzer = readJson<PackageManifest>("packages/ts-analyzer/package.json");
    const pythonAnalyzer = readJson<PackageManifest>("packages/python-analyzer/package.json");

    expect(asset).toEqual({
      schemaVersion: 1,
      cli: { name: cli.name, version: cli.version },
      appServices: { name: appServices.name, version: appServices.version },
      mcpServer: { name: mcpServer.name, version: mcpServer.version },
      tsAnalyzer: {
        name: tsAnalyzer.name,
        version: tsAnalyzer.version,
        typescriptVersion: tsAnalyzer.dependencies?.typescript ?? "",
      },
      pythonAnalyzer: { name: pythonAnalyzer.name, version: pythonAnalyzer.version },
    });
  });

  test("rust/assets/analyzer-identity.json matches generated TS identity and generator output", () => {
    const raw = readFileSync(resolve(REPO_ROOT, "rust/assets/analyzer-identity.json"));
    expect(raw.includes("\r\n")).toBe(false);
    const text = raw.toString("utf8");
    expect(text).toBe(generatedRustAnalyzerIdentity(REPO_ROOT));

    const asset = JSON.parse(text) as AnalyzerIdentityAsset;
    expect(asset).toEqual({
      schemaVersion: 1,
      profile: "public-monorepo-static-v1",
      engine: "legacy-ts-companion",
      digest: QUALIFIED_ANALYZER_IDENTITY,
    });
    expect(asset.digest).toMatch(/^sha256:[0-9a-f]{64}$/);
    expect(asset.digest).not.toBe("sha256:0000000000000000000000000000000000000000000000000000000000000000");
  });

  test("rust/assets/repository-store-schema.* matches packages/repository-store/src/schema.ts", () => {
    const versionBytes = readFileSync(resolve(REPO_ROOT, "rust/assets/repository-store-schema-version.txt"));
    expect(versionBytes.includes("\r\n")).toBe(false);
    expect(versionBytes.toString("utf8")).toBe(`${SCHEMA_VERSION}\n`);

    const sqlBytes = readFileSync(resolve(REPO_ROOT, "rust/assets/repository-store-schema.sql"));
    expect(sqlBytes.includes("\r\n")).toBe(false);
    expect(sqlBytes.toString("utf8")).toBe(SCHEMA_SQL);
  });

  test("rust/assets/control-explorer-app.* matches packages/mcp-server/src/control-explorer-app.ts", () => {
    const metaBytes = readFileSync(resolve(REPO_ROOT, "rust/assets/control-explorer-app.meta"));
    expect(metaBytes.includes("\r\n")).toBe(false);
    expect(metaBytes.toString("utf8")).toBe(
      `uri=${CONTROL_EXPLORER_RESOURCE_URI}\nmimeType=${CONTROL_EXPLORER_RESOURCE_MIME}\n`,
    );

    const htmlBytes = readFileSync(resolve(REPO_ROOT, "rust/assets/control-explorer-app.html"));
    expect(htmlBytes.includes("\r\n")).toBe(false);
    expect(htmlBytes.toString("utf8")).toBe(CONTROL_EXPLORER_HTML);
  });
});
