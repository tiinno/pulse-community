import io
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest

import distribution as gate


def archive(files):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as tar:
        for name, data in files.items():
            entry = tarfile.TarInfo(name)
            entry.size = len(data)
            tar.addfile(entry, io.BytesIO(data))
    return buffer.getvalue()


def scan(data):
    gate.check_tokens(data, {gate.digest(b"canaryword")})


class DistributionTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_committer_only(self):
        from unittest.mock import patch
        identity = b"committer Example <canaryword@example.org>"
        stamp = identity + b" 123 +0000"
        with patch.object(gate, "VERIFIED_COMMITTER", gate.digest(identity)):
            scan(gate.commit_payload(stamp + b"\n\nmessage"))
            for data in (b"author" + stamp[9:], stamp + b"x", b"\n\n" + stamp,
                         stamp + b"\n\ncanaryword", stamp.replace(b"Example", b"Other")):
                with self.assertRaises(SystemExit):
                    scan(gate.commit_payload(data))
            with self.assertRaises(SystemExit):
                scan(stamp)

    def test_deleted_content_and_stale_approval(self):
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(self.root)

        def git(*args):
            subprocess.run(["git", "-c", "user.name=Example", "-c", "user.email=test@example.org",
                            *args], check=True, stdout=subprocess.DEVNULL)

        git("init", "-q")
        Path("test").write_text("ok")
        git("add", "test")
        git("commit", "-m", "clean")
        head = gate.git("rev-parse", "HEAD").decode().strip()
        gate.check_history(scan, head)
        Path("test").write_text("CANARYWORD")
        git("commit", "-am", "temporary")
        git("rm", "test")
        git("commit", "-m", "removed")
        with self.assertRaisesRegex(SystemExit, "approval"):
            gate.check_history(scan, head)
        with self.assertRaisesRegex(SystemExit, "Restricted"):
            gate.check_history(scan, None)

    def test_unknown_apk_value_is_scanned(self):
        changed = b"APK_PREUPGRADE_TOKEN=canaryword"
        self.assertEqual(gate.filter_apk_markers(changed), changed)

    def test_release_inventory(self):
        for name, data in gate.release_files().items():
            (self.root / name).write_bytes(data)
        gate.check_assets(self.root, scan)
        extra = self.root / "unexpected"
        extra.write_bytes(b"extra")
        with self.assertRaises(SystemExit):
            gate.check_assets(self.root, scan)
        extra.unlink()
        (self.root / "LICENSE").write_bytes(b"changed")
        with self.assertRaises(SystemExit):
            gate.check_assets(self.root, scan)

    def image(self, first=b"clean", label="clean"):
        files = {"one": archive({"file": first}), "two": archive({".wh.file": b""}),
                 "three": archive({"usr/local/bin/tiinno-pulse": b"binary"})}
        diffs = ["sha256:" + gate.digest(data) for data in files.values()]
        config = json.dumps({"rootfs": {"diff_ids": diffs}, "label": label}).encode()
        manifest = [{"Config": "config", "Layers": list(files)}]
        files.update({"config": config, "manifest.json": json.dumps(manifest).encode()})
        image = self.root / "image.tar"
        image.write_bytes(archive(files))
        return image, "sha256:" + gate.digest(config)

    def test_hidden_layer_and_metadata(self):
        path, identity = self.image()
        gate.check_image(path, scan, identity)
        with self.assertRaises(SystemExit):
            gate.check_image(path, scan, "wrong")
        for values in ({"first": b"\x00CanaryWord\x00"}, {"label": "canaryword"}):
            path, identity = self.image(**values)
            with self.assertRaisesRegex(SystemExit, "Restricted"):
                gate.check_image(path, scan, identity)


if __name__ == "__main__":
    unittest.main()
