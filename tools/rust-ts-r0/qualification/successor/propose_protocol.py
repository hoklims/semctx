"""Offline, non-executable review proposal for an exact Semctx Git commit.

The two corrected reader archives are immutable inputs only. No reader is
imported, extracted or executed. No candidate process is run. The result
cannot stand in for an independently reviewed pre-query freeze.
"""
import argparse
import copy
import gzip
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib
import zipfile

NOTICE = "docs/research/rust-ts-r0/evidence/typed-admission-20261023/"
ARCHIVES = {
    "current-native-reader.zip": "7b8f1fbe8dfe3c23381447bbedc8a90f57eeda2a56350d1a7b003ea84dbc0e09",
    "current-windows-reader.zip": "d19e63e0cae45b03000087f2c09cbf438af6f12f4f700d0540c528dc531df78a",
}
SCOPE = "de5cd5a5221210db688b39a0d5b300cbf498c018d7c3186e7112149a14b22c8f"
TRANSPORT = "2f13aff31c0faf0249c70dde69d2b22779a45c1e32c0c8f5d9b211a7aea46fc0"
FREEZE = "ec7ced18f35c0bfe7237b24a2447ce126461e8d493ba69be3006d831daf3f1a8"
PARENT = "92fc7a186b465c9c401880920be097b264366c23"
PARENT_TREE = "1cc6888fe8eb4f950b10a3e19c645c66d302bf65"
MAP_FILE = "scope-map.json.gz"
WIN_FILE = "windows-transport-protocol.json"
PKG = "package-manifest.json"
SCHEMA = "semctx.public.source-proposal/1"
LIMITS = {
    "status": "PROPOSED",
    "activation_authorized": False,
    "independent_review": "MISSING",
    "source_delta_acceptance": "MISSING",
    "pre_query_freeze": "MISSING",
    "campaign_authorized": False,
    "native_queries": 0,
    "qualification_credit": 0,
    "R0_decision": None,
}
# Inventory complete public trees rather than a source-extension allowlist.
# The historical cases, evidence and submissions are not source trees.
NATIVE = "tools/rust-ts-r0/"
TS7 = "tools/rust-ts-r0-ts7-experimental/"
QUALIFICATION = NATIVE + "qualification/"
GENERATOR = QUALIFICATION + "successor/propose_protocol.py"
RESEARCH = "docs/research/rust-ts-r0/"
FORK_FILE = QUALIFICATION + "successor/compiler-fork.json"
FORK_SHA256 = "bababad63ea6a38adcbb80aec63985f88f49e38b566c6c3d01910df5bb1d8287"
CASE_TREE_SHA256 = "1cd73746de04d340829299048c61e556f0b7ad192afd236b54b748067fd947ad"
ORACLE_ROOTS = tuple("tools/t00-ts7-oracle-" + name + "/" for name in (
    "emit-helpers", "q-extraction", "q-semantic", "q-syntax", "sem-c",
))
SYMBOL_INPUTS = (
    RESEARCH + "qualification/suite-20261022/consumer-contracts.json",
    RESEARCH + "qualification/public-closure-20261022/symbolsparallel-inputs.json",
)
PUBLIC_INPUTS = (
    RESEARCH + "README.md", *SYMBOL_INPUTS,
    RESEARCH + "contract-ts7.md", RESEARCH + "oracle-ts7.json",
    RESEARCH + "resumption/existing-semantic-reason-assertions-20261021.json",
    RESEARCH + "resumption/obligation-closure-registry.json",
)
TREES = ("rust/", "tools/", "packages/", "apps/", "scripts/", "plugins/",
         ".github/", ".cargo/", ".devcontainer/", "examples/", "benchmarks/", "docs/adr/")
