#!/usr/bin/env python3
"""Lists what Adytum pins beside the newest stable release of each.

Usage: python3 scripts/outdated.py            what is pinned and what is newest
       python3 scripts/outdated.py --verify   downloads every file pins.json names and checks its sha256
       python3 scripts/outdated.py --next     downloads the newest files and prints pins.json entries for them

It reads each publisher's own release list and changes nothing. An entry that
is behind on purpose has its reason in docs/versions.md, and is listed as held.
Exit codes: 0 nothing to do, 1 something is behind and not held (or a file
does not match its digest), 2 something could not be checked.
"""

import concurrent.futures
import gzip
import hashlib
import json
import pathlib
import re
import subprocess
import sys
import tomllib
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
PINS = json.loads((ROOT / "crates/adytum/pins.json").read_text())
ARCHES = ("aarch64", "x86_64")
S3 = "https://s3.amazonaws.com/spec.ccfc.min"
GVISOR = "https://storage.googleapis.com/gvisor/releases/release"
UBUNTU = "https://archive.ubuntu.com/ubuntu"
CLOUD = "https://cloud-images.ubuntu.com/releases/noble"
WSL = "https://releases.ubuntu.com/noble"


def source(path):
    return (ROOT / path).read_text()


def fetch(url, headers=None, method="GET"):
    request = urllib.request.Request(url, headers={"User-Agent": "outdated.py", **(headers or {})}, method=method)
    with urllib.request.urlopen(request, timeout=60) as answer:
        return answer.read(), answer.headers


def text(url):
    return fetch(url)[0].decode()


def sha256(url):
    digest = hashlib.sha256()
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "outdated.py"}), timeout=120) as answer:
        while chunk := answer.read(1 << 20):
            digest.update(chunk)
    return "sha256:" + digest.hexdigest()


def number(version):
    return tuple(int(n) for n in re.findall(r"\d+", version))


def current(pinned, newest):
    """A version with letters in it, such as a package's, has no order here: any other one is newer."""
    return pinned == newest or (not re.search("[a-z]", pinned + newest) and number(pinned) >= number(newest))


def found(pattern, where):
    match = re.search(pattern, where, re.M)
    if not match:
        raise ValueError(f"nothing matches {pattern}")
    return match.group(1)


def tags(repo):
    """A repository's tags and the commit each names, an annotated tag's own included."""
    out = subprocess.run(["git", "ls-remote", "--tags", f"https://github.com/{repo}"], capture_output=True, text=True, timeout=60, check=True).stdout
    commits = {}
    for line in out.splitlines():
        commit, ref = line.split("\t")
        name = ref.removeprefix("refs/tags/")
        # The peeled line follows the tag's own and holds the commit.
        commits[name.removesuffix("^{}")] = commit
    return commits


def stable(repo):
    """Tags such as v1.2.3, newest first: a pre-release has more in its name."""
    return sorted((t for t in tags(repo) if re.fullmatch(r"v?\d+\.\d+\.\d+", t)), key=number, reverse=True)


def released(repo, files):
    """The newest version whose files are published: a tag can come before them."""
    for tag in stable(repo)[:5]:
        version = tag.removeprefix("v")
        urls = {arch: f"https://github.com/{repo}/releases/download/{tag}/{files.format(version=version, arch=arch)}" for arch in ARCHES}
        try:
            for url in urls.values():
                fetch(url, method="HEAD")
        except urllib.error.HTTPError as error:
            if error.code != 404:
                raise
            continue
        return version, urls
    raise ValueError("no release has its files")


# What pins.json holds: the newest version of each, and its files.


def gvisor():
    listing = json.loads(text("https://storage.googleapis.com/storage/v1/b/gvisor/o?prefix=releases/release/20&delimiter=/"))
    dated = [p.split("/")[2] for p in listing["prefixes"] if re.fullmatch(r"releases/release/\d{8}\.\d+/", p)]
    newest = max(dated, key=number)
    return newest, {"aarch64": f"{GVISOR}/{newest}/aarch64/gvisor.tar.zstd"}


