import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "native-v8-prebuild-receipt.py"


class PrebuildReceiptTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.source = self.repository("source")
        self.fixture = self.repository("zod")
        self.config = self.fixture / ".semctx/config.json"
        self.config.parent.mkdir()
        self.config.write_text("{}")
        (self.fixture / ".git/info/exclude").write_text(".semctx/\n")
        self.assets = self.root / "assets"
        self.worker = self.assets / "libexec/v8-overlay"
        self.worker.parent.mkdir(parents=True)
        self.worker.write_bytes(b"synthetic-worker")
        self.worker.chmod(0o700)
        frozen = self.assets / "libexec/v8-inputs"
        frozen.mkdir()
        for name in ("analyzer.js", "sdk.json", "typescript.js", "dependency-free-claim-proof.js", "inventory.json"):
            (frozen / name).write_bytes(name.encode())
        self.reference = self.root / "reference"
        self.reference.mkdir()
        for name in ("stock-index.stdout", "stock.db", "stock-v3.json"):
            (self.reference / name).write_bytes(name.encode())
        for name, data in {"bun-version.stdout": b"1.4.3\n", "stock-index.exit": b"0\n", "stock-index.stderr": b""}.items():
            (self.reference / name).write_bytes(data)
        self.head = self.git(self.source, "rev-parse", "HEAD")
        fixture_head = self.git(self.fixture, "rev-parse", "HEAD")
        fixture_tree = self.git(self.fixture, "rev-parse", "HEAD^{tree}")
        self.worker_sha = self.sha(self.worker)
        self.observation = self.reference / "receipt.json"
        self.observation.write_text(json.dumps({
            "fixtureHead": fixture_head, "fixtureTree": fixture_tree, "workerSha256": self.worker_sha,
            "stockVerdict": "PASS",
        }))
        self.receipt = self.root / "prebuild.json"
        self.arguments = [
            "--source", self.source, "--source-head", self.head, "--fixture", self.fixture,
            "--fixture-head", fixture_head, "--fixture-tree", fixture_tree, "--assets", self.assets,
            "--fixture-config-sha256", self.sha(self.config), "--reference", self.reference, "--worker-sha256", self.worker_sha, "--receipt", self.receipt,
        ]

    def git(self, root, *args):
        return subprocess.check_output(["git", "-C", root, *args], text=True, stderr=subprocess.PIPE).strip()

    def repository(self, name):
        root = self.root / name
        root.mkdir()
        self.git(root, "init", "-q")
        (root / "tracked").write_text(name)
        self.git(root, "add", "tracked")
        self.git(root, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture")
        return root

    def sha(self, path):
        return hashlib.sha256(path.read_bytes()).hexdigest()

    def run_script(self, mode, *extra, arguments=None):
        return subprocess.run(
            [sys.executable, "-I", SCRIPT, mode, *(self.arguments if arguments is None else arguments), *extra],
            capture_output=True, text=True, check=False,
        )

    def assert_refused(self, result, detail):
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(detail, result.stderr)

    def test_create_and_verify_without_cli(self):
        result = self.run_script("observe")
        self.assertEqual(result.returncode, 0, result.stderr)
        raw = self.receipt.read_bytes()
        record = json.loads(raw)
        self.assertEqual(record["schemaVersion"], 2)
        self.assertEqual(record["sourceHead"], self.head)
        self.assertEqual(len(record["runtime"]), 6)
        self.assertEqual(len(record["bunReference"]), 7)
        self.assertNotIn(b"PASS", raw)
        self.assertNotIn(b"diagnosticCli", raw)
        result = self.run_script("verify", "--receipt-sha256", self.sha(self.receipt))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_refused(self.run_script("observe"), "File exists")
        self.assertEqual(self.receipt.read_bytes(), raw)

    def test_rejects_source_or_fixture_drift(self):
        changed = [("0" * 40 if value == self.head else value) for value in self.arguments]
        self.assert_refused(self.run_script("observe", arguments=changed), "source HEAD")
        (self.fixture / "tracked").write_text("dirty")
        self.assert_refused(self.run_script("observe"), "fixture has changed Git inputs")
        self.assertFalse(self.receipt.exists())

    def test_rejects_drift_in_ignored_fixture_config_and_oracle_protocol(self):
        self.config.write_text('{"altered":true}')
        self.assert_refused(self.run_script("observe"), "fixture configuration digest mismatch")
        self.config.write_text("{}")
        (self.reference / "stock-index.exit").write_text("1\n")
        self.assert_refused(self.run_script("observe"), "unexpected Bun reference output")
        self.assertFalse(self.receipt.exists())

    def test_rejects_noncanonical_asset_trees_and_worker(self):
        extra = self.assets / "semctx"
        extra.touch()
        self.assert_refused(self.run_script("observe"), "unexpected runtime inventory")
        extra.unlink()
        self.worker.unlink()
        self.worker.symlink_to(self.reference / "stock.db")
        self.assert_refused(self.run_script("observe"), "expected ordinary file")
        self.worker.unlink()
        with self.worker.open("wb") as stream:
            stream.truncate(64 * 1024 * 1024 + 1)
        self.worker.chmod(0o700)
        self.assert_refused(self.run_script("observe"), "invalid size")
        self.assertFalse(self.receipt.exists())

    def test_rejects_reference_and_receipt_drift(self):
        result = self.run_script("observe")
        self.assertEqual(result.returncode, 0, result.stderr)
        checksum = self.sha(self.receipt)
        self.assert_refused(self.run_script("verify", "--receipt-sha256", "0" * 64), "receipt digest mismatch")
        (self.reference / "stock.db").write_bytes(b"stale-oracle")
        self.assert_refused(self.run_script("verify", "--receipt-sha256", checksum), "retained input observations differ")
        (self.reference / "stock.db").unlink()
        self.assert_refused(self.run_script("verify", "--receipt-sha256", checksum), "stock.db")
