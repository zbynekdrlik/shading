#!/usr/bin/env python3
"""shading release machinery (shading#1): the CI gates and the publish step of a release.

Subcommands (each exits non-zero with a message naming what is wrong):
  version-check BASE_REF   dev's [workspace.package] version must be strictly above BASE_REF's
                           (a BASE_REF without a Cargo.toml passes: the first release).
  binary-version BIN       BIN --version must print one line whose LAST word is the workspace
                           version (camera-box reads the relay's that way, docs/CONTRACT.md).
  glibc BIN                refuse a Linux binary that needs a newer glibc than the oldest one
                           promised in docs/CONTRACT.md: it would not start there.
  stage BUILD DIST         check the CI binaries in BUILD are built for their asset's machine
                           (ELF e_machine / PE), copy them into DIST under their
                           release asset names (executable), the Linux service as a tarball with
                           its web/ assets, the picture program as one with its unit, and write one `<asset>.sha256` (sha256sum format) each.
  publish DIST             create release v<version> at $GITHUB_SHA with every file in DIST.
                           Published assets never change (the intercom rule): a release that
                           already carries every asset is left alone (a CI re-run), one that
                           carries only some fails for a person to look at, none = publish.
                           A tag v<version> already on another commit fails (the bump was
                           forgot; gh would also attach the assets to that old commit).

Asset names are a contract with camera-box: see ASSETS and docs/CONTRACT.md.
"""
import hashlib
import os
import re
import shutil
import subprocess
import sys
import tarfile

import tomllib

REPO = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
# Of Ubuntu 24.04, the oldest system the Linux binaries have to start on (docs/CONTRACT.md).
OLDEST_GLIBC = (2, 39)
SEMVER = re.compile(r"^(\d+)\.(\d+)\.(\d+)$")

# Release asset name -> path of its source file inside the CI download dir (BUILD).
RELAY_AMD64 = "bkshading-relay-linux-amd64"
RELAY_ARM64 = "bkshading-relay-linux-arm64"
SERVICE_LINUX = "bkshading-service-linux-amd64.tar.gz"
SERVICE_WINDOWS = "bkshading-service-windows-amd64.exe"
PICTURE_LINUX = "bkshading-picture-linux-amd64.tar.gz"
ASSETS = {
    RELAY_AMD64: os.path.join("linux", "release", "bkshading-relay"),
    RELAY_ARM64: os.path.join(
        "linux", "aarch64-unknown-linux-gnu", "release", "bkshading-relay"
    ),
    SERVICE_LINUX: os.path.join("linux", "release", "bkshading"),
    SERVICE_WINDOWS: os.path.join("windows", "bkshading.exe"),
    PICTURE_LINUX: os.path.join("linux", "release", "bkshading-picture"),
}
# The tarball's `web/` is a copy of the operator panel the service embeds (shading#16: Trunk's dist,
# downloaded by the release job from the `panel` job's artifact). Not needed at runtime (CONTRACT).
WEB_DIR = os.path.join(REPO, "bkshading", "panel", "dist")
# The picture program's unit belongs to its version, so it travels with it (shading#82).
PICTURE_UNIT = os.path.join(REPO, "systemd", "bkshading-picture.service")


class ReleaseError(Exception):
    pass


def parse_version(text):
    """[workspace.package].version of a Cargo.toml text, validated as plain X.Y.Z."""
    data = tomllib.loads(text)
    try:
        version = data["workspace"]["package"]["version"]
    except KeyError as exc:
        raise ReleaseError("Cargo.toml has no [workspace.package].version") from exc
    if not isinstance(version, str) or not SEMVER.match(version):
        raise ReleaseError(f"workspace version {version!r} is not X.Y.Z")
    return version


def version_key(version):
    return tuple(int(p) for p in SEMVER.match(version).groups())


def workspace_version(repo=REPO):
    with open(os.path.join(repo, "Cargo.toml"), encoding="utf-8") as fh:
        return parse_version(fh.read())


