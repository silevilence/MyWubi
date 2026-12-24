import unittest

from prepare_adaptive_replay import personal
from report_adaptive_replay import paired_changes, verify_run


class AdaptiveReplayTest(unittest.TestCase):
    def test_daily_uses_one_history_and_four_future_requests_per_context(self):
        train, future = personal()
        self.assertEqual((len(train), len(future)), (1280, 320))
        self.assertEqual((train, future), personal())
        recent = dict(train)
        self.assertEqual(sum(p in recent and recent[p] != t for p, t in future), 40)
        self.assertEqual(len({p for p, _ in future if p not in recent}), 160)

    def test_equal_hit_counts_can_hide_switches(self):
        changes = paired_changes('1-213', '3-112', '1')
        self.assertEqual(changes, dict(gained=1, lost=1))
        self.assertEqual(paired_changes('1-213', '3-112', '123'), dict(gained=0, lost=0))
        with self.assertRaises(ValueError):
            paired_changes('1', '10', '1')

    def test_sparse_report_accepts_both_formats_and_checks_individual_ranks(self):
        meta = dict(requests=5, sparse_only=True, wait_ms=200)
        cohort = dict(samples=5, top1=.2, top3=.4, coverage=.6, false_positive=.2,
                      first_p50_us=18, first_p95_us=25, timeout=0)
        paired = dict(sparse=True, cpu_us=0, elapsed_us=100, general_submissions=0, ranks='12-0-')
        row = dict(method='only-ngram', submissions=0, cpu_us=0, replay_us=100, peak_bytes=500,
                   top1=.2, top3=.4, coverage=.6, false_positive=.2, timeout=0, p50_us=18, p95_us=25)
        report = dict(method='only-ngram', model=False, paired=paired, peak_bytes=500,
                      algorithm='ExactSuffix', budget_ms=200, split=[10, 0, 5], preload_ms=0)
        for populated, empty in [('all', 'sparse'), ('sparse', 'all')]:
            report['test'] = {populated: cohort, empty: dict(samples=0)}
            self.assertEqual(verify_run(row, report, meta)['ranks'], '12-0-')
            for bad in ['12-0', '12-0x', '11-0-', '12000']:
                with self.assertRaises(ValueError):
                    verify_run(row, dict(report, paired=dict(paired, ranks=bad)), meta)
            with self.assertRaises(ValueError):
                verify_run(dict(row, cpu_us=1), report, meta)
