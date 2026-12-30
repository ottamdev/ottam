"""Contract tests; fake toolchains keep routing and failure tests inexpensive."""
import contextlib
import errno
import fcntl
import io
import os
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import subprocess
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
# Filtered runs build the fixture servers before testing; a fake cargo whose
# output is the test result lets those builds pass quietly.
BUILDS_PASS = '[[ "$1" == build ]] && exit 0\n'
# test-rust-core.sh reads the workspace's targets before anything else.
METADATA = '#!/bin/bash\n[[ "$1" == metadata ]] && { cat "$FAKE_METADATA"; exit 0; }\nprintf "%s\\n" "$*" >> calls\n'


def rust_package(root, name, *targets, sources=""):
    """A crate as `cargo metadata` lists it; targets are (kind, name) pairs."""
    directory = Path(root) / "fake-crates" / name
    (directory / "src").mkdir(parents=True, exist_ok=True)
    (directory / "src/any.rs").write_text(sources)
    return {"name": name, "manifest_path": str(directory / "Cargo.toml"),
            "targets": [{"kind": [kind], "name": target, "test": kind != "custom-build"} for kind, target in targets]}


def load_rust_targets():
    spec = importlib.util.spec_from_file_location("rust_targets", ROOT / "scripts/lib/rust_targets.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Workflows(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="ottam-workflows-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for directory in ("scripts/lib", ".githooks", "backend", "bin"):
            (self.root / directory).mkdir(parents=True)
        for name in ("test-app.sh", "test-rust-core.sh", "prune-rust-target.sh",
                     "lib/prune_rust_target.py", "lib/rust_targets.py", "check-migrations.sh", "check-secrets.sh", "lib/check_secrets.py",
                     "install-git-hooks.sh", "lib/xcode-developer-dir.sh",
                     "lib/swift-test.sh"):
            shutil.copy2(ROOT / "scripts" / name, self.root / "scripts" / name)
        shutil.copy2(ROOT / ".githooks/pre-commit", self.root / ".githooks/pre-commit")
        self.env = dict(os.environ, PATH=str(self.root / "bin") + ":" + os.environ["PATH"])
        self.env.pop("OTTAM_TEST_VERBOSE", None)
        self.env["GIT_CONFIG_GLOBAL"] = os.devnull
        self.env["GIT_CONFIG_NOSYSTEM"] = "1"
        self.write("bin/cargo", METADATA + 'exit "${FAKE_STATUS:-0}"\n')
        # The system python3 is an Xcode shim and fails under the fake Xcode.
        self.write("bin/python3", f'#!/bin/bash\nexec "{sys.executable}" "$@"\n')
        self.write_metadata()
        self.write("bin/swift", '#!/bin/bash\nprintf "%s\\n" "$*" > swift-args\ncat "$FAKE_OUTPUT"\nexit "${FAKE_STATUS:-0}"\n')
        developer = self.root / "Xcode.app/Contents/Developer"
        (developer / "Platforms/MacOSX.platform/Developer/Library/Frameworks/Testing.framework").mkdir(parents=True)
        self.env["DEVELOPER_DIR"] = str(developer)
        self.env["FAKE_OUTPUT"] = str(self.root / "output")
        self.write("output", "")

    def write(self, name, text):
        path = self.root / name
        path.write_text(text)
        path.chmod(0o755)

    def run_cmd(self, *args, status=0, cwd=None):
        result = subprocess.run(args, cwd=cwd or self.root, env=self.env, text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        self.assertEqual(result.returncode, status, result.stdout)
        return result.stdout

    def write_metadata(self, *extra):
        packages = [
            rust_package(self.root, "ottam-core", ("lib", "ottam_core"), ("test", "jsonl_protocol"),
                         sources="ottam-test-acp ottam-test-mcp"),
            rust_package(self.root, "ottam-storage", ("lib", "ottam_storage"), ("test", "chat_storage")),
            rust_package(self.root, "ottam-test-acp", ("bin", "ottam-test-acp")),
            rust_package(self.root, "ottam-test-mcp", ("bin", "ottam-test-mcp")),
            *extra]
        self.env["FAKE_METADATA"] = str(self.root / "metadata.json")
        self.write("metadata.json", json.dumps({"packages": packages}))

    def test_rust_routing(self):
        self.write("bin/cargo", METADATA + BUILDS_PASS + 'cat "$FAKE_OUTPUT"\nexit "${FAKE_STATUS:-0}"\n')
        self.write("output", "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n")
        fixtures = "build --quiet --workspace --bin ottam-test-acp --bin ottam-test-mcp --examples"
        # Core's library tests select every crate without a library, for its
        # features, and no other crate's tests.
        self.run_cmd("scripts/test-rust-core.sh", "--filter", "two words")
        calls = self.root / "backend/calls"
        self.assertEqual(calls.read_text().splitlines(), [
            fixtures, "test --quiet -p ottam-core -p ottam-test-acp -p ottam-test-mcp --lib two words --"])
        calls.unlink()
        self.run_cmd("scripts/test-rust-core.sh", "--test", "jsonl_protocol", "--filter", "agent")
        self.assertEqual(calls.read_text().splitlines(), [
            fixtures, "test --quiet --workspace --test jsonl_protocol agent -- --test-threads=4"])
        calls.unlink()
        # A crate that names no fixture binary builds none.
        result = self.run_cmd("scripts/test-rust-core.sh", "--test", "chat_storage")
        self.assertEqual(calls.read_text().splitlines(), [
            "test --quiet --workspace --test chat_storage --"])
        self.assertIn("PASS  ottam-storage / chat_storage", result)
        calls.unlink()
        # One that does builds only those it names.
        self.write_metadata(rust_package(self.root, "ottam-new", ("lib", "ottam_new"), ("test", "upstream"),
                                         sources='"ottam-test-mcp"'))
        self.run_cmd("scripts/test-rust-core.sh", "--test", "upstream")
        self.assertEqual(calls.read_text().splitlines(), [
            "build --quiet --workspace --bin ottam-test-mcp --examples",
            "test --quiet --workspace --test upstream --"])
        calls.unlink()
        # `--workspace --test` would run both of two same-named tests.
        self.write_metadata(rust_package(self.root, "ottam-new", ("test", "chat_storage")))
        result = self.run_cmd("scripts/test-rust-core.sh", "--test", "chat_storage", status=1)
        self.assertIn("'chat_storage' is in more than one crate", result)
        self.assertIn("ottam-new, ottam-storage", result)
        self.write_metadata()
        result = self.run_cmd("scripts/test-rust-core.sh", "--test", "no_such_test", status=64)
        self.assertIn("No integration test named 'no_such_test'", result)
        self.assertFalse(calls.exists())
        self.write("output", "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out; finished in 0.01s\n")
        result = self.run_cmd("scripts/test-rust-core.sh", "--test", "jsonl_protocol", "--filter", "typo", status=1)
        self.assertIn("0 tests matched filter 'typo'", result)
        calls.unlink()
        self.env["OTTAM_TEST_VERBOSE"] = "1"
        self.env["FAKE_STATUS"] = "17"
        self.run_cmd("scripts/test-rust-core.sh", "--lib", status=17)
        self.assertNotIn("--quiet", calls.read_text())

    def test_rust_gate_compares_test_features(self):
        self.write("bin/cargo", METADATA + '[[ "$1" == tree ]] || exit 0\n'
                   'case " $* " in *" --workspace "*) cat workspace-tree ;; *) cat library-tree ;; esac\n')
        for name in ("check-architecture-rules.sh", "check-diesel-schema.sh"):
            self.write("scripts/" + name, "#!/bin/bash\n")
        self.write_metadata()
        calls = self.root / "backend/calls"
        self.write("backend/library-tree", "ottam-core v1 []\ndep v1 [a] (*)\n")
        self.write("backend/workspace-tree", "ottam-core v1 []\ndep v1 [a,b]\n")
        result = self.run_cmd("scripts/test-rust-core.sh", "--rust-only", status=1)
        self.assertIn("so these build twice", result)
        self.assertIn("dep v1 [a]\n", result)
        self.assertEqual([call.split()[0] for call in calls.read_text().splitlines()], ["tree", "tree"])
        # Two empty listings are equal, but prove nothing.
        for empty in ("library-tree", "workspace-tree"):
            self.write("backend/library-tree", "ottam-core v1 []\n")
            self.write("backend/workspace-tree", "ottam-core v1 []\n")
            self.write("backend/" + empty, "")
            self.assertIn("were not compared", self.run_cmd("scripts/test-rust-core.sh", "--rust-only", status=1))
        # Equal features pass, and the gate runs every test Cargo lists.
        self.write("backend/library-tree", "ottam-core v1 []\n")
        self.write("backend/workspace-tree", "ottam-core v1 []\ndep v1 []\n")
        calls.unlink()
        self.run_cmd("scripts/test-rust-core.sh", "--rust-only")
        for test in ("chat_storage", "jsonl_protocol"):
            self.assertEqual(calls.read_text().count(f"--workspace --test {test}"), 1)

    def test_rust_targets_refuse_a_target_no_selection_runs(self):
        rust_targets = load_rust_targets()
        example = rust_package(self.root, "demo", ("lib", "renamed"), ("test", "in_a_folder"), ("example", "runs"))
        with self.assertRaisesRegex(ValueError, "no test selection runs example target 'runs'"):
            rust_targets.describe({"packages": [example]})
        # An example is only compiled unless its manifest asks for its tests.
        example["targets"][-1]["test"] = False
        self.assertEqual(rust_targets.describe({"packages": [example]}), [("test", "in_a_folder", "demo")])

    def test_ui_fixture_is_built_after_every_source_app_choice(self):
        script = (ROOT / "scripts/ui-test.sh").read_text()
        build = script[script.index("build_isolated_source_app() {"):script.index("build_fixture_agent() {")]
        self.assertNotIn("cargo build", build)
        run = script[script.index("run_registry_command() {"):]
        order = [run.index(step) for step in ("select_source_app ", "build_fixture_agent", "run_scenario_runner ")]
        self.assertEqual(order, sorted(order))

    def test_ci_surface_selection(self):
        spec = importlib.util.spec_from_file_location("ci_changes", ROOT / "scripts/ci/changes.py")
        changes = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(changes)
        cases = [
            (["README.md"], dict(rust=False, swift=False, docs=True)),
            (["backend/README.md"], dict(rust=False, swift=False, docs=True)),
            (["scripts/check-docs.sh"], dict(rust=False, swift=False, docs=True)),
            (["scripts/lib/check_docs.py"], dict(rust=False, swift=False, docs=True)),
            (["backend/crates/ottam-core/src/lib.rs"], dict(rust=True, swift=True, docs=False)),
            (["app/Sources/OttamApp/Main.swift"], dict(rust=True, swift=True, docs=False)),
            (["shared/Sources/OttamCore/Example.swift"], dict(rust=True, swift=True, docs=False)),
            (["scripts/check-protocol-alignment.sh"], dict(rust=True, swift=True, docs=False)),
            ([".github/workflows/full-tests.yml"], dict(rust=True, swift=True, docs=False)),
            (["rust-toolchain.toml"], dict(rust=True, swift=True, docs=False)),
            (["rust-toolchain"], dict(rust=True, swift=True, docs=False)),
            (["ui-testing/project.yml"], dict(rust=False, swift=False, docs=False)),
            (["ui-testing/README.md"], dict(rust=False, swift=False, docs=True)),
            (["ios/project.yml"], dict(rust=False, swift=False, docs=False)),
            ([], dict(rust=False, swift=False, docs=False)),
        ]
        for paths, expected in cases:
            self.assertEqual(changes.surfaces(paths), expected)

    def test_ci_branch_diff_includes_earlier_commits_and_deletions(self):
        self.env.pop("DEVELOPER_DIR", None)
        self.run_cmd("git", "init", "-q")
        self.run_cmd("git", "config", "user.name", "Contract Test")
        self.run_cmd("git", "config", "user.email", "test@example.invalid")
        self.run_cmd("git", "config", "commit.gpgsign", "false")
        self.write("README.md", "base\n")
        self.run_cmd("git", "add", "README.md")
        self.run_cmd("git", "commit", "-qm", "base")
        base = self.run_cmd("git", "rev-parse", "HEAD").strip()
        (self.root / "app").mkdir()
        self.write("app/Example.swift", "// changed\n")
        self.run_cmd("git", "add", "app/Example.swift")
        self.run_cmd("git", "commit", "-qm", "first change")
        self.run_cmd("git", "rm", "README.md")
        self.run_cmd("git", "commit", "-qm", "second change")
        result = self.run_cmd(sys.executable, str(ROOT / "scripts/ci/changes.py"), "--base", base)
        self.assertEqual(result, "rust=true\nswift=true\ndocs=true\n")
        self.run_cmd(sys.executable, str(ROOT / "scripts/ci/changes.py"), "--base", "missing-ref", status=1)

    def test_rust_readable_output(self):
        self.write("bin/cargo", METADATA + BUILDS_PASS
                   + 'cat "$FAKE_OUTPUT"\necho "warning: keep diagnostics" >&2\nexit "${FAKE_STATUS:-0}"\n')
        output = ("running 2 tests\n..\n"
                  "test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 3 filtered out; finished in 0.25s\n"
                  "running 0 tests\n"
                  "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n")
        self.write("output", output)
        result = self.run_cmd("scripts/test-rust-core.sh", "--lib")
        self.assertIn("PASS  ottam-core / library: 2 passed, 1 ignored, 3 filtered out (0.25s)", result)
        self.assertIn("warning: keep diagnostics", result)
        self.assertNotIn("running", result)
        self.assertEqual(result.count("PASS"), 1)
        self.env["FAKE_STATUS"] = "101"
        self.write("output", "injected_failure --- FAILED\nassertion failed: expected 2\n")
        result = self.run_cmd("scripts/test-rust-core.sh", "--lib", status=101)
        self.assertIn("FAIL  ottam-core / library", result)
        self.assertIn("assertion failed: expected 2", result)
        self.assertNotIn("PASS", result)
        last_log = (self.root / ".build/test-rust-core-last.log").read_text()
        self.assertIn("== ottam-core / library (failed)", last_log)
        self.assertIn("assertion failed: expected 2", last_log)
        self.env["OTTAM_TEST_VERBOSE"] = "1"
        self.env["FAKE_STATUS"] = "0"
        self.write("output", output)
        self.assertIn(output, self.run_cmd("scripts/test-rust-core.sh", "--lib"))

    def test_rust_filter_zero_match(self):
        self.write("bin/cargo", METADATA + 'cat "$FAKE_OUTPUT"\nexit 0\n')
        self.write("output", "running 0 tests\n"
                   "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.00s\n")
        result = self.run_cmd("scripts/test-rust-core.sh", "--filter", "typo", status=1)
        self.assertIn("FAIL  ottam-core / library [filter: typo]: 0 tests matched filter 'typo'", result)
        self.assertNotIn("PASS", result)
        self.assertIn("test-rust-core.sh: full log: .build/test-rust-core-last.log", result)
        self.assertIn("5 filtered out", (self.root / ".build/test-rust-core-last.log").read_text())
        self.assertIn("PASS  ottam-core / library: 0 passed", self.run_cmd("scripts/test-rust-core.sh", "--lib"))
        self.env["OTTAM_TEST_VERBOSE"] = "1"
        result = self.run_cmd("scripts/test-rust-core.sh", "--filter", "typo", status=1)
        self.assertIn("0 tests matched filter 'typo'", result)
        self.assertIn("5 filtered out", (self.root / ".build/test-rust-core-last.log").read_text())

    def test_rust_log_keeps_stderr(self):
        self.write("bin/cargo", METADATA + BUILDS_PASS + 'echo "error[E0425]: cannot find value" >&2\nexit 101\n')
        result = self.run_cmd("scripts/test-rust-core.sh", "--lib", status=101)
        self.assertIn("error[E0425]: cannot find value", result)
        last_log = (self.root / ".build/test-rust-core-last.log").read_text()
        self.assertIn("== ottam-core / library (failed)", last_log)
        self.assertIn("error[E0425]: cannot find value", last_log)

    def test_bad_rust_arguments(self):
        for args in (("--test",), ("--lib", "--test", "storage"), ("--unknown",),
                     ("--filter", "--lib"), ("--test", "-q"), ("--filter", "x", "--filter", "y")):
            self.run_cmd("scripts/test-rust-core.sh", *args, status=64)
        self.assertFalse((self.root / "backend/calls").exists())
        self.run_cmd("scripts/test-rust-core.sh", "--help")

    def test_full_rust_stages(self):
        for path in ROOT.glob("scripts/check-*.sh"):
            self.write("scripts/" + path.name, "#!/bin/bash\nexit 0\n")
        self.write("bin/cargo", METADATA + '[[ "$1" != tree ]] || echo "ottam-core v1 []"\n')
        self.write_metadata(rust_package(self.root, "ottam-protocol", ("lib", "ottam_protocol"), ("test", "artifacts")))
        self.run_cmd("scripts/test-rust-core.sh")
        calls = (self.root / "backend/calls").read_text()
        for expected in ("test --quiet --workspace --lib --bins", "--test artifacts",
                         "--test-threads=4", "test --quiet --workspace --doc",
                         "build --quiet -p ottam-core", "clippy --quiet --all-targets -- -D warnings"):
            self.assertIn(expected, calls)
        self.assertEqual(calls.count("--test jsonl_protocol"), 1)
        self.assertIn("OttamBackendClientTests", (self.root / "backend/swift-args").read_text())
        (self.root / "backend/swift-args").unlink()
        self.run_cmd("scripts/test-rust-core.sh", "--rust-only")
        self.assertFalse((self.root / "backend/swift-args").exists())
        self.run_cmd("scripts/test-rust-core.sh", "--rust-only", "--lib", status=64)


    def test_swift_success_and_verbose(self):
        output = ('◇ Test run started.\n◇ Suite "Example" started.\n'
                  '◇ Test case passing 1 argument value → \"line\nline\" started.\n'
                  '◇ Test example() started.\n✔ Test example() passed after 0.001 seconds.\n'
                  '✔ Suite "Example" passed after 0.001 seconds.\n'
                  '✔ Test run with 1 test passed after 0.001 seconds.\n')
        self.write("output", output)
        quiet = self.run_cmd("scripts/test-app.sh", "--filter", "Example")
        self.assertNotIn("example()", quiet)
        self.assertNotIn('Suite "Example"', quiet)
        self.assertIn("Test run with 1 test passed", quiet)
        log_notice = "test-app.sh: full log: .build/test-app-last.log\n"
        self.assertIn(log_notice, quiet)
        self.assertEqual((self.root / ".build/test-app-last.log").read_text(), output)
        verbose = self.run_cmd("scripts/test-app.sh", "--verbose", "--filter", "Example")
        self.assertEqual(verbose, output + log_notice)
        self.assertEqual((self.root / ".build/test-app-last.log").read_text(), output)
        self.assertNotIn("--verbose", (self.root / "swift-args").read_text())
        self.assertIn("--filter Example", (self.root / "swift-args").read_text())
        self.assertIn("-Xswiftc -warnings-as-errors", (self.root / "swift-args").read_text())

    def test_swift_failures(self):
        for output, code, expected in (
            ("◇ Test run started.\n✘ example: assertion failed\n✘ Test run with 1 test failed.\n", 1, 1),
            ("error: compile failed\n", 2, 2),
            ("◇ Test run started.\n", 0, 70),
            # Each test target reports for itself; one finishing hides nothing.
            ("◇ Test run started.\n✔ Test run with 5 tests in 1 suite passed after 0.001 seconds.\n"
             "◇ Test run started.\n", 0, 70),
            ("◇ Test run started.\n✔ Test run with 0 tests in 0 suites passed after 0.001 seconds.\n", 0, 65),
        ):
            self.write("output", output)
            self.env["FAKE_STATUS"] = str(code)
            result = self.run_cmd("scripts/test-app.sh", status=expected)
            self.assertIn(output.strip(), result)
            self.assertEqual((self.root / ".build/test-app-last.log").read_text(), output)

    def test_swift_filter_zero_match(self):
        output = "Build complete! (0.01 secs.)\nwarning: No matching test cases were run\n"
        self.write("output", output)
        result = self.run_cmd("scripts/test-app.sh", "--filter", "typo", status=65)
        self.assertIn("test-app.sh: 0 tests matched the filter", result)
        self.assertEqual((self.root / ".build/test-app-last.log").read_text(), output)
        self.assertIn("test-app.sh: no tests ran", self.run_cmd("scripts/test-app.sh", status=65))
        # A filter usually matches in one target; the others report 0 tests.
        self.write("output", "◇ Test run started.\n✔ Test run with 0 tests in 0 suites passed after 0.001 seconds.\n"
                   "◇ Test run started.\n✔ Test run with 1 test in 1 suite passed after 0.001 seconds.\n")
        self.run_cmd("scripts/test-app.sh", "--filter", "Example")

    def test_ios_simulator_choice(self):
        spec = importlib.util.spec_from_file_location("ios_simulator", ROOT / "scripts/lib/ios_simulator.py")
        simulator = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(simulator)

        def device(udid, kind, name=None, state="Shutdown"):
            return {"udid": udid, "name": name or kind.replace("-", " "), "state": state,
                    "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType." + kind}

        prefix = "com.apple.CoreSimulator.SimRuntime."
        listing = {"devices": {
            prefix + "iOS-18-5": [device("old", "iPhone-16", state="Booted")],
            prefix + "iOS-27-0": [device("ipad", "iPad-A16", name="iPhone stand-in", state="Booted"),
                                  device("pro", "iPhone-18-Pro"), device("mine", "iPhone-17", name="Test phone")],
            prefix + "iOS-27-3": [device("newest", "iPhone-18-Pro")],
            prefix + "watchOS-27-3": [device("watch", "Apple-Watch-Series-12-46mm")],
        }}
        choose = simulator.choose
        # Not the booted phone on an unsupported iOS, nor an iPad by name.
        self.assertEqual(choose(listing, (27, 3)), "newest")
        # Nothing newer than the selected Xcode's SDK.
        self.assertEqual(choose(listing, (27, 1)), "pro")
        listing["devices"][prefix + "iOS-27-0"][2]["state"] = "Booted"
        self.assertEqual(choose(listing, (27, 3)), "mine")
        self.assertEqual(choose(listing, (27, 3), "iPhone 18 Pro"), "newest")
        self.assertEqual(choose(listing, (27, 3), "pro"), "pro")
        for sdk, wanted, message in (((27, 3), "iPhone 16", "'iPhone 16' runs iOS 18.5; iOS 26.0 or later is needed"),
                                     ((27, 3), "iPhone 4", "no iOS Simulator named 'iPhone 4'"),
                                     ((26, 5), "", "no iPhone simulator with iOS 26.0 to 26.5 is installed")):
            with self.assertRaises(LookupError) as failure:
                choose(listing, sdk, wanted)
            self.assertEqual(str(failure.exception), message)
        self.assertEqual(simulator.major_minor("27.2.1"), (27, 2))

    def test_hooks(self):
        self.env.pop("DEVELOPER_DIR", None)
        self.run_cmd("git", "init", "-q")
        self.run_cmd("git", "config", "user.name", "Contract Test")
        self.run_cmd("git", "config", "user.email", "test@example.invalid")
        self.run_cmd("git", "config", "commit.gpgsign", "false")
        self.run_cmd("scripts/install-git-hooks.sh")
        self.run_cmd("scripts/install-git-hooks.sh")
        self.write("scripts/check-docs.sh", '#!/bin/bash\necho docs-checked\nexit "${DOCS_STATUS:-0}"\n')
        self.write("plain.txt", "clean\n")
        self.run_cmd("git", "add", "plain.txt")
        self.assertNotIn("docs-checked", self.run_cmd("git", "commit", "-qm", "plain"))
        self.write("space name.md", "clean\n")
        self.run_cmd("git", "add", "space name.md")
        self.env["DOCS_STATUS"] = "1"
        self.assertIn("docs-checked", self.run_cmd("git", "commit", "-qm", "docs", status=1))
        self.env["DOCS_STATUS"] = "0"
        self.run_cmd("git", "add", "scripts", ".githooks")
        self.run_cmd("git", "commit", "-qm", "hooks")
        linked = self.root / "linked"
        self.run_cmd("git", "worktree", "add", "-qb", "linked", str(linked))
        self.run_cmd("scripts/install-git-hooks.sh", cwd=linked)
        (linked / "bad.txt").write_text("trailing  \n")
        self.run_cmd("git", "add", "bad.txt", cwd=linked)
        self.run_cmd("git", "commit", "-qm", "bad", cwd=linked, status=1)
        absolute = str(self.root / ".githooks")
        self.run_cmd("git", "config", "core.hooksPath", absolute)
        self.run_cmd("scripts/install-git-hooks.sh")
        self.run_cmd("scripts/install-git-hooks.sh", cwd=linked)
        self.assertEqual(self.run_cmd("git", "config", "core.hooksPath").strip(), absolute)
        self.run_cmd("git", "config", "core.hooksPath", str(self.root / "backend"))
        self.run_cmd("scripts/install-git-hooks.sh", status=1)
        self.run_cmd("git", "config", "core.hooksPath", "custom")
        self.run_cmd("scripts/install-git-hooks.sh", status=1)
        self.assertEqual(self.run_cmd("git", "config", "core.hooksPath").strip(), "custom")

    def test_migrations_are_append_only(self):
        self.env.pop("DEVELOPER_DIR", None)
        self.run_cmd("git", "init", "-q")
        self.run_cmd("git", "config", "user.name", "Contract Test")
        self.run_cmd("git", "config", "user.email", "test@example.invalid")
        self.run_cmd("git", "config", "commit.gpgsign", "false")
        self.run_cmd("git", "commit", "-q", "--allow-empty", "-m", "base")
        self.run_cmd("scripts/install-git-hooks.sh")
        migrations = self.root / "backend/crates/ottam-storage/migrations"
        first = migrations / "00000000000001_first"
        first.mkdir(parents=True)
        (first / "up.sql").write_text("CREATE TABLE a (id TEXT);\n")
        self.run_cmd("git", "add", "-A", str(migrations))
        self.run_cmd("git", "commit", "-qm", "add first")
        # Pre-commit refuses an edit to a committed migration.
        (first / "down.sql").write_text("DROP TABLE a;\n")
        self.run_cmd("git", "add", "-A", str(migrations))
        self.assertIn("append-only", self.run_cmd("git", "commit", "-qm", "edit", status=1))
        (first / "down.sql").unlink()
        (first / "up.sql").write_text("CREATE TABLE a (id TEXT, b TEXT);\n")
        self.run_cmd("git", "add", "-A", str(migrations))
        self.assertIn("M backend/crates/ottam-storage/migrations/00000000000001_first/up.sql",
                      self.run_cmd("git", "commit", "-qm", "edit", status=1))
        self.env["OTTAM_ALLOW_MIGRATION_EDIT"] = "1"
        self.run_cmd("git", "commit", "-qm", "approved reset")
        self.env.pop("OTTAM_ALLOW_MIGRATION_EDIT")
        second = migrations / "00000000000002_second"
        second.mkdir()
        (second / "up.sql").write_text("CREATE TABLE b (id TEXT);\n")
        self.run_cmd("git", "add", "-A", str(migrations))
        self.run_cmd("git", "commit", "-qm", "add second")
        # CI compares the range with its base: a hook bypass that edits a
        # migration the base has is caught, while a migration the range adds
        # may change within it.
        self.assertIn("M backend/crates/ottam-storage/migrations/00000000000001_first/up.sql",
                      self.run_cmd("scripts/check-migrations.sh", "HEAD~2", "HEAD", status=1))
        self.run_cmd("scripts/check-migrations.sh", "HEAD~3", "HEAD")
        self.run_cmd("scripts/check-migrations.sh", "HEAD~1", "HEAD")

    def test_migrations_move_between_roots_only_unchanged(self):
        self.env.pop("DEVELOPER_DIR", None)
        self.run_cmd("git", "init", "-q")
        self.run_cmd("git", "config", "user.name", "Contract Test")
        self.run_cmd("git", "config", "user.email", "test@example.invalid")
        self.run_cmd("git", "config", "commit.gpgsign", "false")
        self.run_cmd("git", "commit", "-q", "--allow-empty", "-m", "base")
        self.run_cmd("scripts/install-git-hooks.sh")
        old = "backend/crates/ottam-core/migrations"
        new = "backend/crates/ottam-storage/migrations"
        first = self.root / old / "00000000000001_first"
        first.mkdir(parents=True)
        (first / "up.sql").write_text("CREATE TABLE a (id TEXT);\n")
        self.run_cmd("git", "add", "-A", old)
        # History from before the move, when the retired root was current.
        self.run_cmd("git", "commit", "-q", "--no-verify", "-m", "add first")
        (self.root / new).parent.mkdir(parents=True)
        # An exact move keeps every path below the root and every byte.
        self.run_cmd("git", "mv", old, new)
        self.run_cmd("git", "commit", "-qm", "move")
        self.run_cmd("scripts/check-migrations.sh", "HEAD~1", "HEAD")
        self.run_cmd("git", "tag", "moved")
        # The retired root takes no file: not a new migration...
        second = self.root / old / "00000000000002_second"
        second.mkdir(parents=True)
        (second / "up.sql").write_text("CREATE TABLE b (id TEXT);\n")
        self.run_cmd("git", "add", "-A", old)
        added = f"A {old}/00000000000002_second/up.sql"
        self.assertIn(added, self.run_cmd("git", "commit", "-qm", "add to retired", status=1))
        self.run_cmd("git", "commit", "-q", "--no-verify", "-m", "add to retired")
        self.assertIn(added, self.run_cmd("scripts/check-migrations.sh", "moved", "HEAD",
                                          status=1))
        # ...and not a migration moved back, even unchanged.
        self.run_cmd("git", "reset", "-q", "--hard", "moved")
        (self.root / old).parent.mkdir(parents=True, exist_ok=True)
        self.run_cmd("git", "mv", new, old)
        back = f"A {old}/00000000000001_first/up.sql"
        output = self.run_cmd("git", "commit", "-qm", "move back", status=1)
        self.assertIn(back, output)
        self.assertIn(f"D {new}/00000000000001_first/up.sql", output)
        self.run_cmd("git", "commit", "-q", "--no-verify", "-m", "move back")
        self.assertIn(back, self.run_cmd("scripts/check-migrations.sh", "moved", "HEAD",
                                         status=1))
        self.run_cmd("git", "reset", "-q", "--hard", "moved")
        # A move that also edits a committed migration is refused by the hook
        # and, when the hook is bypassed, by the range check.
        self.run_cmd("git", "reset", "-q", "--hard", "HEAD~1")
        (self.root / new).parent.mkdir(parents=True, exist_ok=True)
        self.run_cmd("git", "mv", old, new)
        (self.root / new / "00000000000001_first/up.sql").write_text(
            "CREATE TABLE a (id TEXT, b TEXT);\n")
        self.run_cmd("git", "add", "-A", new)
        edited = f"A {new}/00000000000001_first/up.sql"
        self.assertIn(edited, self.run_cmd("git", "commit", "-qm", "move and edit", status=1))
        self.run_cmd("git", "commit", "-q", "--no-verify", "-m", "move and edit")
        self.assertIn(edited, self.run_cmd("scripts/check-migrations.sh", "HEAD~1", "HEAD",
                                           status=1))

    def test_secrets_are_refused(self):
        self.env.pop("DEVELOPER_DIR", None)
        self.run_cmd("git", "init", "-q")
        self.run_cmd("git", "config", "user.name", "Contract Test")
        self.run_cmd("git", "config", "user.email", "test@example.invalid")
        self.run_cmd("git", "config", "commit.gpgsign", "false")
        self.run_cmd("git", "commit", "-q", "--allow-empty", "-m", "base")
        self.run_cmd("scripts/install-git-hooks.sh")
        # Built by concatenation so this file holds no matching token.
        token = "gh" + "p_" + "A1b2C3d4" * 5
        (self.root / "config.txt").write_text("clean\nkey = " + token + "\n")
        self.run_cmd("git", "add", "config.txt")
        output = self.run_cmd("git", "commit", "-qm", "leak", status=1)
        self.assertIn("config.txt:2: GitHub token", output)
        self.assertNotIn(token, output)
        # The allow marker counts only in test files.
        allowed = "key = " + token + "  # secret-scan: allow\n"
        (self.root / "config.txt").write_text(allowed)
        self.run_cmd("git", "add", "config.txt")
        self.assertIn("config.txt:1: GitHub token",
                      self.run_cmd("git", "commit", "-qm", "marked", status=1))
        self.run_cmd("git", "rm", "-qf", "--cached", "config.txt")
        (self.root / "config.txt").unlink()
        (self.root / "tests").mkdir()
        (self.root / "tests/fixture.txt").write_text(allowed)
        self.run_cmd("git", "add", "tests/fixture.txt")
        self.run_cmd("git", "commit", "-qm", "fixture")
        (self.root / ".credentials.json").write_text("{}\n")
        self.run_cmd("git", "add", "-f", ".credentials.json")
        self.assertIn(".credentials.json: credentials file",
                      self.run_cmd("git", "commit", "-qm", "creds", status=1))
        self.run_cmd("git", "rm", "-q", "--cached", ".credentials.json")
        (self.root / ".env").write_text("NAME=value\n")
        self.run_cmd("git", "add", "-f", ".env")
        self.assertIn(".env: environment file", self.run_cmd("git", "commit", "-qm", "env", status=1))
        self.run_cmd("git", "rm", "-q", "--cached", ".env")
        (self.root / ".env.example").write_text("NAME=\n")
        self.run_cmd("git", "add", "-f", ".env.example")
        self.run_cmd("git", "commit", "-qm", "example")
        # CI checks the range, so a hook bypass is still caught.
        (self.root / "notes.txt").write_text("-----BEGIN OPENSSH " + "PRIVATE KEY-----\n")
        self.run_cmd("git", "add", "notes.txt")
        self.run_cmd("git", "commit", "-qm", "bypass", "--no-verify")
        self.assertIn("notes.txt:1: private key block",
                      self.run_cmd("scripts/check-secrets.sh", "HEAD~1", "HEAD", status=1))
        self.run_cmd("scripts/check-secrets.sh", "HEAD~2", "HEAD~1")

    def test_secret_scan_survives_git_config_and_odd_input(self):
        self.env.pop("DEVELOPER_DIR", None)
        self.run_cmd("git", "init", "-q")
        self.run_cmd("git", "config", "user.name", "Contract Test")
        self.run_cmd("git", "config", "user.email", "test@example.invalid")
        self.run_cmd("git", "config", "commit.gpgsign", "false")
        (self.root / "config").symlink_to("elsewhere")
        self.run_cmd("git", "add", "config")
        self.run_cmd("git", "commit", "-qm", "base")
        token = "gh" + "p_" + "A1b2C3d4" * 5

        def refused(path, expected):
            self.run_cmd("git", "add", "-f", "--", path)
            output = self.run_cmd("scripts/check-secrets.sh", "--staged", status=1)
            self.assertIn(expected, output)
            self.assertNotIn(token, output)
            self.run_cmd("git", "reset", "-q")
            (self.root / path).unlink()

        (self.root / "plain.txt").write_text(token + "\n")
        for setting in ("diff.noprefix", "diff.mnemonicPrefix"):
            self.run_cmd("git", "config", setting, "true")
            self.run_cmd("git", "add", "plain.txt")
            self.assertIn("plain.txt:1: GitHub token",
                          self.run_cmd("scripts/check-secrets.sh", "--staged", status=1))
            self.run_cmd("git", "config", "--unset", setting)
        self.run_cmd("git", "reset", "-q")
        (self.root / "plain.txt").unlink()
        # Quoted names: non-ASCII, and a double quote git always escapes.
        (self.root / "é.txt").write_text(token + "\n")
        refused("é.txt", "é.txt:1: GitHub token")
        (self.root / 'say "hi".txt').write_text(token + "\n")
        refused('say "hi".txt', 'say "hi".txt:1: GitHub token')
        # An added line reading like a file header must not end the file.
        (self.root / "notes.md").write_text("++ b/x\n--- a/y\n" + token + "\n")
        refused("notes.md", "notes.md:3: GitHub token")
        # Binary and empty files have no content header; names still count.
        (self.root / "cert.p12").write_bytes(b"\0\1binary")
        refused("cert.p12", "cert.p12: key or certificate bundle")
        (self.root / ".env").write_text("")
        refused(".env", ".env: environment file")
        # Names match without case, and a bare trailing dot still counts.
        (self.root / "KEY.P12").write_bytes(b"\0\1binary")
        refused("KEY.P12", "KEY.P12: key or certificate bundle")
        (self.root / ".env.").write_text("NAME=value\n")
        refused(".env.", ".env.: environment file")
        # A `-diff` attribute must not hide text content.
        (self.root / ".gitattributes").write_text("* -diff\n")
        (self.root / "hidden.txt").write_text(token + "\n")
        refused("hidden.txt", "hidden.txt:1: GitHub token")
        (self.root / ".gitattributes").unlink()
        # A symlink replaced by a file is a type change.
        (self.root / "config").unlink()
        (self.root / "config").write_text(token + "\n")
        self.run_cmd("git", "add", "config")
        self.assertIn("config:1: GitHub token",
                      self.run_cmd("scripts/check-secrets.sh", "--staged", status=1))

    def test_secret_scan_reads_each_commit_in_a_range(self):
        self.env.pop("DEVELOPER_DIR", None)
        self.run_cmd("git", "init", "-q", "-b", "main")
        self.run_cmd("git", "config", "user.name", "Contract Test")
        self.run_cmd("git", "config", "user.email", "test@example.invalid")
        self.run_cmd("git", "config", "commit.gpgsign", "false")
        (self.root / "notes.txt").write_text("one\n")
        self.run_cmd("git", "add", "notes.txt")
        self.run_cmd("git", "commit", "-qm", "base")
        token = "gh" + "p_" + "A1b2C3d4" * 5
        # A token added and then removed still reached the remote.
        (self.root / "notes.txt").write_text("one\n" + token + "\n")
        self.run_cmd("git", "commit", "-qam", "leak")
        (self.root / "notes.txt").write_text("one\n")
        self.run_cmd("git", "commit", "-qam", "unleak")
        output = self.run_cmd("scripts/check-secrets.sh", "HEAD~2", "HEAD", status=1)
        self.assertIn("notes.txt:2: GitHub token", output)
        self.assertNotIn(token, output)
        self.run_cmd("scripts/check-secrets.sh", "HEAD~1", "HEAD")
        # A merge is judged by what its resolution adds beyond the merge.
        self.run_cmd("git", "reset", "-q", "--hard", "HEAD~2")
        self.run_cmd("git", "checkout", "-qb", "side")
        (self.root / "side.txt").write_text("side\n")
        self.run_cmd("git", "add", "side.txt")
        self.run_cmd("git", "commit", "-qm", "side")
        self.run_cmd("git", "checkout", "-q", "main")
        (self.root / "main.txt").write_text("main\n")
        self.run_cmd("git", "add", "main.txt")
        self.run_cmd("git", "commit", "-qm", "main")
        self.run_cmd("git", "merge", "-q", "--no-ff", "-m", "clean merge", "side")
        self.run_cmd("scripts/check-secrets.sh", "HEAD~2", "HEAD")
        self.run_cmd("git", "reset", "-q", "--hard", "HEAD~1")
        self.run_cmd("git", "merge", "-q", "--no-ff", "--no-commit", "side")
        (self.root / "side.txt").write_text("side\n" + token + "\n")
        self.run_cmd("git", "add", "side.txt")
        self.run_cmd("git", "commit", "-qm", "evil merge", "--no-verify")
        self.assertIn("side.txt:2: GitHub token",
                      self.run_cmd("scripts/check-secrets.sh", "HEAD~2", "HEAD", status=1))


def load_pruner():
    spec = importlib.util.spec_from_file_location(
        "prune_rust_target", ROOT / "scripts/lib/prune_rust_target.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


PRUNER = load_pruner()
KIB = 1024
UNIT = 128 * KIB
LOCKS = (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock")


class RustTargetPruning(unittest.TestCase):
    """A fake Cargo target: no cargo runs, the pruner only sees files."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="ottam-prune-")
        self.addCleanup(temp.cleanup)
        self.temp = Path(temp.name)
        self.target = self.temp / "target"
        self.profile = self.target / "debug"
        self.make_target(self.target)

    def make_target(self, target, profile="debug"):
        """One profile dir with a dependency and three incremental units."""
        profile = target / profile
        for name in (".fingerprint/dep-0123456789abcdef", "deps", "incremental"):
            (profile / name).mkdir(parents=True)
        for name in LOCKS:
            (profile / name).touch()
        (target / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55\n")
        self.blob(profile / ".fingerprint/dep-0123456789abcdef/lib-dep", KIB)
        self.blob(profile / "deps/libdep-0123456789abcdef.rlib", 64 * KIB)
        # Incremental units, compiled oldest to newest.
        for age, name in enumerate(("old", "middle", "new")):
            self.unit(profile, name, 1000 * (age + 1))

    def blob(self, path, size):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(os.urandom(size))

    def unit(self, profile, name, mtime, size=UNIT):
        unit = profile / "incremental" / f"{name}-1abc"
        self.blob(unit / "s-session/query-cache.bin", size)
        for path in (unit / "s-session/query-cache.bin", unit / "s-session", unit):
            os.utime(path, (mtime, mtime))
        return unit

    def usage(self, target=None, omit=()):
        dirs = PRUNER.Dirs()
        try:
            return PRUNER.Usage(dirs, dirs.open_target(str(target or self.target)), omit=omit)
        finally:
            dirs.close_all()

    def used(self, target=None):
        return self.usage(target).used

    def prune(self, cap, status=0):
        result = subprocess.run(
            [sys.executable, str(ROOT / "scripts/lib/prune_rust_target.py"), str(self.target), str(cap)],
            text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=30)
        self.assertEqual(result.returncode, status, result.stdout)
        return result.stdout

    def prune_here(self, cap):
        """Prune in this process, so a test can patch the module; returns the notices."""
        output = io.StringIO()
        with contextlib.redirect_stderr(output):
            self.assertEqual(PRUNER.main(["prune_rust_target.py", str(self.target), str(cap)]), 0)
        return output.getvalue()

    def units(self, profile=None):
        return sorted(path.name for path in ((profile or self.profile) / "incremental").iterdir())

    def files(self, top):
        return sorted(str(path.relative_to(top)) for path in top.rglob("*"))

    @contextlib.contextmanager
    def hold(self, path):
        """Hold one lock the way a running Cargo does."""
        descriptor = os.open(path, os.O_RDONLY)
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX)
            yield
        finally:
            os.close(descriptor)

    def test_under_the_cap_nothing_changes(self):
        self.assertEqual(self.prune(self.used()), "")
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_oldest_incremental_goes_first_down_to_the_watermark(self):
        used = self.used()
        # The watermark falls between removing one unit and removing two.
        cap = int((used - 1.5 * UNIT) / PRUNER.LOW_WATERMARK)
        self.assertLess(cap, used)
        output = self.prune(cap)
        self.assertIn("removed 2 incremental dirs", output)
        self.assertEqual(self.units(), ["new-1abc"])
        self.assertTrue((self.profile / "deps/libdep-0123456789abcdef.rlib").exists())
        self.assertFalse((self.profile / PRUNER.TRASH).exists())
        self.assertLessEqual(self.used(), cap * PRUNER.LOW_WATERMARK)

    def test_a_full_clean_keeps_only_the_locks_when_incremental_is_not_enough(self):
        output = self.prune(32 * KIB)
        self.assertIn("next build is cold", output)
        self.assertEqual(sorted(path.name for path in self.profile.iterdir()), sorted(LOCKS))
        self.assertEqual(sorted(path.name for path in self.target.iterdir()), ["CACHEDIR.TAG", "debug"])

    def test_a_hard_link_into_deps_frees_nothing_until_both_names_go(self):
        # rustc hard-links incremental work products into deps/. Larger units
        # keep the margins clear of dir sizes, which are 4 KiB each on ext4.
        self.unit(self.profile, "old", 1000, 4 * UNIT)
        self.unit(self.profile, "middle", 2000, 4 * UNIT)
        shared = self.profile / "incremental/old-1abc/s-session/query-cache.bin"
        os.link(shared, self.profile / "deps/dep-0123456789abcdef.object.o")
        used = self.used()
        # The watermark needs almost one large unit's bytes back. Counting the
        # linked bytes as freed would stop after the oldest unit.
        cap = int((used - 4 * UNIT + 4 * KIB) / PRUNER.LOW_WATERMARK)
        self.assertLess(cap, used)
        output = self.prune(cap)
        self.assertIn("removed 2 incremental dirs", output)
        self.assertEqual(self.units(), ["new-1abc"])
        self.assertTrue((self.profile / "deps/dep-0123456789abcdef.object.o").exists())

    def test_a_held_lock_skips_without_waiting(self):
        for name in LOCKS:
            with self.subTest(lock=name), self.hold(self.profile / name):
                output = self.prune(32 * KIB)
                self.assertIn(f"{name} is held by a running Cargo", output)
                self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_a_missing_lock_file_skips(self):
        (self.profile / ".cargo-artifact-lock").unlink()
        output = self.prune(32 * KIB)
        self.assertIn(".cargo-artifact-lock is missing", output)
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_an_unfamiliar_layout_skips(self):
        shutil.rmtree(self.profile)
        self.blob(self.target / "unknown/data.bin", UNIT)
        output = self.prune(32 * KIB)
        self.assertIn("no Cargo profile dir found", output)
        self.assertTrue((self.target / "unknown/data.bin").exists())

    def test_every_profile_and_triple_dir_must_be_lockable(self):
        triple = self.target / "aarch64-apple-darwin/debug"
        (triple / ".fingerprint").mkdir(parents=True)
        for name in LOCKS:
            (triple / name).touch()
        with self.hold(triple / ".cargo-build-lock"):
            self.assertIn("is held by a running Cargo", self.prune(32 * KIB))
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_leftover_trash_under_a_held_lock_stays_and_says_why(self):
        # What an interrupted prune leaves behind.
        self.blob(self.profile / PRUNER.TRASH / "1-old-1abc/s-session/query-cache.bin", UNIT)
        with self.hold(self.profile / ".cargo-build-lock"):
            output = self.prune(self.used() * 2)
        self.assertIn("left the trash of an earlier prune in place", output)
        self.assertIn(".cargo-build-lock is held by a running Cargo", output)
        self.assertTrue((self.profile / PRUNER.TRASH).exists())

    def test_leftover_trash_is_emptied_first(self):
        self.blob(self.profile / PRUNER.TRASH / "1-old-1abc/s-session/query-cache.bin", UNIT)
        self.assertEqual(self.prune(self.used() * 2), "")
        self.assertFalse((self.profile / PRUNER.TRASH).exists())
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_a_profile_that_appears_after_the_locks_is_never_touched(self):
        release = self.target / "release"
        real_lock = PRUNER.lock

        def lock_then_start_a_release_build(dirs, profiles):
            real_lock(dirs, profiles)
            # A Cargo starting now locks release/, which this prune never saw.
            self.make_target(self.target, "release")

        with mock.patch.object(PRUNER, "lock", lock_then_start_a_release_build):
            output = self.prune_here(32 * KIB)
        self.assertIn("next build is cold", output)
        self.assertIn("left release in place", output)
        self.assertEqual(sorted(path.name for path in self.profile.iterdir()), sorted(LOCKS))
        self.assertEqual(self.units(release), ["middle-1abc", "new-1abc", "old-1abc"])
        self.assertTrue((release / "deps/libdep-0123456789abcdef.rlib").exists())

    def test_a_symlinked_incremental_dir_is_never_followed(self):
        outside = self.temp / "another-checkout-cache"
        shutil.move(str(self.profile / "incremental"), str(outside))
        (self.profile / "incremental").symlink_to(outside)
        before = self.files(outside)
        # Trash holding a link into the same cache is unlinked, not emptied.
        (self.profile / PRUNER.TRASH).mkdir()
        (self.profile / PRUNER.TRASH / "1-link").symlink_to(outside)
        output = self.prune(32 * KIB)
        self.assertIn("skipped debug/incremental: debug/incremental is not a real directory", output)
        self.assertEqual(self.files(outside), before)
        self.assertFalse((self.profile / PRUNER.TRASH).exists())

    def test_a_cross_device_rename_skips_without_failing_the_build(self):
        error = OSError(errno.EXDEV, os.strerror(errno.EXDEV))
        with mock.patch.object(PRUNER.os, "rename", side_effect=error):
            output = self.prune_here(32 * KIB)
        self.assertIn("pruning was skipped: EXDEV", output)
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_a_lock_error_skips_without_failing_the_build(self):
        error = OSError(errno.ENOLCK, os.strerror(errno.ENOLCK))
        with mock.patch.object(PRUNER.fcntl, "flock", side_effect=error):
            output = self.prune_here(32 * KIB)
        self.assertIn(".cargo-lock could not be locked", output)
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def on_linux_mounts(self, table, mount_of=lambda status: 40):
        """Run as on Linux with a stubbed mount table and per-dir mount IDs."""
        mountinfo = self.temp / "mountinfo"
        mountinfo.write_text(table)
        stack = contextlib.ExitStack()
        stack.enter_context(mock.patch.object(PRUNER, "PLATFORM", "linux"))
        stack.enter_context(mock.patch.object(PRUNER, "MOUNTINFO", str(mountinfo)))
        stack.enter_context(mock.patch.object(
            PRUNER, "mount_id", lambda descriptor: mount_of(os.fstat(descriptor))))
        return stack

    LOCAL = "22 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n40 22 8:1 /home /home rw - ext4 /dev/sda1 rw\n"

    def test_mount_ids_and_filesystems_are_read_from_proc(self):
        fdinfo = self.temp / "fdinfo"
        fdinfo.mkdir()
        (fdinfo / "7").write_text("pos:\t0\nflags:\t02304000\nmnt_id:\t40\nino:\t12\n")
        with mock.patch.object(PRUNER, "FDINFO", str(fdinfo)):
            self.assertEqual(PRUNER.mount_id(7), 40)
            self.assertIsNone(PRUNER.mount_id(8))
        table = self.temp / "mountinfo"
        table.write_text(self.LOCAL + "41 40 0:50 / /home/nfs rw - nfs4 server.example.invalid:/export rw\n")
        self.assertEqual(PRUNER.filesystem_type(41, str(table)), "nfs4")
        self.assertEqual(PRUNER.filesystem_type(40, str(table)), "ext4")
        self.assertIsNone(PRUNER.filesystem_type(99, str(table)))
        self.assertIsNone(PRUNER.filesystem_type(40, str(self.temp / "no-mountinfo")))

    def test_nfs_targets_are_skipped_on_linux(self):
        table = self.LOCAL.replace("40 22 8:1 /home /home rw - ext4 /dev/sda1",
                                   "40 22 0:50 / /home rw - nfs4 server.example.invalid:/export")
        with self.on_linux_mounts(table):
            output = self.prune_here(32 * KIB)
        self.assertIn("it is on NFS, where Cargo takes no locks", output)
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_an_unclassified_filesystem_is_skipped_on_linux(self):
        for table in (self.LOCAL.replace("40 22", "41 22"), ""):
            with self.subTest(table=table), self.on_linux_mounts(table):
                output = self.prune_here(32 * KIB)
                self.assertIn("could not be classified from the mount table", output)
                self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_a_dir_on_another_mount_of_the_same_device_is_never_entered(self):
        # A bind mount keeps st_dev; only the mount ID shows the boundary.
        bound = os.stat(self.profile / "incremental").st_ino
        with self.on_linux_mounts(self.LOCAL, lambda status: 41 if status.st_ino == bound else 40):
            output = self.prune_here(32 * KIB)
        self.assertIn("skipped debug/incremental: debug/incremental is on another mount", output)
        self.assertIn("left debug/incremental in place", output)
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])
        self.assertFalse((self.profile / "deps").exists())

    def test_a_profile_nested_after_the_ambiguity_check_stays(self):
        nested = self.profile / "aarch64-apple-darwin"
        real_check = PRUNER.nested_profile

        def check_then_start_a_cross_build(dirs, profile):
            found = real_check(dirs, profile)
            if profile.label == "debug" and not nested.exists():
                self.make_target(nested, "debug")
            return found

        with mock.patch.object(PRUNER, "nested_profile", check_then_start_a_cross_build):
            output = self.prune_here(32 * KIB)
        self.assertIn("next build is cold", output)
        self.assertIn("left debug/aarch64-apple-darwin in place", output)
        self.assertEqual(self.units(nested / "debug"), ["middle-1abc", "new-1abc", "old-1abc"])
        self.assertTrue((nested / "debug/.cargo-build-lock").exists())
        self.assertFalse((self.profile / "deps").exists())

    def test_a_mount_below_a_full_clean_candidate_keeps_the_candidate(self):
        external = self.profile / "deps/external"
        self.blob(external / "shared.bin", KIB)
        mounted = os.stat(external).st_ino
        with self.on_linux_mounts(self.LOCAL, lambda status: 41 if status.st_ino == mounted else 40):
            output = self.prune_here(32 * KIB)
        self.assertIn("left debug/deps in place: debug/deps/external is on another mount", output)
        self.assertTrue((external / "shared.bin").exists())
        self.assertTrue((self.profile / "deps/libdep-0123456789abcdef.rlib").exists())
        self.assertFalse((self.profile / ".fingerprint").exists())

    def test_a_mounted_trash_dir_is_never_entered(self):
        trash = self.profile / PRUNER.TRASH
        self.blob(trash / "1-old-1abc/s-session/query-cache.bin", KIB)
        mounted = os.stat(trash).st_ino
        with self.on_linux_mounts(self.LOCAL, lambda status: 41 if status.st_ino == mounted else 40):
            output = self.prune_here(32 * KIB)
        self.assertIn("debug/.ottam-prune-trash is on another mount", output)
        self.assertTrue((trash / "1-old-1abc/s-session/query-cache.bin").exists())
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_a_dir_replaced_after_listing_is_refused(self):
        dirs = PRUNER.Dirs()
        self.addCleanup(dirs.close_all)
        target = dirs.open_target(str(self.target))
        listed = os.stat(self.profile, follow_symlinks=False)
        self.profile.rename(self.target / "debug-moved")
        self.profile.mkdir()
        with self.assertRaisesRegex(PRUNER.Skip, "debug changed while it was being opened"):
            dirs.descend(target, "debug", "debug", listed)
        self.assertEqual(dirs.open, [target])

    def test_descriptors_close_when_discovery_fails(self):
        def open_descriptors():
            return len(os.listdir("/dev/fd"))

        before = open_descriptors()
        with mock.patch.object(PRUNER, "is_profile", side_effect=RuntimeError("listing failed")):
            output = self.prune_here(32 * KIB)
        self.assertIn("failed and was skipped: RuntimeError('listing failed')", output)
        self.assertEqual(open_descriptors(), before)
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_a_fifo_lock_file_skips_without_blocking(self):
        (self.profile / ".cargo-lock").unlink()
        os.mkfifo(self.profile / ".cargo-lock")
        output = self.prune(32 * KIB)
        self.assertIn("debug/.cargo-lock is not a regular file", output)
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_a_profile_holding_another_locked_profile_is_skipped(self):
        # A custom profile named like a triple, holding a cross build's profile.
        custom = self.target / "aarch64-apple-darwin"
        self.make_target(self.target, custom.name)
        self.make_target(custom, "debug")
        before = self.files(custom)
        with self.hold(custom / "debug/.cargo-build-lock"):
            output = self.prune(32 * KIB)
        self.assertIn("skipped aarch64-apple-darwin: it holds debug, another profile dir", output)
        self.assertIn("next build is cold", output)
        self.assertEqual(self.files(custom), before)
        self.assertEqual(sorted(path.name for path in self.profile.iterdir()), sorted(LOCKS))

    def test_legacy_top_level_trash_is_not_counted_and_goes_under_the_locks(self):
        legacy = self.target / PRUNER.TRASH
        self.blob(legacy / "1-old-1abc/s-session/query-cache.bin", 4 * UNIT)
        cap = self.usage(omit=(PRUNER.TRASH,)).used + KIB
        self.assertGreater(self.used(), cap)
        with self.hold(self.profile / ".cargo-lock"):
            output = self.prune(cap)
        self.assertIn("left by an earlier version", output)
        self.assertIn(".cargo-lock is held by a running Cargo", output)
        self.assertTrue(legacy.exists())
        self.assertEqual(self.prune(cap), "")
        self.assertFalse(legacy.exists())
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])

    def test_dirs_count_toward_the_size(self):
        before = self.usage()
        for index in range(64):
            (self.profile / f"empty-{index}").mkdir()
        after = self.usage()
        self.assertEqual(len(after.size), len(before.size) + 64)
        blocks = os.stat(self.profile / "empty-0").st_blocks * 512
        self.assertEqual(after.used, before.used + 64 * blocks + self.growth(before, after))

    def growth(self, before, after):
        """Bytes the parent dir itself grew by while gaining entries."""
        parent = os.stat(self.profile)
        key = (parent.st_dev, parent.st_ino)
        return after.size[key] - before.size[key]

    def checkout(self, helper=None):
        """A checkout holding the entry point; `helper` replaces the Python half."""
        root = self.temp / "checkout"
        (root / "scripts/lib").mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / "scripts/prune-rust-target.sh", root / "scripts/prune-rust-target.sh")
        lib = root / "scripts/lib/prune_rust_target.py"
        if helper is None:
            shutil.copy2(ROOT / "scripts/lib/prune_rust_target.py", lib)
        else:
            lib.write_text(helper)
        return root

    def run_entry(self, root, cap=None, target=None, args=(), status=0):
        env = {k: v for k, v in os.environ.items()
               if k not in ("OTTAM_RUST_TARGET_MAX_GB", "CARGO_TARGET_DIR")}
        if cap is not None:
            env["OTTAM_RUST_TARGET_MAX_GB"] = cap
        if target is not None:
            env["CARGO_TARGET_DIR"] = str(target)
        result = subprocess.run([str(root / "scripts/prune-rust-target.sh"), *args], text=True, env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=30)
        self.assertEqual(result.returncode, status, result.stdout)
        return result.stdout

    def gb_for(self, cap_bytes):
        """A cap in GB that the entry point turns back into about `cap_bytes`."""
        return f"{cap_bytes / (1 << 30):.9f}"

    def test_the_entry_point_forwards_the_target_and_default_cap(self):
        root = self.checkout('import sys\nprint("helper", *sys.argv[1:])\n')
        self.assertEqual(self.run_entry(root, target=self.target).split(),
                         ["helper", str(self.target), str(20 * (1 << 30))])
        explicit = self.temp / "release-target"
        explicit.mkdir()
        self.assertEqual(self.run_entry(root, cap="1.5", target=self.target, args=[str(explicit)]).split(),
                         ["helper", str(explicit), str(int(1.5 * (1 << 30)))])

    def test_the_entry_point_never_fails_the_build_on_a_helper_failure(self):
        root = self.checkout("import sys\nsys.exit(3)\n")
        self.assertIn("failed (status 3); left it as it is", self.run_entry(root, target=self.target))

    def test_the_entry_point_rejects_a_malformed_cap(self):
        self.assertIn("must be a number of GB",
                      self.run_entry(self.checkout(), cap="lots", target=self.target, status=64))

    def test_a_zero_cap_touches_nothing(self):
        self.blob(self.profile / PRUNER.TRASH / "1-old-1abc/s-session/query-cache.bin", UNIT)
        before = self.files(self.target)
        self.assertEqual(self.run_entry(self.checkout(), cap="0", target=self.target), "")
        self.assertEqual(self.files(self.target), before)

    def test_the_entry_point_prunes_the_named_target(self):
        cap = self.gb_for((self.used() - 1.5 * UNIT) / PRUNER.LOW_WATERMARK)
        self.assertIn("removed 2 incremental dirs", self.run_entry(self.checkout(), cap=cap, target=self.target))
        self.assertEqual(self.units(), ["new-1abc"])

    def test_without_a_target_the_checkout_s_backend_target_is_pruned(self):
        root = self.checkout()
        fallback = root / "backend/target"
        self.make_target(fallback)
        cap = self.gb_for((self.used(fallback) - 1.5 * UNIT) / PRUNER.LOW_WATERMARK)
        self.assertIn("removed 2 incremental dirs", self.run_entry(root, cap=cap))
        self.assertEqual(self.units(fallback / "debug"), ["new-1abc"])
        self.assertEqual(self.units(), ["middle-1abc", "new-1abc", "old-1abc"])


if __name__ == "__main__":
    unittest.main()
