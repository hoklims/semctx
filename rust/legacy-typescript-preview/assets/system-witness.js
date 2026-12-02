import ts from "typescript";
import { join } from "node:path";
const root = globalThis.fixtureInput.config.repositoryRoot;
const src = join(root, "src");
const config = ts.getParsedCommandLineOfConfigFile(join(root,"tsconfig.json"), {}, {
  ...ts.sys,
  onUnRecoverableConfigFileDiagnostic: diagnostic => { throw new Error("Unrecoverable config " + diagnostic.code); },
});
globalThis.analysis = JSON.stringify({
  caseSensitive: ts.sys.useCaseSensitiveFileNames,
  rootDirectories: ts.sys.getDirectories(root),
  srcDirectories: ts.sys.getDirectories(src),
  nestedTsOnly: ts.sys.readDirectory(src, [".ts"], ["private/**"], ["**/*"]),
  nestedMixed: ts.sys.readDirectory(src, [".ts", ".tsx"], ["private/**"], ["**/*"]),
  shallow: ts.sys.readDirectory(src, [".ts", ".tsx"], ["private/**"], ["**/*"], 1),
  orderedIncludes: ts.sys.readDirectory(src, [".ts", ".tsx"], ["private/**"], ["features/deep/*.ts", "**/*"]),
  relativeIncludes: ts.sys.readDirectory("src", [".ts", ".tsx"], ["private/**"], ["features/**/*.ts"]),
  config: { fileNames: config.fileNames, options: config.options, errors: config.errors.map(diagnostic => diagnostic.code) },
});
