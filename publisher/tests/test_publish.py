"""Run with: /usr/bin/python3 -I publisher/tests/test_publish.py"""
import datetime as dt
import importlib.util
import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("publish", os.path.join(HERE, "..", "publish.py"))
publish = importlib.util.module_from_spec(spec)
spec.loader.exec_module(publish)

NOW = dt.datetime(2026, 12, 2, 12, 0, 0, tzinfo=dt.timezone.utc).timestamp()
UUID = "11111111-1111-4111-8111-111111111111"


class BuildEntry(unittest.TestCase):
    def test_converts_quota_json(self):
        quota = {"u5": 0.0, "u7": 50.0, "r7": "2026-12-08T23:00:00.586391+00:00", "age_s": 120, "src": "api", "fresh": True}
        entry = publish.build_entry(UUID, "a@example.test", quota, NOW)
        self.assertEqual(entry, {"id": UUID, "email": "a@example.test", "weekly_pct": 50.0,
                                 "weekly_resets_at": "2026-12-08T23:00:00Z", "fetched_at": "2026-12-02T11:58:00Z"})

    def test_missing_reset_is_null_and_pct_is_clamped(self):
        entry = publish.build_entry(UUID, "a@example.test", {"u7": 101.5, "r7": "", "age_s": 0}, NOW)
        self.assertIsNone(entry["weekly_resets_at"])
        self.assertEqual(entry["weekly_pct"], 100.0)

    def test_no_measurement_gives_none(self):
        self.assertIsNone(publish.build_entry(UUID, "a@example.test", {"u7": None}, NOW))
        self.assertIsNone(publish.build_entry(UUID, "a@example.test", {}, NOW))
        self.assertIsNone(publish.build_entry(UUID, "a@example.test", {"u7": True}, NOW))

    def test_offsets_are_normalised_to_utc(self):
        self.assertEqual(publish.iso_z(publish.parse_iso("2026-12-08T01:00:00+02:00")), "2026-12-07T23:00:00Z")
        self.assertIsNone(publish.parse_iso("garbage"))


