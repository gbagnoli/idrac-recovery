import importlib.machinery
import importlib.util
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch


loader = importlib.machinery.SourceFileLoader(
    "recover_local", str(Path(__file__).resolve().parents[1] / "scripts/recover-local")
)
spec = importlib.util.spec_from_loader(loader.name, loader)
local = importlib.util.module_from_spec(spec)
loader.exec_module(local)


class RecoveryTests(unittest.TestCase):
    @patch.object(local.getpass, "getpass", return_value="vault-password")
    @patch.object(local.subprocess, "run")
    def test_vault_reads_only_selected_fields_with_password_on_stdin(self, run, prompt):
        run.return_value = SimpleNamespace(returncode=0, stdout="token\nfr-par-1\n123\n192.0.2.1\n")
        with tempfile.NamedTemporaryFile() as database:
            args = SimpleNamespace(database=Path(database.name), manual=False,
                                   keepassxc_cli="keepassxc-cli", key_file=None,
                                   entry="skillet/environments/prod/hosts/clamps/idrac-recovery")
            settings = local.vault_settings(args)
        self.assertEqual(settings["Password"], "token")
        self.assertEqual(run.call_args.kwargs["input"], "vault-password\n")
        self.assertNotIn("vault-password", run.call_args.args[0])
        self.assertEqual(run.call_args.args[0].count("--attributes"), 4)

    def test_explicit_target_overrides_vault(self):
        args = SimpleNamespace(zone="nl-ams-1", server=456, bmc="192.0.2.2")
        local.configure(args, {"SCALEWAY_ZONE": "fr-par-1", "SCALEWAY_SERVER_ID": "123", "BMC_IPV4": "192.0.2.1"})
        self.assertEqual((args.zone, args.server, args.bmc), ("nl-ams-1", 456, "192.0.2.2"))

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.receipt = Path(self.tmp.name) / "session.json"
        self.recovery = local.Recovery(
            SimpleNamespace(zone="fr-par-1", server=123, cleanup=False),
            "test-token", self.receipt,
        )
        self.access = {"url": "https://192.0.2.1", "login": "user", "expires_at": "later"}
        self.state = {"name": "idrac-local-test", "identity": local.Recovery.identity(self.access)}
        self.recovery.save(self.state)

    @patch.object(local.subprocess, "run", return_value=SimpleNamespace(returncode=1))
    @patch.object(local, "podman")
    def test_cleanup_deletes_matching_session_and_waits_for_absence(self, podman, run):
        self.recovery.api = Mock(side_effect=[self.access, None, None])
        self.recovery.cleanup(self.state)
        self.assertEqual(self.recovery.api.call_args_list[1].args, ("DELETE",))
        self.assertFalse(self.receipt.exists())
        podman.assert_called_once_with("rm", "--force", "--ignore", "idrac-local-test")

    @patch.object(local.subprocess, "run", return_value=SimpleNamespace(returncode=1))
    @patch.object(local, "podman")
    def test_cleanup_keeps_receipt_and_does_not_delete_other_session(self, podman, run):
        self.recovery.api = Mock(return_value={**self.access, "login": "someone-else"})
        with self.assertRaisesRegex(RuntimeError, "Cannot prove ownership"):
            self.recovery.cleanup(self.state)
        self.recovery.api.assert_called_once_with()
        self.assertTrue(self.receipt.exists())

    @patch.object(local.subprocess, "run", return_value=SimpleNamespace(returncode=1))
    @patch.object(local, "podman")
    def test_unknown_post_outcome_requires_manual_reconciliation(self, podman, run):
        self.recovery.api = Mock(return_value=None)
        with self.assertRaisesRegex(RuntimeError, "Start outcome is unknown"):
            self.recovery.cleanup({**self.state, "identity": None})
        self.assertTrue(self.receipt.exists())

    def test_refuses_to_start_with_existing_receipt(self):
        self.recovery.api = Mock()
        with self.assertRaisesRegex(RuntimeError, "receipt exists"):
            self.recovery.run()
        self.recovery.api.assert_not_called()

    def test_pending_credentials_cannot_prove_ownership(self):
        self.assertIsNone(local.Recovery.identity({"url": None, "login": None}))

    @patch.object(local.signal, "signal")
    @patch.object(local.time, "sleep")
    @patch.object(local, "podman")
    @patch.object(local.subprocess, "run")
    def test_start_passes_credentials_on_stdin_and_cleans_up_on_viewer_exit(self, subprocess_run, podman, sleep, signal):
        self.receipt.unlink()
        self.recovery.args.bmc = "192.0.2.1"
        self.recovery.args.minutes = 30
        self.recovery.args.port = 5800
        access = {**self.access, "status": "created", "password": "temporary-password"}
        self.recovery.api = Mock(side_effect=[None, None, access])
        self.recovery.egress = Mock(return_value="8.8.8.8")
        self.recovery.cleanup = Mock()
        podman.return_value = "false"
        self.recovery.run()
        calls = podman.call_args_list
        secret_calls = [call for call in calls if call.args[:2] == ("secret", "create")]
        self.assertEqual([call.kwargs["data"] for call in secret_calls], [b"user", b"temporary-password"])
        self.assertNotIn("temporary-password", str([call.args for call in calls]))
        run = next(call for call in calls if call.args[0] == "run")
        self.assertIn("127.0.0.1:5800:5800", run.args)
        self.assertIn("--timeout", run.args)
        self.recovery.cleanup.assert_called_once()
        self.assertEqual(self.recovery.cleanup.call_args.args[0]["identity"], self.state["identity"])


if __name__ == "__main__":
    unittest.main()
