import unittest

from desktop_faults import CASES


class ProviderFaultChecks(unittest.TestCase):
    def test_duplicate_call_repair_requires_one_reply_per_distinct_call(self):
        def paired(calls, replies):
            messages = [{"role": "assistant", "tool_calls": [{"id": i} for i in calls]}]
            messages.extend({"role": "tool", "tool_call_id": i} for i in replies)
            trial = {"requests": [{"body": {"messages": messages}}]}
            return CASES["ids-duplicate"]["check"](trial)["paired"]

        self.assertTrue(paired(["a", "b"], ["b", "a"]))
        self.assertFalse(paired(["a", "a"], ["a", "a"]))
        self.assertFalse(paired(["a", "b"], ["a", "c"]))
        self.assertFalse(paired(["a", "b"], ["a", "b", "a"]))

    def test_provider_suite_keeps_its_coverage(self):
        self.assertGreaterEqual(len(CASES), 65)
        self.assertGreaterEqual(sum(c["critical"] for c in CASES.values()), 29)

    def test_startup_failure_reports_exit_and_display_without_dumping_logs(self):
        from desktop_faults import startup_failure
        self.assertEqual(startup_failure(101, "Failed to initialize gtk! private data"),
                         "exit=101 GTK initialization failed")
        self.assertEqual(startup_failure(2, "private data"), "exit=2")