PUBLIC_RUNNERS = {
    "apps/cli/test/ordinary-reserved-report.test.ts",
    "scripts/t00-holdout-runner.test.ts",
    QUALIFICATION + "holdout_runner.mjs",
}
PUBLIC_WINDOWS = {
    RESEARCH + "cases/supplement-as-expression-20261022/capsule.tar.gz",
    RESEARCH + "cases/supplement-as-expression-20261022/manifest.frozen.json",
}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def pin(raw):
    return {"sha256": sha(raw), "bytes": len(raw)}


def encode(obj):
    # JSON lexical encoding also distinguishes booleans from integers.
    return json.dumps(obj, sort_keys=True, ensure_ascii=True, separators=(",", ":"),
                      allow_nan=False).encode("ascii")


def load_json(raw):
    def pairs(items):
        result = dict(items)
        require(len(result) == len(items), "duplicate JSON key")
        return result
    return json.loads(raw, object_pairs_hook=pairs)


def safe(path):
    require(path and ":" not in path and "\\" not in path and "\0" not in path and
            not any(c in {"", ".", ".."} for c in path.split("/")), "unsafe member path")
    return path


def git(repo, *args, data=None):
    cmd = ["git", "--no-lazy-fetch", "--no-replace-objects", "-C", str(repo), *args]
    return subprocess.run(cmd, check=True, input=data, capture_output=True, timeout=120).stdout


def inventory(repo, head):
    require(re.fullmatch("[0-9a-f]{40}", head), "full lowercase commit SHA required")
    require(git(repo, "cat-file", "-t", head).strip() == b"commit", "not a commit")
    tree = git(repo, "rev-parse", head + "^{tree}").decode("ascii").strip()
    require(re.fullmatch("[0-9a-f]{40}", tree), "invalid tree id")
    files = {}
    for entry in git(repo, "ls-tree", "-r", "-z", "--full-tree", tree).split(b"\0"):
        if not entry:
            continue
        header, name = entry.split(b"\t", 1)
        mode, kind, oid = header.decode("ascii").split()
        path = safe(name.decode("utf-8"))
        require(path not in files, "duplicate Git path")
        files[path] = {"mode": mode, "kind": kind, "oid": oid}
    return {"commit": head, "tree": tree}, files


def require_public_input(path):
    name = path.lower()
    if name.startswith(RESEARCH + "cases/"):
        require(path in PUBLIC_WINDOWS, "unexpected case payload: " + path)
    if any(marker in name for marker in ("reserved", "holdout", "private")):
        require(path in PUBLIC_RUNNERS, "unclassified non-public input: " + path)


def blobs(repo, files, paths):
    # No working-tree files, filters, replacement objects or lazy network reads.
    paths = sorted(set(paths))
    for path in paths:
        require_public_input(path)
        entry = files.get(safe(path))
        require(entry and entry["kind"] == "blob" and entry["mode"] in ("100644", "100755"),
                "missing or irregular Git source: " + path)
    for start in range(0, len(paths), 128):
        names = paths[start:start+128]
        request = "".join(files[name]["oid"] + "\n" for name in names).encode("ascii")
        batch = io.BytesIO(git(repo, "cat-file", "--batch", data=request))
        for name in names:
            oid, kind, size = batch.readline().split()
            require(kind == b"blob" and oid.decode("ascii") == files[name]["oid"],
                    "Git object mismatch")
            raw = batch.read(int(size))
            require(len(raw) == int(size) and batch.read(1) == b"\n", "short Git object")
            require(hashlib.sha1(b"blob " + size + b"\0" + raw).hexdigest() == oid.decode(),
                    "Git blob bytes differ")
            yield name, raw
        require(not batch.read(1), "trailing Git objects")


def archive(raw, windows):
    with zipfile.ZipFile(io.BytesIO(raw)) as z:
        names = z.namelist()
        require(len(set(names)) == len(names), "duplicate archive member")
        contents = {safe(name): z.read(name) for name in names}
    meta = load_json(contents[PKG])
    omitted = {PKG, WIN_FILE} if windows else {PKG}
    require(meta["scope_map_sha256"] == sha(contents[MAP_FILE]) == SCOPE, "wrong map")
    expected = {name: pin(data) for name, data in contents.items() if name not in omitted}
    require(encode(meta["files"]) == encode(expected), "parent package contents differ")
    return contents


