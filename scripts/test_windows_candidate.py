import hashlib
import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from windows_candidate import filenames, fingerprint, local, receive


class AcceptedWindowsAssets(unittest.TestCase):
    def test_receive_checks_the_prepared_draft_and_downloaded_bytes(self):
        tag = "V1.2.3"
        names, _ = filenames(tag)
        hashes = {name: hashlib.sha256(name.encode()).hexdigest() for name in names}
        draft = {"draft": True, "tag_name": tag, "assets": [
            {"name": name, "state": "uploaded", "digest": "sha256:" + digest}
            for name, digest in hashes.items()
        ]}
        environment = {"DRAFT_ID": "42", "GITHUB_REPOSITORY": "example/MyWubi"}
        with tempfile.TemporaryDirectory() as temp, patch.dict(os.environ, environment):
            for corrupt in (False, True):
                target = Path(temp) / str(corrupt)

                def download(command, check):
                    self.assertTrue(check)
                    self.assertEqual(set(command[7::2]), names)
                    for name in names:
                        data = b"changed" if corrupt and name.endswith(".exe") else name.encode()
                        (target / name).write_bytes(data)

                with patch("subprocess.check_output", return_value=json.dumps(draft)) as api, patch("subprocess.run", download):
                    if corrupt:
                        with self.assertRaisesRegex(ValueError, "differs"):
                            receive(target, tag, fingerprint(hashes))
                    else:
                        receive(target, tag, fingerprint(hashes))
                    api.assert_called_once_with(["gh", "api", "repos/example/MyWubi/releases/42"])

    def test_fingerprint_binds_every_delivered_byte_and_optional_delta(self):
        tag = "V1.2.3"
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            needed, allowed = filenames(tag)
            for name in sorted(needed):
                (directory / name).write_bytes(name.encode())
            accepted = local(directory, tag)
            (directory / "assets.win.json").write_text("Velopack build metadata")
            self.assertEqual(local(directory, tag), accepted)
            delta = directory / (allowed - needed).pop()
            delta.write_bytes(b"delta")
            self.assertNotEqual(local(directory, tag), accepted)
            delta.unlink()
            setup = directory / "MyWubi-win-Setup.exe"
            setup.write_bytes(b"different installer")
            self.assertNotEqual(local(directory, tag), accepted)
            setup.unlink()
            with self.assertRaisesRegex(ValueError, "missing Windows assets"):
                local(directory, tag)
