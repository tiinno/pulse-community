"""Check the full source history and the actual bytes destined for publication."""
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def git(*args):
    return subprocess.check_output(["git", "-c", "core.fsmonitor=false", "--no-replace-objects", *args])


# Match only the reviewed public GitHub noreply identity in Git's committer header.
VERIFIED_COMMITTER = "51babd5620863766bcae0fbfe64ccb88b109b945b65c79f65c07117bf528e769"


def commit_payload(data):
    headers, separator, message = data.partition(b"\n\n")
    lines = headers.split(b"\n")
    for i, line in enumerate(lines):
        match = re.fullmatch(rb"(committer .+) [0-9]+ [+-][0-9]{4}", line)
        if match and digest(match[1]) == VERIFIED_COMMITTER:
            lines[i] = b"committer [verified]"
            break
    return b"\n".join(lines) + separator + message


def check_history(scan, approved):
    require(git("rev-parse", "--is-shallow-repository").strip() == b"false", "Incomplete history")
    if approved is not None:
        require(approved == git("rev-parse", "HEAD").decode().strip(), "Source approval required")
        require(not git("rev-list", "--all", "--not", "HEAD"), "Unreviewed history")
    objects = git("rev-list", "--objects", "--no-object-names", "--all", "HEAD").splitlines()
    require(objects, "Empty history")
    commits = set(git("rev-list", "--all", "HEAD").splitlines())
    for oid in set(objects):
        data = git("cat-file", "-p", oid.decode())
        scan(commit_payload(data) if oid in commits else data)
    for tag in git("tag", "--list").splitlines():
        require(re.fullmatch(rb"v[0-9]+\.[0-9]+\.[0-9]+", tag), "Unexpected tag")
        require(git("cat-file", "-t", "refs/tags/" + tag.decode()).strip() == b"commit",
                "Use lightweight release tags")


def release_files():
    version = tomllib.loads(git("show", "HEAD:Cargo.toml").decode())["package"]["version"]
    require(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version), "Invalid version")
    compose = git("show", "HEAD:compose.yaml")
    local = b"    build: .\n    image: pulse-community:local\n"
    require(compose.count(local) == 1, "Review updated Compose layout")
    image = f"    image: ghcr.io/tiinno/pulse-community:v{version}\n".encode()
    files = {"compose.ghcr.yaml": compose.replace(local, image),
             "host.json": git("show", "HEAD:dashboards/host.json"),
             "LICENSE": git("show", "HEAD:LICENSE")}
    files["SHA256SUMS"] = b"".join(f"{digest(data)}  {name}\n".encode()
                                   for name, data in files.items())
    return files


def check_assets(folder, scan):
    expected = release_files()
    require(not folder.is_symlink() and {p.name for p in folder.iterdir()} == expected.keys(),
            "Unexpected release inventory")
    for name, data in expected.items():
        path = folder / name
        require(path.is_file() and not path.is_symlink() and path.read_bytes() == data,
                "Release file differs from approved source")
        scan(data)


# Alpine apk embeds two fixed upgrade markers that trigger generic-api-key.
APK_MARKERS = {
    "37fb11b5bbaf50b46e7010f4b4ad908687bdb1c406c19ed50a82138b471b2e96",
    "b7b44488291a655a752fe3e87980b56f89a0df6947f5a829e54e49cb0eef928f",
}


def filter_apk_markers(data):
    return re.sub(rb"APK_(?:PRE|SELF)UPGRADE_TOKEN=[ -~]+",
                  lambda m: b"" if digest(m.group()) in APK_MARKERS else m.group(), data)