def parents(archives):
    require(set(archives) == set(ARCHIVES), "both corrected archives required")
    # Verify BOTH immutable byte streams before opening either ZIP.
    for name, expected in ARCHIVES.items():
        require(sha(archives[name]) == expected, "wrong corrected reader ZIP: " + name)
    native = archive(archives["current-native-reader.zip"], False)
    windows = archive(archives["current-windows-reader.zip"], True)
    require(native[MAP_FILE] == windows[MAP_FILE], "different scope maps")
    require(windows["source-package-manifest.json"] == native[PKG] and
            load_json(windows[PKG])["source_package_manifest_sha256"] == sha(native[PKG]),
            "native/Windows package binding changed")
    require(sha(windows[WIN_FILE]) == TRANSPORT, "wrong Windows transport protocol")
    protocol = load_json(windows[WIN_FILE])
    expected_files = {name: pin(raw) for name, raw in windows.items() if name != WIN_FILE}
    require(encode(expected_files) == encode(protocol["package_files"]), "transport package differs")
    receipt = windows["source-freeze-receipt.json"]
    require(sha(receipt) == FREEZE == protocol["native_freeze_receipt_sha256"] ==
            protocol["typed_capture_successor_receipt_sha256"], "parent receipt differs")
    source = load_json(receipt)
    require(source["source_content_head"] == PARENT == protocol["native_source_content_head"]
            and source["source_tree"] == PARENT_TREE
            and source["current_scope_sha256"] == SCOPE == protocol["unchanged_scope_map_sha256"],
            "parent identity differs")
    scope = load_json(gzip.decompress(native[MAP_FILE]))
    require(encode(scope["counts"]) == encode({"properties": 395, "supports": 51, "rows": 446})
            and len(scope["baseline_rows"]) == 446 and len(scope["scope_rows"]) == 395
            and len(scope["verifier_git_sources"]) == 139 and len(scope["frozen_case_files"]) == 1386
            and len(scope["check_definitions"]) == 590
            and {k: len(v) for k, v in scope["recipe_contracts"].items()}
            == {"original": 354, "source": 92, "support": 34}, "unexpected inventory")
    for digest, definition in scope["check_definitions"].items():
        require(sha(encode(definition)) == digest, "check definition hash differs")
    authority = scope["authority"]
    require(scope["frozen_case_files"][authority["repo_relative_path"]] == authority["sha256"],
            "authority not bound")
    lineage = {"source_head": PARENT, "tree": PARENT_TREE, "archives": ARCHIVES,
               "notice": NOTICE + "README.md", "native_scope_sha256": SCOPE,
               "windows_transport_sha256": TRANSPORT, "source_receipt_sha256": FREEZE,
               "native_manifest": pin(native[PKG]), "windows_manifest": pin(windows[PKG])}
    return scope, protocol, lineage


def check_cases(scope, prior, current):
    # Compare every tracked path, mode, object type and object ID. No payload reads.
    root = RESEARCH + "cases/"
    expected = set(scope["frozen_case_files"])
    before = {p: v for p, v in prior.items() if p.startswith(root)}
    after = {p: v for p, v in current.items() if p.startswith(root)}
    require(before == after, "case inventory or object changed")
    digest = sha(encode(before))
    require(len(before) == 1390 and digest == CASE_TREE_SHA256 and len(expected) == 1386
            and expected.isdisjoint(PUBLIC_WINDOWS) and expected | PUBLIC_WINDOWS <= before.keys(),
            "unexpected historical case tree")
    return {"unchanged_git_objects": len(expected), "case_payloads_opened": 0}


