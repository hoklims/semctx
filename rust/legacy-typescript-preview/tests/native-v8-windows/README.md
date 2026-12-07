# Resolved TypeScript observation on Windows x64

The `native-preview-smoke` draft PR label enables the existing Windows legacy
TypeScript job. The witness uses the frozen analyzer, TypeScript 5.9.3
compiler and SDK from that job. It fetches one exact public `ts-extras`
commit and verifies seven npm archives before supplying declaration and
configuration bytes to the virtual compiler host.

The isolated Cargo driver uses the pinned official `v8=0.91.1` AMD64
MSVC asset and ICU 73.1 data. The manifest is materialized in the temporary
runner directory. The native process runs with an empty PATH
and a fresh working directory. V8 receives frozen code and a read-only
virtual compiler host through stdin. The witness requires exact stdout byte
equality with the Windows Bun reference, the 463 previously recorded
dependency read paths, and no fixture changes. It also checks refusal of
modified dependency contents and the ICU-off locale failure.

The job retains the measured PE headers and DLL imports, official V8
and ICU notices plus pinned Abseil, FP16, and inspector protocol source notices with digests, exit codes, stdout, stderr, and a
receipt. The receipt records the Windows loader and observation results.

The notice inventory is partial. It records source notices and does not identify
the linked MSVC runtime members.