class SubscriptionStatus(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.account = {"id": "one", "config_dir": self.tmp}

    def run_with_script(self, source):
        path = os.path.join(self.tmp, "billing.py")
        with open(path, "w") as f:
            f.write(source)
        with mock.patch.object(publish, "BILLING_PY", path):
            return publish.read_subscription_status(self.account)

    def test_canceled_is_passed_through_raw(self):
        self.assertEqual(self.run_with_script('import json; print(json.dumps({"status": "canceled", "age_s": 3}))'), "canceled")
        for raw in ("active", "past_due", "trialing"):
            self.assertEqual(self.run_with_script('print(\'{"status": "%s"}\')' % raw), raw)

    def test_config_dir_is_given_to_the_script(self):
        src = 'import json, os; print(json.dumps({"status": "active" if os.environ["CLAUDE_CONFIG_DIR"] == %r else "wrong"}))' % self.tmp
        self.assertEqual(self.run_with_script(src), "active")

    def test_inconnu_gives_unknown(self):
        self.assertEqual(self.run_with_script('print(\'{"inconnu": "token"}\')'), "unknown")

    def test_empty_or_odd_status_gives_unknown(self):
        for body in ('{"status": ""}', '{"status": null}', '{"status": 3}', '{"status": "x y"}', '[1]', 'not json', ''):
            self.assertEqual(self.run_with_script("print(%r)" % body), "unknown", body)

    def test_failing_subprocess_gives_unknown(self):
        self.assertEqual(self.run_with_script("import sys; sys.exit(3)"), "unknown")
        self.assertEqual(self.run_with_script("raise RuntimeError('boom')"), "unknown")
        with mock.patch.object(publish, "BILLING_PY", os.path.join(self.tmp, "missing.py")):
            self.assertEqual(publish.read_subscription_status(self.account), "unknown")

    def test_timeout_gives_unknown(self):
        with mock.patch.object(publish, "BILLING_TIMEOUT_S", 1):
            self.assertEqual(self.run_with_script("import time; time.sleep(30)"), "unknown")


class Collect(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.accounts = []
        for name, uuid, email in (("one", UUID, "One@Example.test"), ("two", "22222222-2222-4222-8222-222222222222", "two@example.test")):
            cfg = os.path.join(self.tmp, name)
            os.makedirs(cfg)
            with open(os.path.join(cfg, ".claude.json"), "w") as f:
                json.dump({"oauthAccount": {"accountUuid": uuid, "emailAddress": email}}, f)
            self.accounts.append({"id": name, "config_dir": cfg, "enabled": True})
        # Collect must never reach the real billing script (network): default to a fake that has no answer.
        patcher = mock.patch.object(publish, "read_subscription_status", lambda account: "unknown")
        patcher.start()
        self.addCleanup(patcher.stop)

    def test_identity_comes_from_the_profile_of_the_config_dir(self):
        self.assertEqual(publish.identity(self.accounts[0]), (UUID, "one@example.test"))

    def test_collects_in_order_and_skips_failures_and_disabled(self):
        answers = {"one": {"u7": 10, "r7": "2026-12-08T00:00:00+00:00", "age_s": 5}}

        def fake(account):
            if account["id"] not in answers:
                raise ValueError("boom")
            return answers[account["id"]]

        disabled = {"id": "off", "config_dir": self.tmp, "enabled": False}
        with mock.patch.object(publish, "read_quota", fake), mock.patch.object(publish, "cached_rows", lambda: {}), redirect_stdout(io.StringIO()) as out:
            entries, enabled = publish.collect(self.accounts + [disabled], NOW)
        self.assertEqual([e["email"] for e in entries], ["one@example.test"])
        self.assertEqual(enabled, 2)
        self.assertIn("skip two", out.getvalue())
        self.assertNotIn("@", out.getvalue())  # logs never carry an address

    def test_every_entry_carries_the_status_including_cached_ones(self):
        statuses = {"one": "canceled", "two": "active"}
        rows = {"two": {"u7": 77.0, "r7": NOW + 86400, "age_s": 2900, "id": "two", "known": True}}

        def fake(account):
            if account["id"] == "two":
                raise ValueError("inconnu")
            return {"u7": 10, "r7": "", "age_s": 0}

        with mock.patch.object(publish, "read_quota", fake), mock.patch.object(publish, "cached_rows", lambda: rows), \
                mock.patch.object(publish, "read_subscription_status", lambda a: statuses[a["id"]]), redirect_stdout(io.StringIO()):
            entries, _ = publish.collect(self.accounts, NOW)
        self.assertEqual({e["email"]: e["subscription_status"] for e in entries}, {"one@example.test": "canceled", "two@example.test": "active"})

    def test_falls_back_to_the_cached_reading_when_quota_py_has_no_answer(self):
        def fake(account):
            raise ValueError("inconnu")

        rows = {"two": {"u7": 77.0, "r7": NOW + 86400, "age_s": 2900, "id": "two", "known": True}}
        with mock.patch.object(publish, "read_quota", fake), mock.patch.object(publish, "cached_rows", lambda: rows), redirect_stdout(io.StringIO()):
            entries, enabled = publish.collect(self.accounts, NOW)
        self.assertEqual([e["email"] for e in entries], ["two@example.test"])
        self.assertEqual(entries[0]["weekly_pct"], 77.0)
        self.assertEqual(entries[0]["weekly_resets_at"], "2026-12-03T12:00:00Z")
        self.assertEqual(entries[0]["fetched_at"], publish.iso_z(NOW - 2900))  # old reading: the API will flag it stale

    def test_account_without_identity_is_skipped(self):
        bare = {"id": "bare", "config_dir": os.path.join(self.tmp, "missing")}
        with mock.patch.object(publish, "read_quota", lambda a: {"u7": 1}), mock.patch.object(publish, "cached_rows", lambda: {}), redirect_stdout(io.StringIO()):
            entries, enabled = publish.collect([bare], NOW)
        self.assertEqual((entries, enabled), ([], 1))

    def test_main_replaces_only_when_all_enabled_accounts_were_measured(self):
        listing = os.path.join(self.tmp, "accounts.json")
        with open(listing, "w") as f:
            json.dump({"accounts": self.accounts}, f)
        sent = []
        full = lambda a: {"u7": 1, "r7": "", "age_s": 0}
        partial = lambda a: full(a) if a["id"] == "one" else (_ for _ in ()).throw(ValueError("x"))
        env = {"SWITCHER_URL": "https://api.test", "SWITCHER_KEY": "k"}
        with mock.patch.object(publish, "ACCOUNTS", listing), mock.patch.dict(os.environ, env), mock.patch.object(publish, "cached_rows", lambda: {}), \
                mock.patch.object(publish, "put", lambda u, k, p: sent.append(p) or 200), redirect_stdout(io.StringIO()):
            with mock.patch.object(publish, "read_quota", full):
                self.assertEqual(publish.main([]), 0)
            with mock.patch.object(publish, "read_quota", partial):
                self.assertEqual(publish.main([]), 0)
            with mock.patch.object(publish, "read_quota", lambda a: (_ for _ in ()).throw(ValueError("x"))):
                self.assertEqual(publish.main([]), 1)  # nothing measured: nothing sent
        self.assertEqual([p["replace"] for p in sent], [True, False])

    def test_refused_publish_is_a_failure(self):
        listing = os.path.join(self.tmp, "accounts.json")
        with open(listing, "w") as f:
            json.dump({"accounts": self.accounts[:1]}, f)
        env = {"SWITCHER_URL": "https://api.test", "SWITCHER_KEY": "k"}
        with mock.patch.object(publish, "ACCOUNTS", listing), mock.patch.dict(os.environ, env), \
                mock.patch.object(publish, "read_quota", lambda a: {"u7": 1}), \
                mock.patch.object(publish, "put", lambda u, k, p: 401), redirect_stdout(io.StringIO()) as out:
            self.assertEqual(publish.main([]), 1)
        self.assertIn("HTTP 401", out.getvalue())

    def test_trim_log(self):
        path = os.path.join(self.tmp, "log")
        with open(path, "w") as f:
            f.write("x" * 50 + "\n" + ("line\n" * 300_000))
        publish.trim_log(path)
        self.assertLess(os.path.getsize(path), publish.LOG_KEEP_BYTES + 10)


if __name__ == "__main__":
    unittest.main()