def revised_map(scope, rows):
    pins = scope["verifier_git_sources"]
    require(set(pins) == set(rows) and len(rows) == 139, "source membership differs")
    revised = copy.deepcopy(scope)
    for name, row in rows.items():
        prev, nxt = row["before"], row["after"]
        require(prev["sha256"] == pins[name]["sha256"], "parent source differs: " + name)
        require(re.fullmatch("[0-9a-f]{64}", nxt["sha256"]), "invalid source pin")
        revised["verifier_git_sources"][name]["sha256"] = nxt["sha256"]
    return revised


def check_revised(scope, proposed, rows):
    # The complete JSON value is invariant after restoring only digest fields.
    restored = copy.deepcopy(proposed)
    require(set(rows) == set(scope["verifier_git_sources"]) ==
            set(restored["verifier_git_sources"]), "source set differs")
    for name, entry in restored["verifier_git_sources"].items():
        require(entry["sha256"] == rows[name]["after"]["sha256"], "candidate pin differs")
        entry["sha256"] = rows[name]["before"]["sha256"]
    require(encode(restored) == encode(scope), "non-pin scope content changed")


def source_pins(repo, tree, names):
    return {name: {**pin(raw), "git_blob_id": tree[name]["oid"], "mode": tree[name]["mode"]}
            for name, raw in blobs(repo, tree, names)}


def generator_pin(repo, current):
    # This disk read is a rejection check only. No disk bytes enter the receipt.
    raw = dict(blobs(repo, current, [GENERATOR]))[GENERATOR]
    require(Path(__file__).read_bytes() == raw, "running generator differs from requested Git blob")
    return pin(raw)


def supplemental(repo, prior, current, fixed):
    def public_path(name):
        return "/" not in name or name.startswith(TREES) or name in PUBLIC_INPUTS

    paths = sorted(p for p in (prior.keys() | current.keys()) - fixed if public_path(p))
    for path in paths:
        require_public_input(path)
    pins = source_pins(repo, current, [p for p in paths if p in current])
    records = {}
    for p in paths:
        before, after = prior.get(p), current.get(p)
        change = ("added" if before is None else "removed" if after is None
                  else "unchanged" if before == after else "modified")
        records[p] = {"change": change, "before_git": before, "after_git": after,
                      "candidate_source": pins.get(p)}
    return {"roots": TREES, "top_level_files": True, "public_inputs": PUBLIC_INPUTS,
            "members": records, "note": "Git objects and bytes outside the 139-source map. "
            "Includes fixtures, runtime assets and build metadata regardless of extension. "
            "No new qualification coverage or admission is implied."}


def compiler_source(profile, declared, dependency, declaration):
    # Only an optional terminal ".git" differs between equivalent public URLs.
    def identity(url, revision):
        return url.removesuffix(".git"), revision

    upstream = declaration["upstream"]
    expected = declaration["fork"] if profile == "historical_sdk" else upstream
    original = identity(declared["repository"], declared["rev"])
    compiler = identity(dependency["git"], dependency["rev"])
    require(original == identity(upstream["repository"], upstream["rev"]),
            "unexpected compiler provenance: " + profile)
    require(compiler == identity(expected["repository"], expected["rev"]),
            "undeclared compiler source: " + profile)
    return {
        "compiler_repository": dependency["git"], "compiler_revision": dependency["rev"],
        "provenance_repository": declared["repository"], "provenance_revision": declared["rev"],
        "same_repository": original[0] == compiler[0], "same_revision": original[1] == compiler[1],
        "provenance_matches_compiler": original == compiler,
        "provenance_review": "REQUIRED", "qualification_approved": False,
    }


