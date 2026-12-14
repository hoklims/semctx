"""Run with python -B -m unittest -v test_propose_protocol in this directory.

Use a full Git checkout containing the corrected source epoch. Override
SEMCTX_PUBLIC_REPO or SEMCTX_PUBLIC_HEAD to test a specific local revision.
"""
import ast
import copy
import os
from pathlib import Path
import posixpath
import re
import sys
import tempfile
import unittest
from unittest.mock import patch

import propose_protocol as p


RUST_MOD = re.compile(
    r"^\s*((?:#\[[^\]]+\]\s*)*)(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;", re.MULTILINE)
RUST_INCLUDE = re.compile(r'\binclude_(?:str|bytes)!\s*\(\s*"([^"]+)"\s*,?\s*\)')
JS_IMPORT = re.compile(r"""(?:^\s*(?:import|export)\b[^\n;]*?\bfrom\s+|\b(?:require|import)\s*\(\s*|^\s*import\s*)["'](\.\.?/[^"']+)["']""", re.MULTILINE)


def direct_inputs(path, raw, names):
    """Check current literal reference forms, not computed runtime lookups."""
    source = raw.decode("utf-8")
    directory = posixpath.dirname(path)

    def local(name):
        return p.safe(posixpath.normpath(posixpath.join(directory, name)))

    if path.endswith(".rs"):
        for attrs, module in RUST_MOD.findall(source):
            override = re.search(r'#\[\s*path\s*=\s*"([^"]+)"\s*\]', attrs)
            if override:
                yield local(override[1])
            else:
                options = {local(module + ".rs"), local(module + "/mod.rs")} & names
                p.require(len(options) == 1, "unbound Rust module: " + path + " / " + module)
                yield next(iter(options))
        for rel in RUST_INCLUDE.findall(source):
            yield local(rel)
    elif path.endswith(".py"):
        for node in ast.walk(ast.parse(source)):
            if isinstance(node, ast.Import):
                modules = [item.name for item in node.names]
            elif isinstance(node, ast.ImportFrom):
                modules = [node.module] if node.module else [item.name for item in node.names]
            else:
                continue
            for module in modules:
                if module.partition(".")[0] in sys.stdlib_module_names:
                    continue
                rel = module.replace(".", "/") + ".py"
                if local(rel) in names:
                    yield local(rel)
                    continue
                candidates = {p.QUALIFICATION + rel, p.QUALIFICATION + "property_assessor/" + rel,
                              p.QUALIFICATION + "supplement/" + rel} & names
                p.require(len(candidates) == 1, "unbound Python import: " + path + " / " + module)
                yield next(iter(candidates))
    elif path.endswith((".js", ".cjs", ".mjs")):
        for rel in JS_IMPORT.findall(source):
            yield local(rel)


class ProposalTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.repo = Path(os.environ.get("SEMCTX_PUBLIC_REPO", Path(__file__).resolve().parents[4]))
        cls.head = os.environ.get("SEMCTX_PUBLIC_HEAD") or p.git(cls.repo, "rev-parse", "HEAD").decode().strip()
        cls.subject, cls.tree = p.inventory(cls.repo, cls.head)
        cls.archives = {name[len(p.NOTICE):]: raw for name, raw in p.blobs(
            cls.repo, cls.tree, [p.NOTICE + name for name in p.ARCHIVES])}
        cls.scope, cls.transport, cls.lineage = p.parents(cls.archives)
        cls.docs = p.documents(cls.repo, cls.head)
        cls.raw = p.package(cls.docs)
        cls.rows = p.load_json(cls.docs["sources.proposed.json"])["proposal"]["inventory"]

    def test_corrected_archives_are_both_checked_before_loading(self):
        for name, original in self.archives.items():
            for wrong in (original[:-1], b"other", self.archives[next(k for k in self.archives if k != name)]):
                with self.subTest(name=name), patch.object(p, "archive") as reader:
                    with self.assertRaisesRegex(ValueError, "wrong corrected reader ZIP"):
                        p.parents({**self.archives, name: wrong})
                    reader.assert_not_called()
        with self.assertRaisesRegex(ValueError, "both corrected"):
            p.parents({})

    def test_parent_map_and_windows_transport_must_be_the_published_pair(self):
        for constant in ("SCOPE", "TRANSPORT", "FREEZE"):
            with self.subTest(constant=constant), patch.object(p, constant, "0"*64):
                with self.assertRaises(ValueError):
                    p.parents(self.archives)

    def test_source_pins_bound_to_parent_and_commit(self):
        self.assertEqual(len(self.rows), 139)
        self.assertEqual(set(self.rows), set(self.scope["verifier_git_sources"]))
        native = p.load_json(self.docs["native.proposed.json"])["proposal"]
        candidate = native["candidate_map"]
        self.assertEqual(native["parent_scope_sha256"], p.SCOPE)
        self.assertEqual(p.sha(p.encode(candidate)), native["proposed_canonical_json_sha256"])
        p.check_revised(self.scope, candidate, self.rows)
        for name, row in self.rows.items():
            self.assertEqual(row["before"]["sha256"], self.scope["verifier_git_sources"][name]["sha256"])
            self.assertEqual(row["after"]["git_blob_id"], self.tree[name]["oid"])
            self.assertEqual(row["after"]["sha256"], candidate["verifier_git_sources"][name]["sha256"])
        if self.head == "9baf1e4f24776cf5799ba9ff7c566ee141339e16":
            self.assertEqual(sum(r["before"] != r["after"] for r in self.rows.values()), 32)

    def test_frozen_case_object_substitution_or_addition_is_refused(self):
        path = next(iter(self.scope["frozen_case_files"]))
        for bad in [{**self.tree, path: {"oid": "1"*40}}, {**self.tree, path + ".extra": self.tree[path]}]:
            with self.assertRaisesRegex(ValueError, "case"):
                p.check_cases(self.scope, self.tree, bad)

    def test_native_semantics_and_types_immutable(self):
        candidate = p.revised_map(self.scope, self.rows)
        for field in ("counts", "scope_rows", "baseline_rows", "authority",
                      "frozen_case_files", "check_definitions", "limits", "recipe_contracts"):
            with self.subTest(field=field):
                wrong = {**candidate, field: None}
                with self.assertRaisesRegex(ValueError, "non-pin"):
                    p.check_revised(self.scope, wrong, self.rows)
        wrong = copy.deepcopy(candidate)
        wrong["counts"]["properties"] = 395.0
        self.assertEqual(wrong, candidate)
        with self.assertRaisesRegex(ValueError, "non-pin"):
            p.check_revised(self.scope, wrong, self.rows)

    def test_source_changes_cannot_add_drop_or_substitute_members(self):
        first = next(iter(self.rows))
        missing = dict(self.rows)
        missing.pop(first)
        for wrong in (missing, {**self.rows, "extra.rs": self.rows[first]}):
            with self.assertRaisesRegex(ValueError, "membership"):
                p.revised_map(self.scope, wrong)
        altered = copy.deepcopy(self.rows)
        altered[first]["before"]["sha256"] = "0"*64
        with self.assertRaisesRegex(ValueError, "parent source"):
            p.revised_map(self.scope, altered)
        for field in ("source_epoch", "sha256"):
            changed = p.revised_map(self.scope, self.rows)
            changed["verifier_git_sources"][first][field] = "0"*64
            with self.assertRaises(ValueError):
                p.check_revised(self.scope, changed, self.rows)

    def test_unavailable_paths_non_regular_files_and_truncated_heads(self):
        for bad in ("HEAD", self.head[:8], self.head.upper(), self.subject["tree"]):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                p.inventory(self.repo, bad)
        for name in ("../a", "foo/.git/../x", "/a", "C:/x", "a\\x", "missing.rs"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                list(p.blobs(self.repo, self.tree, [name]))
        for mode in ("120000", "160000"):
            fake = {"a": {"mode": mode, "kind": "blob", "oid": "a"*40}}
            with self.assertRaisesRegex(ValueError, "irregular"):
                list(p.blobs(self.repo, fake, ["a"]))

    def test_windows_proposal_depends_on_new_native_envelope(self):
        item = p.load_json(self.docs["windows.proposed.json"])["proposal"]
        self.assertEqual(item["native_proposal"], p.pin(self.docs["native.proposed.json"]))
        self.assertEqual(item["parent_transport_sha256"], p.TRANSPORT)
        self.assertEqual(item["parent_scope_sha256"], p.SCOPE)
        self.assertEqual(item["proposed_source"], self.subject)
        self.assertIsNone(item["new_transport_freeze"])
        self.assertEqual(set(item["source_dependencies"]),
                         {"runner", "capsule_source_binding", "helper_source_binding", "manifest_source_binding"})
        for binding in item["source_dependencies"].values():
            path = binding["parent"]["path"]
            self.assertEqual(binding["candidate"]["git_blob_id"], self.tree[path]["oid"])

    def test_additional_inventory_never_extends_coverage(self):
        inventory = p.load_json(self.docs["additional.proposed.json"])["proposal"]["members"]
        self.assertFalse(set(inventory) & set(self.rows))
        selected = {name for name in self.tree if name.startswith(p.TREES) or "/" not in name}
        self.assertEqual((selected | set(p.PUBLIC_INPUTS)) - self.rows.keys(),
                         {name for name, row in inventory.items() if row["after_git"]})
        self.assertIn("rust/app/Cargo.toml", inventory)

    def test_running_generator_must_match_exact_git_bytes(self):
        raw = dict(p.blobs(self.repo, self.tree, [p.GENERATOR]))[p.GENERATOR]
        receipt = p.load_json(self.docs["receipt.proposed.json"])["proposal"]
        self.assertEqual(receipt["generator"], p.pin(raw))
        self.assertEqual(receipt["generator_git_blob_id"], self.tree[p.GENERATOR]["oid"])
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "propose_protocol.py"
            for altered in (raw.replace(b"\n", b"\r\n"), raw + b"# local changes\n"):
                path.write_bytes(altered)
                with patch.object(p, "__file__", str(path)), self.assertRaisesRegex(ValueError, "running generator"):
                    p.documents(self.repo, self.head)

    def test_public_inputs_are_bound_in_both_successor_proposals(self):
        native = p.load_json(self.docs["native.proposed.json"])["proposal"]
        win = p.load_json(self.docs["windows.proposed.json"])["proposal"]
        receipt = p.load_json(self.docs["receipt.proposed.json"])["proposal"]
        closure = native["review_closure"]
        members = closure["members"]
        self.assertEqual(closure["status"], "PROPOSED")
        self.assertEqual(closure["count"], len(members))
        self.assertEqual(receipt["review_source_count"], len(members))
        self.assertFalse(set(members) & self.scope["frozen_case_files"].keys())
        self.assertEqual(native["additional_inventory"], p.pin(self.docs["additional.proposed.json"]))
        for document, key in [(closure, "members_sha256"), (win, "review_sources_sha256"),
                              (receipt, "review_sources_sha256")]:
            self.assertEqual(document[key], p.sha(p.encode(members)))
        expected = {name for name in self.tree if name.startswith(p.TREES) or "/" not in name}
        self.assertEqual(set(members), expected | set(p.PUBLIC_INPUTS) | self.rows.keys())
        for path, raw in p.blobs(self.repo, self.tree, members):
            self.assertEqual(members[path], p.sha(raw), path)
        self.assertEqual({name: members[name] for name in self.rows},
                         {name: row["after"]["sha256"] for name, row in self.rows.items()})
        for path in ("packages/rust-analyzer/vendor/tree-sitter-rust.wasm",
                     "packages/core/src/config-defaults-v1.json", "package.json", "bun.lock",
                     "rust/app/Cargo.lock", "rust-toolchain.toml", "tools/gates/Cargo.toml",
                     p.QUALIFICATION + "suite_replay.rs", p.NATIVE + "tests/unit/received_ownership.rs",
                     p.QUALIFICATION + "supplement/runtime-manifest.json"):
            self.assertIn(path, members)
        transport = win["transport_sources"]
        self.assertEqual(win["transport_sources_sha256"], p.sha(p.encode(transport)))
        for path in self.tree:
            if path.startswith((p.QUALIFICATION, "tools/windows-public-bundles/", "tools/gates/")):
                self.assertEqual(transport[path], members[path])
        lineage = closure["lineage"]
        self.assertNotEqual(lineage["historical_sdk"]["locked_compiler"],
                            lineage["ts7_experiment"]["locked_compiler"])
        self.assertEqual(lineage["historical_sdk"]["sdk_version"], "5.9.3")
        self.assertEqual(lineage["ts7_experiment"]["sdk_version"], "7.1.0-dev")
        self.assertFalse(lineage["qualification_transferred"])
        self.assertEqual(lineage["ts7_scope_decisions_to_reconcile"], [[49], [12, 13, 14], [145], [166]])

    def test_direct_modules_inclusions_and_imports_have_review_pins(self):
        native = p.load_json(self.docs["native.proposed.json"])["proposal"]
        members = native["review_closure"]["members"]
        names = {path for path in self.tree if path.startswith((p.NATIVE, "tools/gates/"))
                 and path.endswith((".rs", ".py", ".mjs", ".js", ".cjs"))}
        inputs = set()
        for path, raw in p.blobs(self.repo, self.tree, names):
            self.assertIn(path, members)
            inputs.update(direct_inputs(path, raw, self.tree.keys()))
        expected = {path for path in self.tree if path.startswith(p.NATIVE + "tests/fixtures/sdk59-")
                    and path.endswith(".json")}
        self.assertGreaterEqual(len(expected), 12)
        self.assertTrue(expected <= inputs)
        self.assertIn(p.QUALIFICATION + "suite_replay.rs", inputs)
        self.assertIn(p.NATIVE + "tests/unit/received_ownership.rs", inputs)
        self.assertIn(p.QUALIFICATION + "supplement/public_runtime.py", inputs)
        self.assertIn(p.QUALIFICATION + "derive_sdk_origin_assertions.cjs", inputs)
        self.assertIn(p.QUALIFICATION + "additional_digest_dispositions.py", inputs)
        # Compare frozen case identities only, even when a test embeds one.
        self.assertEqual(inputs - members.keys(),
                         {p.RESEARCH + "cases/sources/development-cases.json"})
        self.assertTrue(inputs <= members.keys() | self.scope["frozen_case_files"].keys())

    def test_omissions_drift_and_missing_runtime_dependencies_are_refused(self):
        additional = p.load_json(self.docs["additional.proposed.json"])["proposal"]
        fixed = {name: entry["after"] for name, entry in self.rows.items()}
        for name in (p.NATIVE + "tests/fixtures/sdk59-module-root-expected.json",
                     p.QUALIFICATION + "windows-lifecycle/collect_windows.py"):
            data = copy.deepcopy(additional)
            del data["members"][name]
            with self.subTest(path=name), self.assertRaisesRegex(ValueError, "source set differs"):
                p.review_closure(self.repo, self.tree, fixed, data)
        for name, message in [(p.QUALIFICATION + "supplement/lifecycle_adapter_29_strict.py", "runtime dependency"),
                              (p.TS7 + "sdk/sdk-input.json", "SDK pin")]:
            data = copy.deepcopy(additional)
            data["members"][name]["candidate_source"]["sha256"] = "0"*64
            with self.subTest(path=name), self.assertRaisesRegex(ValueError, message):
                p.review_closure(self.repo, self.tree, fixed, data)

    def test_public_windows_witness_substitution_fails_before_read(self):
        native = p.load_json(self.docs["native.proposed.json"])["proposal"]
        for path in p.PUBLIC_WINDOWS:
            wrong = {**self.tree, path: {**self.tree[path], "oid": "f"*40}}
            with self.subTest(path=path), patch.object(p, "source_pins") as reader:
                with self.assertRaisesRegex(ValueError, "Windows witness object"):
                    p.windows_dependency(self.repo, wrong, self.transport, self.subject,
                                         p.pin(self.docs["native.proposed.json"]), native["review_closure"])
                reader.assert_not_called()

    def test_nonpublic_additions_are_rejected_before_hashing(self):
        for name in ("tools/holdout-foo.json", "packages/test/Reserved-data.bin",
                     "rust/private-cases/one", "scripts/t00-holdout-runner.test.ts.bak"):
            with self.subTest(path=name), patch.object(p, "source_pins") as reader:
                with self.assertRaisesRegex(ValueError, "unclassified non-public input"):
                    p.supplemental(self.repo, {}, {name: self.tree[p.GENERATOR]}, set())
                reader.assert_not_called()
        for name in p.PUBLIC_RUNNERS:
            p.require_public_input(name)

    def test_proposal_never_reads_frozen_native_case_payloads(self):
        opened = set()
        original = p.blobs

        def observe(repo, files, paths):
            names = list(paths)
            opened.update(name for name in names if name.startswith(p.RESEARCH + "cases/"))
            self.assertFalse(set(names) & self.scope["frozen_case_files"].keys())
            return original(repo, files, names)

        with patch.object(p, "blobs", observe):
            self.assertEqual(p.documents(self.repo, self.head), self.docs)
        self.assertEqual(opened, p.PUBLIC_WINDOWS)

    def test_wrappers_are_non_activating(self):
        self.assertEqual(len(self.docs), 5)
        for name, raw in self.docs.items():
            self.assertTrue(name.endswith(".proposed.json"))
            doc = p.load_json(raw)
            self.assertFalse(set(doc) & {"counts", "verifier_git_sources", "scope_rows", "package_files",
                                         "files", "windows_runner_source_binding", "baseline_rows"})
            self.assertEqual(doc["subject"], self.subject)
            self.assertEqual(doc["status"], "PROPOSED")
            self.assertEqual(doc["independent_review"], "MISSING")
            self.assertEqual(doc["pre_query_freeze"], "MISSING")
            self.assertFalse(doc["activation_authorized"])
            self.assertIsNone(doc["R0_decision"])
            for counter in ("qualification_credit", "native_queries"):
                self.assertIs(type(doc[counter]), int)
                self.assertEqual(doc[counter], 0)

    def test_detect_unsupported_and_mutated_proposals(self):
        for attr, value in (("subject", {"commit": "a"*40}), ("activation_authorized", True),
                            ("qualification_credit", 1), ("native_queries", False), ("status", "ACTIVE")):
            doc = p.load_json(self.docs["receipt.proposed.json"])
            doc[attr] = value
            with self.subTest(attr=attr), self.assertRaisesRegex(ValueError, "proposal differs"):
                p.verify(p.package({**self.docs, "receipt.proposed.json": p.encode(doc)+b"\n"}), self.docs)
        wrong = {**self.docs, p.MAP_FILE: b"content"}
        with self.assertRaisesRegex(ValueError, "members differ"):
            p.verify(p.package(wrong), self.docs)
        with self.assertRaisesRegex(ValueError, "packaging"):
            p.verify(self.raw + b"hidden", self.docs)

    def test_deterministic_and_no_overwrite(self):
        p.verify(self.raw, self.docs)
        self.assertEqual(self.raw, p.package(p.documents(self.repo, self.head)))
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)/"candidate.zip"
            p.write_new(out, self.raw, self.repo)
            with self.assertRaises(FileExistsError):
                p.write_new(out, b"wrong", self.repo)
            self.assertEqual(out.read_bytes(), self.raw)

    def test_duplicate_keys_denied(self):
        with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
            p.load_json(b'{"sha256":"old","sha256":"new"}')


if __name__ == "__main__":
    unittest.main()
