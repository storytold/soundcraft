#!/usr/bin/env python3
"""Stable-release compilation must not inherit signing material."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SIGNING_NAMES = (
    "APPLE_CERTIFICATE", "APPLE_CERTIFICATE_PASSWORD", "KEYCHAIN_PASSWORD",
    "APPLE_ID", "APPLE_PASSWORD", "APPLE_TEAM_ID", "MACOS_SIGN_IDENTITY", "MACOS_KEYCHAIN",
    "WINDOWS_CERTIFICATE", "WINDOWS_CERTIFICATE_PASSWORD", "AZURE_TENANT_ID", "AZURE_CLIENT_ID",
    "AZURE_CLIENT_SECRET", "AZURE_SIGNING_ENDPOINT", "AZURE_SIGNING_ACCOUNT", "AZURE_CERT_PROFILE",
    "LINUX_SIGNING_KEY",
)


def bash_executable():
    """A real shell, not the WSL launcher Windows exposes as system32/bash.exe."""
    found = shutil.which("bash")
    if found and not Path(found).as_posix().lower().endswith("/windows/system32/bash.exe"):
        return found
    git = shutil.which("git")
    candidates = []
    if git:
        git_path = Path(git).resolve()
        candidates.extend(parent / "bin" / "bash.exe" for parent in git_path.parents)
    candidates.extend((Path("/mingw64/bin/bash.exe"), Path("C:/Program Files/Git/bin/bash.exe")))
    for candidate in candidates:
        if candidate.is_file():
            return str(candidate)
    return found or "bash"


class StableReleaseBuildIsolation(unittest.TestCase):
    def test_windows_cargo_build_inherits_no_signing_material(self):
        shell = shutil.which("pwsh") or shutil.which("powershell")
        if shell is None:
            self.skipTest("PowerShell is not installed")
        result = subprocess.run(
            [shell, "-NoProfile", "-File", str(ROOT / "packaging/windows/test-package.ps1")],
            cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_macos_cargo_build_inherits_no_signing_material(self):
        with tempfile.TemporaryDirectory() as temporary:
            work = Path(temporary)
            tools = work / "bin"
            tools.mkdir()
            log = work / "cargo-env.txt"
            cargo = tools / "cargo"
            names = " ".join(SIGNING_NAMES)
            cargo.write_text(
                "#!/usr/bin/env bash\n"
                "{\n"
                f"  for name in {names}; do\n"
                "    if printenv \"$name\" >/dev/null; then\n"
                "      printf '%s=set\\n' \"$name\"\n"
                "    else\n"
                "      printf '%s=unset\\n' \"$name\"\n"
                "    fi\n"
                "  done\n"
                "} >\"$CARGO_ENV_LOG\"\n"
                "exit 42\n"
            )
            cargo.chmod(0o755)
            env = os.environ.copy()
            env.update({
                "PATH": str(tools) + os.pathsep + env.get("PATH", ""),
                "DIST": str(work / "dist"),
                "CARGO_TARGET_DIR": str(work / "target"),
                "CARGO_ENV_LOG": str(log),
                "SOUNDCRAFT_VERSION": "0.0.0-fixture",
            })
            for name in SIGNING_NAMES:
                env[name] = "generated-fixture-not-a-secret"
            result = subprocess.run(
                [bash_executable(), "packaging/macos/package.sh", "--arch", "aarch64"],
                cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            )
            self.assertNotEqual(result.returncode, 0, "the fixture cargo boundary should stop packaging")
            self.assertTrue(log.is_file(), "the build did not reach the fixture cargo boundary: " + result.stdout)
            inherited = dict(line.split("=", 1) for line in log.read_text().splitlines())
            exposed = [name for name in SIGNING_NAMES if inherited.get(name) == "set"]
            self.assertEqual(exposed, [], "signing names visible to cargo: " + ", ".join(exposed))


if __name__ == "__main__":
    unittest.main()