def compiler_declaration(repo, current, members):
    rust = NATIVE + "src/identity.rs"
    python = QUALIFICATION + "native_compiler_identity.py"
    sources = dict(blobs(repo, current, [FORK_FILE, rust, python]))
    require(sha(sources[FORK_FILE]) == members[FORK_FILE] == FORK_SHA256, "fork declaration differs")
    declaration = load_json(sources[FORK_FILE])
    for key, name, revision in (("ENGINE_REVISION", "REVISION", declaration["fork"]["rev"]),
                                ("ENGINE_UPSTREAM_REVISION", "UPSTREAM_BASE_REVISION",
                                 declaration["upstream"]["rev"])):
        require(f'pub const {key}: &str = "{revision}";' in sources[rust].decode().splitlines()
                and f"{name} = '{revision}'" in sources[python].decode().splitlines(),
                "compiler revision constants differ")
    return declaration


def compiler_lock(root, manifest, lock, declaration):
    require(not any(key in doc for key in ("patch", "replace") for doc in (manifest, lock)),
            "compiler source override: " + root)
    dependency = manifest["dependencies"]["ts_goport"]
    profile = "historical_sdk" if root == NATIVE else "ts7_experiment"
    compiler_source(profile, declaration["upstream"], dependency, declaration)
    source = f"git+{dependency['git']}?rev={dependency['rev']}#{dependency['rev']}"
    packages = lock["package"]
    require([pkg.get("source") for pkg in packages if pkg["name"] == "ts_goport"] == [source],
            "compiler lock differs: " + root)
    git_packages = [pkg for pkg in packages if pkg.get("source", "").startswith("git+")]
    names = sorted(pkg["name"] for pkg in git_packages)
    require(names == ["goport_core", "goport_lsproto", "goport_util", "ts_goport"]
            and all(pkg["source"] == source for pkg in git_packages), "unexpected Git dependency: " + root)
    return {"source": source, "git_packages": names}


def compiler_lineage(repo, current, members):
    """Report Cargo and SDK inputs independently from any prior attribution."""
    declaration = compiler_declaration(repo, current, members)
    oracle_paths = {path for path in current if path.startswith("tools/t00-ts7-oracle-")
                    and path.endswith("/Cargo.toml")}
    require(oracle_paths == {root + "Cargo.toml" for root in ORACLE_ROOTS}, "oracle manifest set differs")
    inputs = [root + name for root in (NATIVE, TS7, *ORACLE_ROOTS) for name in ("Cargo.toml", "Cargo.lock")]
    inputs.extend(root + "provenance.json" for root in (NATIVE, TS7))
    data = dict(blobs(repo, current, inputs))
    require(all(sha(raw) == members[path] for path, raw in data.items()), "compiler input digest differs")
    locks = {}
    result = {"fork_declaration": declaration, "fork_declaration_sha256": FORK_SHA256,
              "compiler_locks": locks}
    for root in (NATIVE, TS7, *ORACLE_ROOTS):
        manifest_path, lock_path = root + "Cargo.toml", root + "Cargo.lock"
        manifest = tomllib.loads(data[manifest_path].decode())
        lock = tomllib.loads(data[lock_path].decode())
        checked = compiler_lock(root, manifest, lock, declaration)
        locks[manifest_path] = {**checked, "manifest_sha256": members[manifest_path],
                                "lock_sha256": members[lock_path]}
        if root in ORACLE_ROOTS:
            continue
        profile = "historical_sdk" if root == NATIVE else "ts7_experiment"
        sdk, original = root + "sdk/sdk-input.json", root + "provenance.json"
        provenance = load_json(data[original])
        require(members[sdk] == provenance["sdk"]["descriptor_sha256"], "SDK pin differs: " + root)
        result[profile] = {
            "root": root, "locked_compiler": checked["source"],
            **compiler_source(profile, provenance["composition"], manifest["dependencies"]["ts_goport"], declaration),
            "sdk_version": provenance["sdk"]["version"],
            "inputs": {f: members[f] for f in (manifest_path, lock_path, original, sdk)},
        }
    require(result["historical_sdk"]["sdk_version"] == "5.9.3" and
            result["ts7_experiment"]["sdk_version"] == "7.1.0-dev", "unexpected SDK lineage")
    result.update({
        "scope": "Historical 5.9.3 SDK comparison only. TS7 requires a separate qualification.",
        "historical_provenance_role": "Upstream parent and SDK identity only. "
                                      "The compiler is the separately declared Hoklims fork.",
        "ts7_contract": members[RESEARCH + "contract-ts7.md"],
        "ts7_scope_decisions_to_reconcile": [[49], [12, 13, 14], [145], [166]],
        "qualification_transferred": False,
    })
    return result


