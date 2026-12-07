import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { lstatSync, readFileSync } from "node:fs";
import { hybridFiles } from "./hybrid-product-archive";

const projectLeafWithoutAliases = String.raw`
import gzip
import io
import json
import sys
import tarfile

output = sys.argv[1]
executable_modes = json.loads(sys.argv[2])
modes = {}
with tarfile.open(fileobj=sys.stdin.buffer, mode="r|gz") as source, open(output, "xb") as packed:
    with gzip.GzipFile(fileobj=packed, filename="", mode="wb", mtime=0) as compressed:
        with tarfile.open(fileobj=compressed, mode="w|", format=tarfile.USTAR_FORMAT) as destination:
            for member in source:
                assert member.isfile() and member.name not in modes
                if member.name in executable_modes:
                    member.mode = executable_modes[member.name]
                modes[member.name] = member.mode
                with source.extractfile(member) as content:
                    if member.name == "package/package.json":
                        manifest = json.load(content)
                        del manifest["bin"]
                        data = (json.dumps(manifest, separators=(",", ":"), ensure_ascii=False) + "\n").encode()
                        member.size = len(data)
                        destination.addfile(member, io.BytesIO(data))
                    else:
                        destination.addfile(member, content)
with tarfile.open(output, mode="r:gz") as projected:
    assert {member.name: member.mode for member in projected} == modes
`;

export async function projectV8SelectorLeaf({
  leaf, files, leafManifest, executableModes, projectedPath, python, scratch, runtimeEnv,
}: {
  leaf: Buffer;
  files: Awaited<ReturnType<typeof hybridFiles>>;
  leafManifest: Record<string, unknown>;
  executableModes: Record<string, number>;
  projectedPath: string;
  python: string;
  scratch: string;
  runtimeEnv: Record<string, string>;
}) {
  const projection = Bun.spawnSync([python, "-I", "-B", "-c", projectLeafWithoutAliases, projectedPath, JSON.stringify(executableModes)],
    {cwd: scratch, env: runtimeEnv, stdin: leaf, stdout: "pipe", stderr: "pipe", timeout: 120_000});
  assert.equal(projection.exitCode, 0, projection.stderr.toString());
  const info = lstatSync(projectedPath);
  assert(info.isFile() && info.size > 0 && info.size <= 64 * 1024 * 1024);
  const projected = readFileSync(projectedPath);
  assert.equal(projected.length, info.size);
  const projectedSha256 = createHash("sha256").update(projected).digest("hex");
  const projectedIntegrity = "sha512-" + createHash("sha512").update(projected).digest("base64");
  const projectedFiles = await hybridFiles(projected);
  assert.deepEqual([...projectedFiles.keys()].sort(), [...files.keys()].sort());
  const projectedManifest: unknown = JSON.parse(await projectedFiles.get("package/package.json")!.text());
  const expectedManifest = Object.fromEntries(Object.entries(leafManifest).filter(([key]) => key !== "bin"));
  assert.deepEqual(projectedManifest, expectedManifest, "V8 selector leaf must differ only in alias ownership");
  for (const [member, sourceFile] of files) {
    if (member === "package/package.json") continue;
    assert.deepEqual(new Uint8Array(await projectedFiles.get(member)!.arrayBuffer()), new Uint8Array(await sourceFile.arrayBuffer()), member);
  }
  return { projected, projectedFiles, projectedSha256, projectedIntegrity };
}