def version_check(base_ref, repo=REPO):
    head = workspace_version(repo)
    shown = subprocess.run(
        ["git", "show", f"{base_ref}:Cargo.toml"],
        cwd=repo, capture_output=True, text=True, check=False,
    )
    if shown.returncode != 0:
        # Only a missing file is a first release; any other git failure is an error.
        if "does not exist" in shown.stderr or "exists on disk, but not in" in shown.stderr:
            return f"ok: {head} (no Cargo.toml on {base_ref}: first release)"
        raise ReleaseError(f"git show {base_ref}:Cargo.toml failed: {shown.stderr.strip()}")
    base = parse_version(shown.stdout)
    if version_key(head) <= version_key(base):
        raise ReleaseError(
            f"workspace version {head} is not above {base_ref}'s {base}: bump "
            "[workspace.package].version in Cargo.toml"
        )
    return f"ok: {head} > {base} ({base_ref})"


def glibc(binary):
    # The names of the versions it needs stand alone in its string table, for every machine alike.
    with open(binary, "rb") as f:
        found = re.findall(rb"\0GLIBC_(\d+)\.(\d+)(?:\.\d+)?(?=\0)", f.read())
    if not found:
        raise ReleaseError(f"{binary} names no glibc version")
    needs = max((int(major), int(minor)) for major, minor in found)
    text = ".".join(map(str, needs))
    if needs > OLDEST_GLIBC:
        raise ReleaseError(f"{binary} needs glibc {text}, more than {'.'.join(map(str, OLDEST_GLIBC))}")
    return f"ok: {binary} needs glibc {text}"


def binary_version(binary, repo=REPO):
    expected = workspace_version(repo)
    out = subprocess.run([binary, "--version"], capture_output=True, text=True, check=False)
    if out.returncode != 0:
        raise ReleaseError(f"{binary} --version exited {out.returncode}: {out.stderr.strip()}")
    lines = out.stdout.strip().splitlines()
    if len(lines) != 1:
        raise ReleaseError(f"{binary} --version must print exactly one line, got {lines!r}")
    words = lines[0].split()
    if not words or words[-1] != expected:
        raise ReleaseError(
            f"{binary} --version last word must be {expected}, got {lines[0]!r}"
        )
    return f"ok: {lines[0]}"


def sha256_line(path):
    digest = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            digest.update(chunk)
    return f"{digest.hexdigest()}  {os.path.basename(path)}\n"


# The machine each asset must be built for: ELF e_machine (62 = x86-64, 183 = AArch64), or a PE
# image's COFF Machine ("pe:0x8664" = x86-64).
MACHINE = {
    RELAY_AMD64: 62,
    RELAY_ARM64: 183,
    SERVICE_LINUX: 62,
    SERVICE_WINDOWS: "pe:0x8664",
    PICTURE_LINUX: 62,
}


def binary_machine(path):
    """ELF e_machine as an int, "pe:0x<machine>" for a PE image, None for anything else."""
    with open(path, "rb") as fh:
        head = fh.read(4096)
    if head[:4] == b"\x7fELF" and len(head) >= 20:
        return int.from_bytes(head[18:20], "little")
    if head[:2] == b"MZ" and len(head) >= 0x40:
        # e_lfanew points at the `PE\0\0` signature; the COFF Machine field follows it.
        pe_at = int.from_bytes(head[0x3C:0x40], "little")
        if head[pe_at : pe_at + 4] == b"PE\0\0" and len(head) >= pe_at + 6:
            return f"pe:{int.from_bytes(head[pe_at + 4 : pe_at + 6], 'little'):#06x}"
    return None


def _executable(info):
    info.mode = 0o755
    return info


def _tarball(dest, folder, binary, beside):
    """One flat `folder`: `binary` under its own name, and each `beside` (path -> name). The binary
    is stored executable, because download-artifact drops the exec bit."""
    with tarfile.open(dest, "w:gz") as tar:
        name = f"{folder}/{os.path.basename(binary)}"
        tar.add(binary, arcname=name, filter=_executable)
        for path, name in beside.items():
            tar.add(path, arcname=f"{folder}/{name}")


def stage(build, dist, web_dir=WEB_DIR):
    missing = [src for src in ASSETS.values() if not os.path.isfile(os.path.join(build, src))]
    if missing:
        raise ReleaseError(f"missing CI binaries in {build}: {missing}")
    if not os.path.isdir(web_dir):
        raise ReleaseError(f"panel web assets not found at {web_dir}")
    for name, src in ASSETS.items():
        path = os.path.join(build, src)
        got = binary_machine(path)
        if got != MACHINE[name]:
            raise ReleaseError(f"{src} is machine {got!r}, {name} needs {MACHINE[name]!r}")
    os.makedirs(dist, exist_ok=True)
    for name, src in ASSETS.items():
        dest = os.path.join(dist, name)
        binary = os.path.join(build, src)
        # The layouts camera-box installs.
        if name == SERVICE_LINUX:
            _tarball(dest, "bkshading-service", binary, {web_dir: "web"})
        elif name == PICTURE_LINUX:
            unit = {PICTURE_UNIT: os.path.basename(PICTURE_UNIT)}
            _tarball(dest, "bkshading-picture", binary, unit)
        else:
            shutil.copyfile(binary, dest)
            os.chmod(dest, 0o755)
        with open(dest + ".sha256", "w", encoding="utf-8") as fh:
            fh.write(sha256_line(dest))
    return sorted(os.listdir(dist))


