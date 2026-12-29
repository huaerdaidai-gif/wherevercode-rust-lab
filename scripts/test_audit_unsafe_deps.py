#!/usr/bin/env python3
"""Fixture tests for scripts/audit-unsafe-deps.py (stdlib unittest).

Each case builds a minimal synthetic workspace in a temp directory and runs
the audit against it: the clean baseline must pass, and every known bypass
(target-specific dependency tables, forged wc-* names, wrong internal paths,
git dependencies, patch/replace, non-optional camino, missing bindgen gate,
hand-written unsafe, `package` renames hiding behind an allowlisted key, and
explicit registry sources) must fail.
"""

import importlib.util
import tempfile
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location(
    "audit_unsafe_deps", Path(__file__).with_name("audit-unsafe-deps.py")
)
AUDIT = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(AUDIT)

ROOT_MANIFEST = """\
[workspace]
members = ["crates/wc-a", "crates/wc-bindings"]

[workspace.lints.rust]
unsafe_code = "forbid"

[workspace.dependencies]
wc-a = { path = "crates/wc-a" }
wc-bindings = { path = "crates/wc-bindings" }
camino = "1"
uniffi = "0.28"
"""

WC_A_MANIFEST = """\
[package]
name = "wc-a"

[lints]
workspace = true
"""

BINDINGS_MANIFEST = """\
[package]
name = "wc-bindings"

[features]
bindgen = ["uniffi/bindgen", "dep:camino"]

[dependencies]
uniffi.workspace = true
wc-a.workspace = true
camino = { workspace = true, optional = true }

[lints]
workspace = true
"""


