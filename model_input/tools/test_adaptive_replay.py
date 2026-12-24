import hashlib
import unittest
from collections import Counter

from prepare_adaptive_replay import REPLICATION_SEEDS, confirmation, fixture_bytes, personal
from report_adaptive_replay import combine_histories, paired_changes, verify_run


class AdaptiveReplayTest(unittest.TestCase):
    def test_different_futures_with_same_training_history_cannot_be_combined(self):
        history = '图书馆里\t看书\n' * 1280
        inputs = dict(rounds=2, requests=320, wait_ms=200, sparse_only=False, methods=['fusion'])
        groups = []
        for future in ('看书', '自习', '查资料', '借书'):
            rows = history + f'图书馆里\t{future}\n' * 320
            digest = hashlib.sha256(rows.encode()).hexdigest()
            groups.append(dict(inputs=dict(inputs, fixture_sha256=digest), runs=[]))
        with self.assertRaises(ValueError):
            combine_histories(groups)

    def test_replicas_share_templates_but_draw_distinct_histories_and_future_words(self):
        self.assertEqual(list(REPLICATION_SEEDS), list(range(20261225, 20261229)))
        old = {p for batch in (personal(), confirmation()) for rows in batch for p, _ in rows}
        histories, futures, templates = set(), set(), set()
        checksums = [
            '73b504c905542c8d828377d4599dafacb036d1211c4364e1e8b72f3e1865832a',
            '508593ac39d66a66d6ae2745c54a419afc4aefc7ed2da3b7da48bbb805dac4a5',
            '3b3d17de915d2c89b17a2571ec4e53b2109c811d2e0ac678a4a1e46dd2f7df82',
            '5aaf8939210ed25c929901400e85b1cb9e792fe7a6f18ba9811ca6a523b220b4',
        ]
        for seed, digest in zip(REPLICATION_SEEDS, checksums, strict=True):
            train, future = confirmation(seed)
            self.assertEqual((train, future), confirmation(seed))
            fixture = ''.join(f'{p}\t{w}\n' for p, w in train + future).encode('utf-8')
            self.assertEqual(hashlib.sha256(fixture).hexdigest(), digest)
            self.assertEqual((len(train), len(future)), (1280, 320))
            self.assertTrue(old.isdisjoint(p for p, _ in train + future))
            histories.add(tuple(train))
            futures.add(tuple(future))
            templates.add(tuple(p for p, _ in train + future))
            self.assertEqual(Counter(Counter(p for p, _ in train).values()), {20: 64})
            self.assertEqual(Counter(Counter(p for p, _ in future).values()), {1: 192, 2: 64})
        self.assertEqual((len(histories), len(futures), len(templates)), (4, 4, 1))

    def test_history_comparison_sums_hits_once_and_keeps_process_timings_separate(self):
        meta = dict(rounds=2, requests=320, wait_ms=200, sparse_only=False, methods=['fusion'])

        def example(seed, first, second):
            history, future = confirmation(seed)
            digest = hashlib.sha256(fixture_bytes(history + future)).hexdigest().upper()
            rows = [dict(round=i, build=build, method='fusion', ranks=ranks.ljust(320, '-'),
                         p50_us=10 * i, p95_us=50 * i, cpu_us=100 * i,
                         peak_bytes=1048576, submissions=2, joules=1, timeout=0)
                    for i, ranks in enumerate((first, second), 1) for build in ('before', 'after')]
            return dict(inputs=dict(meta, fixture_sha256=digest), runs=rows)

        one = example(20261225, '1-2', '112')
        two = example(20261226, '101', '000')
        others = [example(seed, '', '') for seed in (20261227, 20261228)]
        two['runs'][-1]['joules'] = None
        result = combine_histories([one, two, *others])['fusion']['after']
        self.assertEqual(result['requests_per_round'], 1280)
        self.assertEqual(result['hits'], [(3, 4), (2, 3)])
        self.assertEqual(result['shown'], [5, 6])
        self.assertEqual(result['wrong'], [1, 3])
        self.assertIsNone(result['median_per_run']['joules'])
        self.assertEqual(result['median_per_run']['p95_us'], 75)
        self.assertEqual(result['median_per_run']['submissions'], 2)
        with self.assertRaises(ValueError):
            combine_histories([one, one, *others])
        with self.assertRaises(ValueError):
            combine_histories([one, two, others[0], example(20261224, '', '')])
        two['inputs']['wait_ms'] = 50
        with self.assertRaises(ValueError):
            combine_histories([one, two, *others])

    def test_confirmation_has_new_history_and_deterministic_independent_draws(self):
        train, future = confirmation()
        self.assertEqual((train, future), confirmation())
        fixture = ''.join(f'{p}\t{w}\n' for p, w in train + future).encode('utf-8')
        self.assertEqual(hashlib.sha256(fixture).hexdigest(),
                         '89d35a6554194fa0b502cb36e4bc38f25dc3306f942e4b07fb28b4a996682b8c')
        self.assertEqual((len(train), len(future)), (1280, 320))
        old = {p for rows in personal() for p, _ in rows}
        self.assertTrue(old.isdisjoint(p for p, _ in train + future))
        history = Counter(p for p, _ in train)
        self.assertEqual(Counter(history.values()), {20: 64})
        counts = Counter(p for p, _ in future)
        self.assertEqual(Counter(counts.values()), {1: 192, 2: 64})
        self.assertEqual({p for p, n in counts.items() if n == 2}, set(history))
        self.assertTrue(any(len({t for prefix, t in future if prefix == p}) > 1 for p in history))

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
        network = dict(parameter_bytes=700, file_bytes=3500, fit_us=450)
        dual = dict(row, method='no-general')
        report['method'] = 'no-general'
        with self.assertRaisesRegex(ValueError, 'Unexpected network'):
            verify_run(dual, dict(report, network=network), meta)
        self.assertIsNone(verify_run(dual, report, meta, require_network=True)['network'])
        meta['sparse_only'] = False
        paired['sparse'] = False
        report['split'] = [20, 0, 5]
        report['test'] = dict(all=cohort, sparse=dict(samples=0), repeated=cohort,
                              changed=dict(samples=0), new_context=dict(samples=0))
        with self.assertRaisesRegex(ValueError, 'Missing network'):
            verify_run(dual, report, meta, require_network=True)
        verified = verify_run(dual, dict(report, network=network), meta, require_network=True)
        self.assertEqual(verified['network'], network)
        self.assertEqual(verified['context_timing']['repeated'],
                         dict(shown=3, timeouts=0, p50_us=18, p95_us=25))
        for field in ('coverage', 'timeout'):
            report['test']['repeated'] = dict(cohort, **{field: .2})
            with self.assertRaisesRegex(ValueError, 'Cohort totals'):
                verify_run(dual, dict(report, network=network), meta)