def tag_commit(github_repo, tag):
    """The commit the remote tag points at, or None when the tag does not exist."""
    out = subprocess.run(
        ["gh", "api", f"repos/{github_repo}/commits/refs/tags/{tag}", "--jq", ".sha"],
        capture_output=True, text=True, check=False,
    )
    if out.returncode == 0:
        sha = out.stdout.strip()
        if not re.fullmatch(r"[0-9a-f]{40}", sha):
            raise ReleaseError(f"tag {tag} resolved to {sha!r}, not a commit")
        return sha
    # GitHub answers a missing ref with 422 "No commit found for SHA"; anything else is an error.
    if "No commit found for SHA" in out.stderr:
        return None
    raise ReleaseError(f"cannot read tag {tag}: {out.stderr.strip()}")


def publish(dist, repo=REPO, env=None):
    env = os.environ if env is None else env
    version = workspace_version(repo)
    tag = f"v{version}"
    sha = env.get("GITHUB_SHA", "")
    if not re.fullmatch(r"[0-9a-f]{40}", sha):
        raise ReleaseError(f"GITHUB_SHA must be a 40-hex commit, got {sha!r}")
    github_repo = env.get("GITHUB_REPOSITORY", "")
    if not re.fullmatch(r"[\w.-]+/[\w.-]+", github_repo):
        raise ReleaseError(f"GITHUB_REPOSITORY must be owner/repo, got {github_repo!r}")
    expected = sorted([*ASSETS, *(n + ".sha256" for n in ASSETS)])
    present = sorted(os.listdir(dist))
    if present != expected:
        raise ReleaseError(f"{dist} must hold exactly {expected}, has {present}")
    view = subprocess.run(
        ["gh", "release", "view", tag, "--json", "assets", "-q", ".assets[].name"],
        capture_output=True, text=True, check=False,
    )
    if view.returncode != 0 and view.stderr.strip() != "release not found":
        # Only "release not found" means no release; any other gh error must not read as empty.
        raise ReleaseError(f"gh release view {tag} failed: {view.stderr.strip()}")
    # gh release create ignores --target for a tag that already exists, and a complete release of
    # another commit means this commit's code was never released: both must stop here.
    tagged = tag_commit(github_repo, tag)
    if tagged is not None and tagged != sha:
        raise ReleaseError(
            f"tag {tag} already points at {tagged}, not {sha}: bump [workspace.package].version"
        )
    if view.returncode == 0:
        published = set(view.stdout.split())
        if published >= set(expected):
            return f"{tag} already carries every asset: left unchanged"
        raise ReleaseError(
            f"release {tag} exists with only {sorted(published)}: fix it by hand, never overwrite"
        )
    notes = (
        f"shading {tag}. Assets and their `.sha256` files are the pinned contract camera-box "
        "deploys (docs/CONTRACT.md)."
    )
    files = [os.path.join(dist, name) for name in present]
    subprocess.run(
        ["gh", "release", "create", tag, "--target", sha, "--title", tag, "--notes", notes,
         *files],
        check=True,
    )
    return f"published {tag} at {sha} with {len(files)} files"


def main(argv):
    commands = {
        "version-check": (version_check, 1),
        "binary-version": (binary_version, 1),
        "glibc": (glibc, 1),
        "stage": (stage, 2),
        "publish": (publish, 1),
    }
    if len(argv) < 2 or argv[1] not in commands or len(argv) - 2 != commands[argv[1]][1]:
        print(__doc__, file=sys.stderr)
        return 2
    fn, _ = commands[argv[1]]
    try:
        result = fn(*argv[2:])
    except ReleaseError as exc:
        print(f"release.py {argv[1]}: {exc}", file=sys.stderr)
        return 1
    print(result if isinstance(result, str) else "\n".join(result))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