def firecracker_ci(pattern):
    """The newest build of Firecracker's CI artifacts, and its newest file for a pattern."""
    listing = text(f"{S3}?list-type=2&delimiter=/&prefix=firecracker-ci/20")
    build = max(re.findall(r"<Prefix>(firecracker-ci/\d{8}-[0-9a-f]+-\d+/)</Prefix>", listing))
    urls, newest = {}, None
    for arch in ARCHES:
        keys = re.findall(r"<Key>([^<]+)</Key>", text(f"{S3}?list-type=2&prefix={build}{arch}/"))
        names = [k for k in keys if re.fullmatch(re.escape(f"{build}{arch}/") + pattern, k)]
        newest = max(names, key=number)
        urls[arch] = f"{S3}/{newest}"
    return build.split("/")[1], urls


def kernel():
    # The line stays the one the driver's kernel is on; a new line is a change to test.
    line = ".".join(PINS["firecracker-kernel"]["version"].split(".")[:2])
    _, urls = firecracker_ci(re.escape(f"vmlinux-{line}.") + r"\d+")
    return urls["x86_64"].rsplit("-", 1)[1], urls


def rootfs():
    return firecracker_ci(r"ubuntu-24\.04\.squashfs")


def cloud_image():
    newest = max(re.findall(r"release-(\d{8})/", text(f"{CLOUD}/")))
    return newest, {"aarch64": f"{CLOUD}/release-{newest}/ubuntu-24.04-server-cloudimg-arm64.img"}


def wsl_rootfs():
    names = re.findall(r"\*(ubuntu-24\.04[\d.]*-wsl-amd64\.wsl)", text(f"{WSL}/SHA256SUMS"))
    newest = max(names, key=number)
    return found(r"ubuntu-([\d.]+)-wsl", newest), {"x86_64": f"{WSL}/{newest}"}


def debs():
    """The newest of each package WSL cells install, over the release, its security fixes and its updates."""
    names = [p["location"].rsplit("/", 1)[1].split("_")[0] for p in PINS["wsl"]["packages"]["x86_64"]]
    newest = {}
    for pocket in ("noble", "noble-security", "noble-updates"):
        index = gzip.decompress(fetch(f"{UBUNTU}/dists/{pocket}/main/binary-amd64/Packages.gz")[0]).decode()
        for stanza in index.split("\n\n"):
            name = re.match(r"Package: (\S+)", stanza)
            if name and name.group(1) in names:
                # Updates get every security fix, so the later pocket holds the later version.
                newest[name.group(1)] = f"{UBUNTU}/{found(r'^Filename: (.+)$', stanza)}"
    return {name: newest[name] for name in names}


def file_version(url):
    return url.rsplit("/", 1)[1].split("_")[1]


FILES = {
    "ubuntu-24.04": (cloud_image, lambda: found(r"release-(\d{8})/", PINS["images"]["ubuntu-24.04"]["location"])),
    "gvisor": (gvisor, lambda: PINS["gvisor"]["version"]),
    "microsandbox": (lambda: released("superradcompany/microsandbox", "microsandbox-linux-{arch}.tar.gz"), lambda: PINS["microsandbox"]["version"]),
    "firecracker": (lambda: released("firecracker-microvm/firecracker", "firecracker-v{version}-{arch}.tgz"), lambda: PINS["firecracker"]["version"]),
    "firecracker-kernel": (kernel, lambda: PINS["firecracker-kernel"]["version"]),
    "firecracker-rootfs": (rootfs, lambda: PINS["firecracker-rootfs"]["x86_64"]["location"].split("/")[5]),
    "wsl-rootfs": (wsl_rootfs, lambda: found(r"ubuntu-([\d.]+)-wsl", PINS["wsl"]["rootfs"]["ubuntu-24.04"]["location"])),
}


# The rest: each check returns rows of name, pinned and newest.