def review_closure(repo, current, fixed, additional):
    # Bind the overinclusive public input map directly in the native proposal.
    # Do not extend or relabel the 139-entry historical verifier map.
    members = {path: item["sha256"] for path, item in fixed.items()}
    for path, row in additional["members"].items():
        if row["after_git"] is not None:
            require(path not in members and row["after_git"] == current[path] and
                    row["candidate_source"]["git_blob_id"] == current[path]["oid"],
                    "supplemental source differs: " + path)
            members[path] = row["candidate_source"]["sha256"]
    expected = {p for p in current if "/" not in p or p.startswith(TREES)}
    require(set(members) == expected | set(PUBLIC_INPUTS) | set(fixed), "review source set differs")
    for path, raw in blobs(repo, current, PUBLIC_INPUTS):
        require(members[path] == sha(raw), "public research digest differs: " + path)
    runtime = QUALIFICATION + "supplement/runtime-manifest.json"
    manifest = load_json(dict(blobs(repo, current, [runtime]))[runtime])
    for dependency in manifest["files"]:
        path = QUALIFICATION + "supplement/" + safe(dependency["path"])
        require(members.get(path) == dependency["sha256"], "runtime dependency differs: " + path)
    return {"status": "PROPOSED", "members": members, "count": len(members),
            "members_sha256": sha(encode(members)),
            "lineage": compiler_lineage(repo, current, members),
            "note": "Bounded public Git inputs for independent review. Neither a proof of "
                    "runtime dependency completeness nor an executable verifier map."}


def transport_sources(members):
    # Keep the entire qualification and Windows tooling trees, including
    # shared imports and non-script assets. Other build inputs are bound via
    # the complete native proposal, on which the transport depends.
    return {path: digest for path, digest in members.items()
            if path.startswith((QUALIFICATION, "tools/windows-public-bundles/", "tools/gates/"))
            or "windows" in path.lower()}


def review_delta(prior, current, members):
    # Review the whole declared public scope, including removals and mode changes.
    paths = {p for p in prior.keys() | current.keys()
             if "/" not in p or p.startswith(TREES) or p in PUBLIC_INPUTS}
    require(paths & current.keys() == members.keys(), "review scope differs")
    transport = transport_sources(members)
    result = {}
    for path in sorted(paths):
        before, after = prior.get(path), current.get(path)
        if before == after:
            continue
        result[path] = {
            "before_git": before, "after_git": after,
            "change": "added" if before is None else "removed" if after is None else "modified",
            "proposed_sha256": members.get(path), "transport": path in transport,
        }
    return result


def check_review_delta(required, rows, extra):
    historical = {name for name, pair in rows.items() if pair["before"] != pair["after"]}
    additional = {name for name, pair in extra.items() if pair["change"] != "unchanged"}
    require(required.keys() == historical | additional, "incomplete review delta")
    for path, entry in required.items():
        if path in historical:
            require(entry["change"] == "modified", "historical review status differs")
            for side in ("before", "after"):
                pin = rows[path][side]
                require(entry[side + "_git"] == {"kind": "blob", "mode": pin["mode"],
                                                "oid": pin["git_blob_id"]}, "historical review entry differs")
            digest = rows[path]["after"]["sha256"]
        else:
            row = extra[path]
            require(entry["change"] == row["change"] and entry["before_git"] == row["before_git"]
                    and entry["after_git"] == row["after_git"], "review entry differs")
            digest = row["candidate_source"]["sha256"] if row["after_git"] else None
        require(entry["proposed_sha256"] == digest, "review digest differs")


