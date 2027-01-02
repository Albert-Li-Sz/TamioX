"""Exercise real upgrades only on disposable GitHub runners. Never launch the desktop."""
import ctypes
import hashlib
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile

# Keep the release checksums pinned independently of the downloads. Use a
# strictly older baseline when testing a build of a released version.
BASELINES = {
    "0.8.3": "fc00549e5d16ab032976575244623035d0957b4275df4b19fef4c1d1153c6b0c",
    "0.9.0": "cb76d282f90e57ba2b0b991937fa9295024d62ce5dd203bee44be59931ec4954",
    "0.9.1": "646eee61de411335daf2665df7719170acd8d73711e3c520cc21122005330c91",
}
SUFFIXES = {
    "darwin": ["aarch64.dmg"], "linux": ["amd64.deb", "amd64.AppImage"],
    "win32": ["x64_en-US.msi"],
}


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def run(*args, **kwargs):
    return subprocess.run(args, check=True, timeout=240, **kwargs)


def output(*args):
    return run(*args, stdout=subprocess.PIPE, text=True).stdout.strip()


def digest(path):
    sha = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            sha.update(block)
    return sha.hexdigest()


def published(root, version):
    url = f"https://github.com/Albert-Li-Sz/TamioX/releases/download/v{version}"

    def fetch(name, expected):
        path = root / name
        run("curl", "-fsSL", "--proto", "=https", "--retry", "3", "-o", path, f"{url}/{name}")
        check(digest(path) == expected, f"Bad digest for {name}")
        return path

    sums = fetch("SHA256SUMS", BASELINES[version])
    files = {name: sha for sha, name in (line.split() for line in sums.read_text().splitlines())}
    return [fetch(name, files[name]) for name in
            (f"TamioX_{version}_{suffix}" for suffix in SUFFIXES[sys.platform])]


def exchange(current, prior):
    # Exercise the atomic swap and the reverse swap on the runner filesystem.
    libc = ctypes.CDLL(None, use_errno=True)
    a, b = os.fsencode(current), os.fsencode(prior)
    result = libc.renamex_np(a, b, 2) if sys.platform == "darwin" else libc.renameat2(-100, a, -100, b, 2)
    if result != 0:
        raise OSError(ctypes.get_errno(), "Unable to exchange versions")


def check_swap(current, candidate, executable):
    before, after = [digest(executable(p)) for p in (current, candidate)]
    check(before != after, "Both installers have identical executables")
    for expected, backup in [(after, before), (before, after), (after, before)]:
        exchange(current, candidate)
        check(digest(executable(current)) == expected, "Wrong installed executable")
        check(digest(executable(candidate)) == backup, "Recovery copy lost")


def mac(root, old, new, previous, version, baseline_only):
    def extract(image, folder, expected):
        mount = root / "mount"
        mount.mkdir(exist_ok=True)
        run("hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", mount, image)
        app = root / folder / "TamioX.app"
        try:
            run("ditto", mount / "TamioX.app", app)
        finally:
            run("hdiutil", "detach", mount)
        with (app / "Contents/Info.plist").open("rb") as stream:
            info = plistlib.load(stream)
        check(info["CFBundleIdentifier"] == "com.albertli.tamiox" and
              info["CFBundleShortVersionString"] == expected, "Unexpected macOS app")
        run("codesign", "--verify", "--deep", "--strict", app)
        return app

    current = extract(old[0], "Applications", previous)
    candidate = extract(new[0], "staging", version)
    # The pinned baselines predate Developer ID signing. A team-pinned
    # updater correctly rejects these old bundles as recovery targets.
    if not baseline_only and not os.getenv("TAMIOX_APPLE_TEAM_ID"):
        archive = new[0].parent.parent / "macos" / f"TamioX_{version}_aarch64.tar.gz"
        env = dict(os.environ, TAMIOX_TEST_OLD_BUNDLE=str(current),
                   TAMIOX_TEST_PREVIOUS=previous, TAMIOX_TEST_ARCHIVE=str(archive))
        run("cargo", "test", "--manifest-path", "src-tauri/Cargo.toml", "--locked",
            "check_deferred_upgrade", "--", "--ignored", env=env)
    check_swap(current, candidate, lambda p: p / "Contents/MacOS/tamiox")
    run("codesign", "--verify", "--deep", "--strict", current)