def pinned_file(name):
    newest, pinned = FILES[name]
    return [(name, pinned(), newest()[0])]


def packages():
    newest = debs()
    rows = []
    for pin in PINS["wsl"]["packages"]["x86_64"]:
        name = pin["location"].rsplit("/", 1)[1].split("_")[0]
        rows.append((name, file_version(pin["location"]), file_version(newest[name])))
    return rows


def lima():
    return [("lima", found(r'KNOWN_LIMA_VERSIONS.*"([\d.]+)"\]', source("crates/adytum/src/doctor.rs")), stable("lima-vm/lima")[0].removeprefix("v"))]


def openshell():
    return [("openshell", found(r"OpenShell (\d+\.\d+\.\d+)", source("crates/adytum/src/openshell/mod.rs")), stable("NVIDIA/OpenShell")[0].removeprefix("v"))]


def test_images():
    """The images the live tests and the README use: what each tag names now, beside the digest pinned."""
    rows = []
    for repo, tag, digest in sorted(set(re.findall(r"docker\.io/(library/\w+):([\w.-]+)@sha256:([0-9a-f]{64})", source("crates/adytum-cli/tests/nest.rs") + source("README.md")))):
        token = json.loads(text(f"https://auth.docker.io/token?service=registry.docker.io&scope=repository:{repo}:pull"))["token"]
        kinds = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json"
        _, headers = fetch(f"https://registry-1.docker.io/v2/{repo}/manifests/{tag}", {"Authorization": f"Bearer {token}", "Accept": kinds}, "HEAD")
        rows.append((f"{repo.removeprefix('library/')}:{tag}", digest[:12], headers["docker-content-digest"].removeprefix("sha256:")[:12]))
    return rows


def rust():
    channel = text("https://static.rust-lang.org/dist/channel-rust-stable.toml")
    return [("rust", found(r'^channel = "([\d.]+)"', source("rust-toolchain.toml")), found(r'^\[pkg\.rust\]\nversion = "([\d.]+)', channel))]


def newest_crate(name, rust_version=None):
    path = {1: f"1/{name}", 2: f"2/{name}", 3: f"3/{name[0]}/{name}"}.get(len(name), f"{name[:2]}/{name[2:4]}/{name}")
    versions = [json.loads(line) for line in text(f"https://index.crates.io/{path}").splitlines()]
    fits = [
        v["vers"]
        for v in versions
        if not v["yanked"]
        and re.fullmatch(r"\d+\.\d+\.\d+(\+.*)?", v["vers"])
        and (rust_version is None or number(v.get("rust_version") or "1")[:2] <= number(rust_version)[:2])
    ]
    return max(fits, key=lambda v: number(v.split("+")[0]))


def crate(name):
    """A direct dependency: the newest that builds on the workspace's rust-version, as cargo picks."""
    manifest = tomllib.loads(source("Cargo.toml"))["workspace"]
    locked = [p["version"] for p in tomllib.loads(source("Cargo.lock"))["package"] if p["name"] == name]
    return [(name, max(locked, key=number), newest_crate(name, manifest["package"]["rust-version"]))]


def workflows():
    return "\n".join(p.read_text() for p in sorted((ROOT / ".github/workflows").glob("*.yml")))


def ci_tools():
    tools = found(r"cargo install --locked (.+)$", workflows())
    return [(name, version, newest_crate(name)) for name, version in re.findall(r"(\S+)@(\S+)", tools)]


def action(repo, commit, tag):
    if not re.fullmatch("[0-9a-f]{40}", commit) or not tag:
        raise ValueError(f"pinned to {commit}, not to a commit with its version beside it")
    commits = tags(repo)
    if commits.get(tag) != commit:
        raise ValueError(f"{commit[:12]} is not the commit of {tag}")
    return [(repo, tag.removeprefix("v"), max((t for t in commits if re.fullmatch(r"v\d+\.\d+\.\d+", t)), key=number).removeprefix("v"))]


