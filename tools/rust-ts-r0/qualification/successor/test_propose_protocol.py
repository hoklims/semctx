"""Run with python -B -m unittest -v test_propose_protocol in this directory.

Use a full Git checkout containing the corrected source epoch. Override
SEMCTX_PUBLIC_REPO or SEMCTX_PUBLIC_HEAD to test a specific local revision.
"""
import copy
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import propose_protocol as p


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
        self.assertEqual({name for name in self.tree if name.startswith(p.TREES)} - self.rows.keys(),
                         {name for name, row in inventory.items() if row["after_git"]})
        self.assertIn("rust/app/Cargo.toml", inventory)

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