def linux(root, old, new, previous, version):
    check(shutil.which("tamiox") is None, "An installation already exists")
    for deb, expected in [(old[0], previous), (new[0], version)]:
        check(output("dpkg-deb", "-f", deb, "Version") == expected, "Wrong DEB version")
        run("sudo", "apt-get", "-y", "--no-install-recommends", "install", deb)
        check(output("dpkg-query", "-W", "--showformat=${Version}", "tamio-x") == expected,
              "Installed DEB version mismatch")
        tree = root / expected
        run("dpkg-deb", "-x", deb, tree)
        check(digest(Path("/usr/bin/tamiox")) == digest(tree / "usr/bin/tamiox"), "Wrong installed DEB")
    current, candidate = root / "current.AppImage", root / "candidate.AppImage"
    for image, target in [(old[1], current), (new[1], candidate)]:
        shutil.copyfile(image, target)
        target.chmod(0o700)
    check_swap(current, candidate, lambda p: p)


def windows(old, new, previous, version):
    import winreg

    def installed():
        for view in (winreg.KEY_WOW64_64KEY, winreg.KEY_WOW64_32KEY):
            try:
                with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"Software\albertli\TamioX",
                                    0, winreg.KEY_READ | view) as key:
                    return Path(winreg.QueryValueEx(key, "InstallDir")[0]) / "tamiox.exe"
            except FileNotFoundError:
                pass
        return None

    check(installed() is None, "An installation already exists")
    for package, expected in [(old[0], previous), (new[0], version)]:
        run("msiexec.exe", "/i", package, "/qn", "/norestart", "MSIRESTARTMANAGERCONTROL=Disable")
        exe = installed()
        check(exe and exe.is_file(), "Windows Installer did not register TamioX")
        env = dict(os.environ, CHECK_EXE=str(exe))
        actual = run("powershell.exe", "-NoProfile", "-Command",
                     "$v = (Get-Item -LiteralPath $env:CHECK_EXE).VersionInfo; "
                     "'{0}.{1}.{2}' -f $v.FileMajorPart,$v.FileMinorPart,$v.FileBuildPart",
                     env=env, stdout=subprocess.PIPE, text=True).stdout.strip()
        check(actual == expected, f"Expected {expected}, found {actual}")


def main():
    check(os.getenv("GITHUB_ACTIONS") == "true" and os.getenv("TAMIOX_RUNNER") == "github-hosted",
          "Only disposable GitHub-hosted runners may run installation tests")
    baseline_only = sys.argv[1:] == ["--published"]

    def parts(value):
        return tuple(map(int, value.split(".")))

    version = max(BASELINES, key=parts) if baseline_only else json.loads(Path("package.json").read_text())["version"]
    previous = max((v for v in BASELINES if parts(v) < parts(version)), key=parts)
    with tempfile.TemporaryDirectory(dir=os.environ["RUNNER_TEMP"]) as directory:
        root = Path(directory)
        old = published(root, previous)
        if baseline_only:
            new = published(root, version)
        else:
            folder = Path("src-tauri/target/release/bundle").resolve()
            new = []
            for suffix in SUFFIXES[sys.platform]:
                path, = folder.glob(f"*/TamioX_{version}_{suffix}")
                new.append(path)
        if sys.platform == "win32":
            windows(old, new, previous, version)
        elif sys.platform == "darwin":
            mac(root, old, new, previous, version, baseline_only)
        else:
            linux(root, old, new, previous, version)
        print(f"Verified {sys.platform} upgrade from {previous} to {version}")


if __name__ == "__main__":
    main()
