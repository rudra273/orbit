import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from uuid import UUID
import verify


class Recovery(unittest.TestCase):
    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.archive = Path(d.name) / "test.dump"
        self.archive.write_bytes(b"PGDMPtest")
        self.calls = []
        self.result = "1|3|2|0|0|0"

    def run_check(self, *args, **kw):
        self.assertEqual(kw["endpoint"], "unix:///tmp/test.sock")
        self.calls.append(args)
        if args[0] == "run":
            self.assertIn("--network=none", args)
            self.assertIn("--pull=never", args)
            return "container_id"
        if "pg_restore" in args:
            self.assertEqual(kw["source"].read(), b"PGDMPtest")
            self.assertIn("--single-transaction", args)
        if "psql" in args:
            return "t" if "pg_is_in_recovery" in args[-1] else self.result
        return ""

    def check(self):
        with patch.dict(verify.os.environ, {"DOCKER_HOST":"unix:///tmp/test.sock"}, clear=True), \
             patch.object(verify,"docker",self.run_check):
            return verify.verify(self.archive, UUID(int=1))

    def test_verifies_and_cleans_only_own_instance(self):
        self.assertEqual(self.check(), (1,3,2))
        self.assertEqual(self.calls[-1], ("rm","-f","container_id"))

    def test_rejects_corruption_or_auth_state(self):
        for row in ["0|0|0|0|0|0", "1|3|2|1|0|0", "1|3|2|0|1|0", "1|3|2|0|0|1"]:
            self.result=row
            with self.assertRaises(ValueError):
                self.check()
            self.assertEqual(self.calls[-1], ("rm","-f","container_id"))

    def test_rejects_plain_text(self):
        self.archive.write_text("not a dump")
        with self.assertRaises(ValueError):
            self.check()
        self.assertFalse(self.calls)