def windows_dependency(repo, current, protocol, subject, native_ref, closure):
    bindings = {"runner": protocol["windows_runner_source_binding"]}
    for key, binding in protocol["additional_public_witness"].items():
        if key.endswith("_source_binding"):
            bindings[key] = binding
    require(len(bindings) == 4, "incomplete Windows witness inventory")
    # Only the historical public witness pair, never the frozen native case
    # payloads. Validate object identities before the existing byte checks.
    paths = {b["path"] for b in bindings.values()}
    require(paths - closure["members"].keys() == PUBLIC_WINDOWS, "unexpected Windows witness scope")
    for binding in bindings.values():
        path = binding["path"]
        if path in PUBLIC_WINDOWS:
            require(current[path]["oid"] == binding["git_blob_id"] and
                    current[path]["mode"] == "100644", "Windows witness object differs")
    active = source_pins(repo, current, paths)
    rows = {}
    for role, binding in bindings.items():
        candidate = active[binding["path"]]
        if binding["path"] in PUBLIC_WINDOWS:
            require(candidate["sha256"] == binding["sha256"] and candidate["bytes"] == binding["bytes"],
                    "Windows witness bytes differ")
        else:
            require(candidate["sha256"] == closure["members"][binding["path"]],
                    "Windows source unbound")
        rows[role] = {"parent": binding, "candidate": candidate,
                      "same_content": candidate["sha256"] == binding["sha256"]}
    sources = transport_sources(closure["members"])
    return {"native_proposal": native_ref, "proposed_source": subject,
            "review_sources_sha256": closure["members_sha256"],
            "review_required_for_sha256": closure["review_required_for_sha256"],
            "transport_sources": sources, "transport_sources_sha256": sha(encode(sources)),
            "parent_transport_sha256": TRANSPORT, "parent_scope_sha256": SCOPE,
            "parent_transport_files": protocol["package_files"],
            "parent_transform_scope": protocol["transform_scope"],
            "parent_additional_witness_sha256": sha(encode(protocol["additional_public_witness"])),
            "source_dependencies": rows, "new_transport_freeze": None,
            "note": "Parent files and witnesses remain historical. The proposed transport depends "
                    "on the native proposal and requires a separate content freeze and review."}