class AuditFixtureTest(unittest.TestCase):
    def build(self, root_manifest=ROOT_MANIFEST, wc_a=WC_A_MANIFEST,
              bindings=BINDINGS_MANIFEST, lib_rs="pub fn f() {}\n"):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        (root / "Cargo.toml").write_text(root_manifest, encoding="utf-8")
        for crate, manifest in (("wc-a", wc_a), ("wc-bindings", bindings)):
            crate_dir = root / "crates" / crate / "src"
            crate_dir.mkdir(parents=True)
            (root / "crates" / crate / "Cargo.toml").write_text(
                manifest, encoding="utf-8"
            )
            (crate_dir / "lib.rs").write_text(lib_rs, encoding="utf-8")
        return root

    def failures(self, **kwargs):
        failures, _, _ = AUDIT.audit(self.build(**kwargs))
        return failures

    def test_clean_workspace_passes(self):
        self.assertEqual(self.failures(), [])

    def test_target_specific_external_dependency_fails(self):
        wc_a = WC_A_MANIFEST + """
[target.'cfg(unix)'.dependencies]
serde = "1"
"""
        self.assertTrue(any("serde" in f for f in self.failures(wc_a=wc_a)))

    def test_target_specific_dev_dependency_fails(self):
        wc_a = WC_A_MANIFEST + """
[target.'cfg(windows)'.dev-dependencies]
serde = "1"
"""
        self.assertTrue(any("serde" in f for f in self.failures(wc_a=wc_a)))

    def test_forged_wc_name_fails(self):
        wc_a = WC_A_MANIFEST + """
[dependencies]
wc-evil = "1"
"""
        self.assertTrue(any("wc-evil" in f for f in self.failures(wc_a=wc_a)))

    def test_internal_wrong_path_fails(self):
        bindings = BINDINGS_MANIFEST.replace(
            "wc-a.workspace = true", 'wc-a = { path = "../elsewhere" }'
        )
        self.assertTrue(any("wc-a" in f for f in self.failures(bindings=bindings)))

    def test_internal_registry_version_fails(self):
        bindings = BINDINGS_MANIFEST.replace(
            "wc-a.workspace = true", 'wc-a = "0.1"'
        )
        self.assertTrue(any("wc-a" in f for f in self.failures(bindings=bindings)))

    def test_git_dependency_fails(self):
        wc_a = WC_A_MANIFEST + """
[dependencies]
wc-a = { git = "https://example.invalid/wc-a" }
"""
        self.assertTrue(any("git" in f for f in self.failures(wc_a=wc_a)))

    def test_member_patch_fails(self):
        wc_a = WC_A_MANIFEST + """
[patch.crates-io]
serde = { path = "vendor/serde" }
"""
        self.assertTrue(any("patch" in f for f in self.failures(wc_a=wc_a)))

    def test_root_replace_fails(self):
        root = ROOT_MANIFEST + """
[replace]
"serde:1.0.0" = { path = "vendor/serde" }
"""
        self.assertTrue(
            any("replace" in f for f in self.failures(root_manifest=root))
        )

    def test_camino_non_optional_fails(self):
        bindings = BINDINGS_MANIFEST.replace(
            "camino = { workspace = true, optional = true }",
            "camino.workspace = true",
        )
        self.assertTrue(any("camino" in f for f in self.failures(bindings=bindings)))

    def test_missing_bindgen_gate_fails(self):
        bindings = BINDINGS_MANIFEST.replace(
            'bindgen = ["uniffi/bindgen", "dep:camino"]', "bindgen = []"
        )
        self.assertTrue(any("bindgen" in f for f in self.failures(bindings=bindings)))

    def test_unsafe_keyword_fails(self):
        self.assertTrue(
            any("unsafe" in f for f in self.failures(lib_rs="pub unsafe fn f() {}\n"))
        )

    def test_missing_lint_inheritance_fails(self):
        wc_a = WC_A_MANIFEST.replace("[lints]\nworkspace = true\n", "")
        self.assertTrue(any("lints" in f for f in self.failures(wc_a=wc_a)))

    def test_workspace_package_alias_fails(self):
        root = ROOT_MANIFEST.replace(
            'uniffi = "0.28"', 'uniffi = { package = "other-crate", version = "0.28" }'
        )
        self.assertTrue(any("package" in f for f in self.failures(root_manifest=root)))

    def test_member_package_alias_fails(self):
        bindings = BINDINGS_MANIFEST.replace(
            "camino = { workspace = true, optional = true }",
            'camino = { package = "other-crate", workspace = true, optional = true }',
        )
        self.assertTrue(any("package" in f for f in self.failures(bindings=bindings)))

    def test_target_specific_package_alias_fails(self):
        wc_a = WC_A_MANIFEST + """
[target.'cfg(unix)'.dependencies]
uniffi = { package = "other-crate", version = "0.28" }
"""
        self.assertTrue(any("package" in f for f in self.failures(wc_a=wc_a)))

    def test_internal_package_alias_fails(self):
        bindings = BINDINGS_MANIFEST.replace(
            "wc-a.workspace = true",
            'wc-a = { package = "other-crate", path = "../wc-a" }',
        )
        self.assertTrue(any("package" in f for f in self.failures(bindings=bindings)))

    def test_workspace_registry_source_fails(self):
        root = ROOT_MANIFEST.replace(
            'uniffi = "0.28"',
            'uniffi = { version = "0.28", registry = "my-registry" }',
        )
        self.assertTrue(any("registry" in f for f in self.failures(root_manifest=root)))

    def test_workspace_registry_index_source_fails(self):
        root = ROOT_MANIFEST.replace(
            'camino = "1"',
            'camino = { version = "1", registry-index = "sparse+https://example.invalid/index/" }',
        )
        self.assertTrue(any("registry" in f for f in self.failures(root_manifest=root)))

    def test_target_specific_registry_source_fails(self):
        wc_a = WC_A_MANIFEST + """
[target.'cfg(unix)'.dev-dependencies]
camino = { version = "1", registry = "my-registry" }
"""
        self.assertTrue(any("registry" in f for f in self.failures(wc_a=wc_a)))

    def test_uniffi_dev_dependency_fails(self):
        bindings = BINDINGS_MANIFEST + """
[dev-dependencies]
uniffi.workspace = true
"""
        self.assertTrue(any("uniffi" in f for f in self.failures(bindings=bindings)))

    def test_uniffi_build_dependency_fails(self):
        bindings = BINDINGS_MANIFEST + """
[build-dependencies]
uniffi.workspace = true
"""
        self.assertTrue(any("uniffi" in f for f in self.failures(bindings=bindings)))

    def test_uniffi_target_specific_dependency_fails(self):
        bindings = BINDINGS_MANIFEST + """
[target.'cfg(unix)'.dependencies]
uniffi.workspace = true
"""
        self.assertTrue(any("uniffi" in f for f in self.failures(bindings=bindings)))

    def test_camino_dev_dependency_fails(self):
        bindings = BINDINGS_MANIFEST + """
[dev-dependencies]
camino = { workspace = true, optional = true }
"""
        self.assertTrue(any("camino" in f for f in self.failures(bindings=bindings)))

    def test_camino_build_dependency_fails(self):
        bindings = BINDINGS_MANIFEST + """
[build-dependencies]
camino = { workspace = true, optional = true }
"""
        self.assertTrue(any("camino" in f for f in self.failures(bindings=bindings)))

    def test_camino_target_specific_dependency_fails(self):
        bindings = BINDINGS_MANIFEST + """
[target.'cfg(unix)'.dependencies]
camino = { workspace = true, optional = true }
"""
        self.assertTrue(any("camino" in f for f in self.failures(bindings=bindings)))

    def test_uniffi_optional_fails(self):
        bindings = BINDINGS_MANIFEST.replace(
            "uniffi.workspace = true",
            "uniffi = { workspace = true, optional = true }",
        )
        self.assertTrue(any("optional" in f for f in self.failures(bindings=bindings)))

    def test_workspace_root_dependency_tables_fail(self):
        # External allowlist declarations belong only in
        # [workspace.dependencies]. Moving either crate to a root package
        # table (plain, dev, build, or target-specific) must fail even
        # though the central declaration remains present.
        tables = (
            "dependencies",
            "dev-dependencies",
            "build-dependencies",
            "target.'cfg(unix)'.dependencies",
            "target.'cfg(unix)'.dev-dependencies",
            "target.'cfg(unix)'.build-dependencies",
        )
        for name, version in (("uniffi", "0.28"), ("camino", "1")):
            for table in tables:
                with self.subTest(name=name, table=table):
                    root = ROOT_MANIFEST + f'\n[{table}]\n{name} = "{version}"\n'
                    failures = self.failures(root_manifest=root)
                    self.assertTrue(
                        any(
                            name in f and "[workspace.dependencies]" in f
                            for f in failures
                        ),
                        failures,
                    )

    def test_other_crate_external_dependencies_fail(self):
        for name in ("uniffi", "camino"):
            with self.subTest(name=name):
                wc_a = WC_A_MANIFEST + f"""
[dependencies]
{name}.workspace = true
"""
                failures = self.failures(wc_a=wc_a)
                self.assertTrue(
                    any(name in f and "wc-bindings" in f for f in failures),
                    failures,
                )

    def test_uniffi_explicit_non_optional_passes(self):
        bindings = BINDINGS_MANIFEST.replace(
            "uniffi.workspace = true",
            "uniffi = { workspace = true, optional = false }",
        )
        self.assertEqual(self.failures(bindings=bindings), [])

    def test_member_outside_repo_fails(self):
        root = ROOT_MANIFEST.replace(
            'members = ["crates/wc-a", "crates/wc-bindings"]',
            'members = ["crates/wc-a", "crates/wc-bindings", "../external-member"]',
        )
        self.assertTrue(
            any("outside crates" in f for f in self.failures(root_manifest=root))
        )

    def test_member_outside_crates_fails(self):
        root = ROOT_MANIFEST.replace(
            'members = ["crates/wc-a", "crates/wc-bindings"]',
            'members = ["crates/wc-a", "crates/wc-bindings", "tools/wc-x"]',
        )
        self.assertTrue(
            any("outside crates" in f for f in self.failures(root_manifest=root))
        )

    def test_member_symlink_escape_fails(self):
        root = self.build()
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(outside, ignore_errors=True))
        (outside / "Cargo.toml").write_text(
            '[package]\nname = "wc-link"\n\n[lints]\nworkspace = true\n',
            encoding="utf-8",
        )
        (outside / "src").mkdir()
        (outside / "src" / "lib.rs").write_text(
            "pub unsafe fn f() {}\n", encoding="utf-8"
        )
        (root / "crates" / "wc-link").symlink_to(outside, target_is_directory=True)
        manifest = (root / "Cargo.toml").read_text(encoding="utf-8").replace(
            'members = ["crates/wc-a", "crates/wc-bindings"]',
            'members = ["crates/wc-a", "crates/wc-bindings", "crates/wc-link"]',
        )
        (root / "Cargo.toml").write_text(manifest, encoding="utf-8")
        failures, _, _ = AUDIT.audit(root)
        self.assertTrue(any("outside crates" in f for f in failures))


if __name__ == "__main__":
    unittest.main()
