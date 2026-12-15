import os
import stat
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import mobile


class MobileSetup(unittest.TestCase):
    def test_first_run_preserves_existing_identity_on_repeat(self):
        with tempfile.TemporaryDirectory() as directory:
            previous = os.getcwd()
            self.addCleanup(os.chdir, previous)
            os.chdir(directory)
            Path(".env.example").write_text("ORBIT_TENANT_ID=\nORBIT_TOKEN=\n")
            mobile.init_env()
            created = Path(".env").read_text()
            self.assertRegex(created, r"ORBIT_TOKEN=[0-9a-f]{64}\n")
            self.assertRegex(created, r"ORBIT_TENANT_ID=[0-9a-f-]{36}\n")
            self.assertEqual(stat.S_IMODE(Path(".env").stat().st_mode), 0o600)
            mobile.init_env()
            self.assertEqual(Path(".env").read_text(), created)
            os.chdir(previous)

    def test_mac_shell_wrapper_is_replaced_by_its_foreground_process(self):
        app = "/Applications/Tailscale.app/Contents/MacOS/Tailscale"
        with tempfile.TemporaryDirectory() as directory:
            cli = Path(directory) / "tailscale"
            with patch.object(mobile.shutil, "which", return_value=str(cli)), patch.object(Path, "is_file", return_value=True):
                cli.write_text(f'#!/bin/sh\n{app} "$@"\n')
                self.assertEqual(mobile.tailscale(), app)
                cli.write_text('#!/bin/sh\nexec other "$@"\n')
                self.assertEqual(mobile.tailscale(), str(cli))

    def test_occupied_routes_are_preserved(self):
        for config in [
            {"TCP": {"8787": {"HTTPS": True}}},
            {"AllowFunnel": {"mac.test.ts.net:8787": True}},
            {"Foreground": {"session": {"Web": {"mac.test.ts.net:8787": {}}}}},
        ]:
            with self.subTest(config=config), self.assertRaisesRegex(ValueError, "already has a handler"):
                mobile.check_serve_port(config)
        mobile.check_serve_port({"TCP": {"443": {"HTTPS": True}}})

    def test_private_origin_requires_connected_tailnet(self):
        with patch.object(mobile, "read_status", return_value={"BackendState": "NeedsLogin"}):
            with self.assertRaisesRegex(ValueError, "sign in"):
                mobile.mobile_origin("tailscale")
        status = {"BackendState": "Running", "Self": {"DNSName": "mac.example.ts.net."}}
        with patch.object(mobile, "read_status", return_value=status):
            self.assertEqual(mobile.mobile_origin("tailscale"), "https://mac.example.ts.net:8787")