def checks():
    named = {name: (lambda name=name: pinned_file(name)) for name in FILES}
    named |= {"wsl-packages": packages, "lima": lima, "openshell": openshell, "test-images": test_images, "rust": rust, "ci-tools": ci_tools}
    for name, spec in tomllib.loads(source("Cargo.toml"))["workspace"]["dependencies"].items():
        if not (isinstance(spec, dict) and "path" in spec):
            named[name] = lambda name=name: crate(name)
    for repo, commit, tag in sorted(set(re.findall(r"uses: ([^\s@]+)@(\S+)(?: # (\S+))?", workflows()))):
        named[repo] = lambda repo=repo, commit=commit, tag=tag: action(repo, commit, tag)
    return named


def held():
    """The names docs/versions.md gives a reason to stay behind."""
    return set(re.findall(r"^\| `([^`]+)` \|", source("docs/versions.md"), re.M))


def report():
    named, reasons, rows, failed = checks(), held(), [], []
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        for name, job in {name: pool.submit(check) for name, check in named.items()}.items():
            try:
                rows += job.result()
            except Exception as error:  # Whatever went wrong, this one was not checked.
                failed.append((name, f"{type(error).__name__}: {error}"))
    behind = False
    for name, pinned, newest in rows:
        state = "ok" if current(pinned, newest) else "held" if name in reasons else "BEHIND"
        behind = behind or state == "BEHIND"
        print(f"{state:<7} {name:<20} {pinned:<18} {newest if state != 'ok' else ''}".rstrip())
    for name, why in failed:
        print(f"UNKNOWN {name:<20} {why}")
    print("\nheld: behind on purpose, for the reason in docs/versions.md. `cargo update --dry-run` lists the rest of the lock file.")
    return 2 if failed else 1 if behind else 0


def pinned_files(value):
    if isinstance(value, dict) and "digest" in value:
        yield value["location"], value["digest"]
    elif isinstance(value, (dict, list)):
        for inner in value.values() if isinstance(value, dict) else value:
            yield from pinned_files(inner)


def verify():
    code = 0
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        jobs = [(url, digest, pool.submit(sha256, url)) for url, digest in pinned_files(PINS)]
        for url, digest, job in jobs:
            try:
                state = "ok" if job.result() == digest else "DIFFERS"
            except Exception as error:
                state = f"UNKNOWN ({type(error).__name__}: {error})"
            code = max(code, 0 if state == "ok" else 1 if state == "DIFFERS" else 2)
            print(f"{state:<7} {url}")
    return code


def entry(name, version, urls):
    """What pins.json would hold for a newer version, in the shape it holds the pinned one."""
    if name in PINS["images"]:
        pin = PINS["images"][name]
    elif name == "wsl-rootfs":
        pin = PINS["wsl"]["rootfs"]["ubuntu-24.04"]
    else:
        # The root file system's version is Ubuntu's, which stays: what is newer is the build.
        version = PINS[name]["version"] if name == "firecracker-rootfs" else version
        return {"version": version, **{arch: {"location": url, "digest": sha256(url)} for arch, url in urls.items()}}
    url = urls[pin["arch"]]
    return {**pin, "location": url, "digest": sha256(url)}


def upcoming():
    entries = {}
    for name, (newest, pinned) in FILES.items():
        version, urls = newest()
        if not current(pinned(), version):
            entries[name] = entry(name, version, urls)
    have = {p["location"] for p in PINS["wsl"]["packages"]["x86_64"]}
    changed = [{"location": url, "digest": sha256(url)} for url in debs().values() if url not in have]
    if changed:
        entries["wsl-packages"] = changed
    print(json.dumps(entries, indent=2))
    return 0


def main(args):
    if args in ([], ["--verify"], ["--next"]):
        try:
            return {"": report, "--verify": verify, "--next": upcoming}["".join(args)]()
        except Exception as error:  # Python's own exit code for this is 1, which here means "behind".
            print(f"outdated.py: {type(error).__name__}: {error}", file=sys.stderr)
            return 2
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
