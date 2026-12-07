import assert from "node:assert/strict";
import { openWindowsMeasurement } from "./omp-native-preview/measure-win32.mjs";

export async function inspectWindowsNpmArchive(
  path: string, expectedSha256: string, maximumBytes: number, during?: () => void,
): Promise<Buffer> {
  const meter = await openWindowsMeasurement();
  try {
    const measured: unknown = meter.measure(path, expectedSha256, maximumBytes, during && (() => {
      meter.measure(path, expectedSha256, maximumBytes);
      during();
    }));
    assert(measured && typeof measured === "object" && "bytes" in measured && Buffer.isBuffer(measured.bytes));
    return measured.bytes;
  } finally {
    meter.close();
  }
}