def documents(repo, head):
    subject, current = inventory(repo, head)
    generator = generator_pin(repo, current)
    archive_bytes = {p[len(NOTICE):]: raw for p, raw in blobs(
        repo, current, [NOTICE + name for name in ARCHIVES])}
    scope, transport, parent = parents(archive_bytes)
    prior_subject, prior = inventory(repo, PARENT)
    require(prior_subject["tree"] == PARENT_TREE, "unexpected parent tree")
    cases = check_cases(scope, prior, current)
    fixed = set(scope["verifier_git_sources"])
    before = source_pins(repo, prior, fixed)
    after = source_pins(repo, current, fixed)
    rows = {p: {"before": before[p], "after": after[p]} for p in sorted(fixed)}
    changes = [p for p, pair in rows.items() if pair["before"] != pair["after"]]
    candidate = revised_map(scope, rows)
    check_revised(scope, candidate, rows)
    common = {"schema": SCHEMA, **LIMITS, "subject": subject}

    def envelope(kind, value):
        return encode({**common, "kind": kind, "proposal": value}) + b"\n"

    docs = {}
    additional = supplemental(repo, prior, current, fixed)
    docs["additional.proposed.json"] = envelope("PROPOSED_ADDITIONAL_INVENTORY", additional)
    closure = review_closure(repo, current, after, additional)
    required = review_delta(prior, current, closure["members"])
    check_review_delta(required, rows, additional["members"])
    closure["review_required_for_sha256"] = sha(encode(required))
    docs["native.proposed.json"] = envelope("PROPOSED_NATIVE_SOURCE_MAP", {
        "parent_scope_sha256": SCOPE, "candidate_map": candidate,
        "review_closure": closure, "additional_inventory": pin(docs["additional.proposed.json"]),
        "proposed_canonical_json_sha256": sha(encode(candidate)),
        "note": "Only source digest values are substituted. Inherited source_epoch and kind "
                "labels describe the parent, never a new freeze. No reader-ready map is emitted."})
    docs["windows.proposed.json"] = envelope("PROPOSED_WINDOWS_DEPENDENCY",
        windows_dependency(repo, current, transport, subject, pin(docs["native.proposed.json"]), closure))
    docs["sources.proposed.json"] = envelope("PROPOSED_SOURCE_DELTA", {
        "inventory": rows, "changed": changes, "count": len(rows),
        "changed_count": len(changes), "unchanged_count": len(rows)-len(changes),
        "historical_review_required_for": changes,
        "review_required_for": required, "review_required_count": len(required),
        "review_required_for_sha256": closure["review_required_for_sha256"]})
    docs["receipt.proposed.json"] = envelope("PROPOSED_RECEIPT", {
        "parent": parent, "generator": generator,
        "generator_git_blob_id": current[GENERATOR]["oid"],
        "review_sources_sha256": closure["members_sha256"], "review_source_count": closure["count"],
        "files": {name: pin(data) for name, data in docs.items()},
        "source_count": len(rows), "changed_count": len(changes),
        "review_required_for_sha256": closure["review_required_for_sha256"],
        "review_required_count": len(required), "case_inventory": cases,
        "case_tree": {"unchanged_git_objects": 1390, "inventory_sha256": CASE_TREE_SHA256,
                      "historical": 1386, "public_windows": 2, "other": 2},
        "scope_invariants": {"rows": 446, "properties": 395, "supports": 51,
                             "checks": 590, "parent_frozen_case_pins": 1386},
        "note": "For review only. Frozen cases are compared by Git object identity. "
                "No execution results, reader package or campaign manifest included."})
    return docs


def package(docs):
    target = io.BytesIO()
    with zipfile.ZipFile(target, "w") as archive:
        for name, raw in sorted(docs.items()):
            # Stored members keep output reproducible across zlib versions.
            info = zipfile.ZipInfo(safe(name), date_time=(1980, 1, 1, 0, 0, 0))
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            archive.writestr(info, raw)
    return target.getvalue()


def verify(raw, expected):
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        require(sorted(archive.namelist()) == sorted(expected), "proposal members differ")
        for name, data in expected.items():
            require(archive.read(name) == data, "proposal differs: " + name)
    require(raw == package(expected), "proposal packaging differs")


def write_new(path, raw, repo):
    require(path.suffix.lower() == ".zip", "new .zip path required")
    root = Path(git(repo, "rev-parse", "--show-toplevel").decode().strip()).resolve()
    for protected in (root, repo.resolve()):
        require(not path.resolve().is_relative_to(protected), "output inside repository")
    with path.open("xb") as handle:
        handle.write(raw)
    require(path.read_bytes() == raw, "proposal writeback differs")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, required=True)
    parser.add_argument("--head", required=True, help="exact 40-hex commit")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--output", type=Path, help="new ZIP outside the repository")
    mode.add_argument("--verify", type=Path, help="compare a proposal with local Git and the pinned parents")
    args = parser.parse_args()
    docs = documents(args.repo, args.head)
    raw = args.verify.read_bytes() if args.verify else package(docs)
    verify(raw, docs)
    if args.output:
        write_new(args.output, raw, args.repo)
    receipt = load_json(docs["receipt.proposed.json"])
    print(json.dumps({**LIMITS, "subject": receipt["subject"], "archive": pin(raw),
                      "changed_count": receipt["proposal"]["changed_count"],
                      "mode": "compare proposal bytes" if args.verify else "prepare proposal"}))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, subprocess.SubprocessError, zipfile.BadZipFile) as exc:
        sys.exit(f"Proposal error: {exc}")