def check_image(path, scan, image_id):
    with tarfile.open(path) as archive:
        require(len(set(archive.getnames())) == len(archive.getnames()), "Duplicate archive entry")

        def read(name):
            entry = archive.getmember(name)
            require(entry.isfile() and entry.size <= 64 << 20, "Invalid image member")
            return archive.extractfile(entry).read()

        manifest = read("manifest.json")
        scan(manifest)
        item, = json.loads(manifest)
        config = read(item["Config"])
        require("sha256:" + digest(config) == image_id, "Wrong image config")
        scan(config)
        info = json.loads(config)
        scan(json.dumps(info, ensure_ascii=False).encode())
        layers = item["Layers"]
        diffs = info["rootfs"]["diff_ids"]
        require(len(layers) == len(diffs) == 3, "Review changed runtime layers")
        for index, name in enumerate(layers):
            data = read(name)
            if data.startswith(b"\x1f\x8b"):
                with gzip.GzipFile(fileobj=io.BytesIO(data)) as stream:
                    data = stream.read((64 << 20) + 1)
            require(len(data) <= 64 << 20 and "sha256:" + digest(data) == diffs[index],
                    "Incomplete or unsupported layer")
            files = []
            filtered = bytearray(data)
            with tarfile.open(fileobj=io.BytesIO(data), mode="r:", ignore_zeros=True) as layer:
                for entry in layer:
                    path = entry.name.removeprefix("./")
                    require(not path.startswith("/") and ".." not in path.split("/"),
                            "Invalid layer path")
                    require(not re.search(r"(^|/)(\.git|\.env|\.ssh|\.cargo)(/|$)|\.(rs|key|p12)$",
                                          path, re.I), "Unexpected runtime file")
                    if entry.isfile():
                        files.append(path)
                        if path == "sbin/apk":
                            start = entry.offset_data
                            clean = filter_apk_markers(layer.extractfile(entry).read())
                            filtered[start:start + entry.size] = clean.ljust(entry.size, b"\0")
            scan(bytes(filtered))
            require(files if index < 2 else files == ["usr/local/bin/tiinno-pulse"],
                    "Unexpected runtime payload")


def check_tokens(data, tokens):
    if tokens:
        for word in set(re.findall(rb"[a-z0-9]{5,}", data.lower())):
            require(digest(word) not in tokens, "Restricted identifier")


def reviewed_head():
    # Push jobs queue before the post-merge review. Only the protected environment
    # supplies a receipt after review. Tags and manual releases still use the pin.
    if os.getenv("GITHUB_EVENT_NAME") != "push" or os.getenv("GITHUB_REF") != "refs/heads/main":
        return os.getenv("REVIEWED_HEAD")
    sha = os.getenv("GITHUB_SHA", "")
    run = os.getenv("GITHUB_RUN_ID", "")
    policy = os.getenv("BLOCKED_DIGESTS", "")
    require(re.fullmatch("[0-9a-f]{40}", sha) and run.isdecimal() and policy and
            os.getenv("SOURCE_REVIEW") == f"{sha}:{run}:{digest(policy.encode())}",
            "Missing or stale source review")
    return sha


def main():
    image, image_id, output, gitleaks = sys.argv[1:]
    approved = reviewed_head() if os.getenv("REQUIRE_REVIEW") == "1" else None
    tokens = set(os.getenv("BLOCKED_DIGESTS", "").split())
    if os.getenv("REQUIRE_REVIEW") == "1":
        require(approved and tokens and all(re.fullmatch("[a-f0-9]{64}", t) for t in tokens),
                "Missing distribution policy")
    with tempfile.TemporaryDirectory() as tmp:
        def scan(data):
            check_tokens(data, tokens)
            # Flatten binary strings without extracting untrusted paths or applying whiteouts.
            strings = re.findall(rb"[\x20-\x7e]{4,}", data) if b"\0" in data else [data]
            (Path(tmp) / digest(data)).write_bytes(b"\n".join(strings))

        check_history(scan, approved)
        folder = Path(output)
        folder.mkdir()
        for name, data in release_files().items():
            (folder / name).write_bytes(data)
        check_assets(folder, scan)
        check_image(image, scan, image_id)
        subprocess.run([gitleaks, "dir", "--no-banner", "--redact=100", tmp], check=True)
        print("History, release assets, image config and all runtime layers passed")


if __name__ == "__main__":
    main()
