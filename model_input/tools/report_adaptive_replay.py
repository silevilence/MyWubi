"""Verify paired replay outputs and preserve measurements without input text."""
import argparse
import hashlib
import json
import statistics
from pathlib import Path

from prepare_adaptive_replay import REPLICATION_SEEDS, confirmation, fixture_bytes


def read(path):
    return json.loads(path.read_text(encoding='utf-8-sig'))


def paired_changes(before, after, hits):
    pairs = [(a in hits, b in hits) for a, b in zip(before, after, strict=True)]
    return {'gained': pairs.count((False, True)), 'lost': pairs.count((True, False))}


def counts(cohort):
    n = cohort['samples']
    return [n, round(n * cohort['top1']), round(n * cohort['top3'])]


def timing(cohort):
    n = cohort['samples']
    return dict(shown=round(n * cohort['coverage']), timeouts=round(n * cohort['timeout']),
                p50_us=cohort['first_p50_us'], p95_us=cohort['first_p95_us'])


def verify_run(row, data, meta, *, require_network=False):
    n = meta['requests']
    few = meta['sparse_only']
    test = data['test']
    # The original harness ran a single cohort in both standalone modes.
    key = 'sparse' if few and test['sparse']['samples'] else 'all'
    group = test[key]
    paired = data['paired']
    ranks = paired['ranks']
    general = row['method'] in ('fusion', 'general', 'no-ngram', 'no-neural')
    neural = row['method'] in ('fusion', 'no-general', 'no-ngram', 'only-neural')
    network = data.get('network')
    if network is not None and (few or not neural or network['parameter_bytes'] <= 0):
        raise ValueError('Unexpected network in a sparse or disabled route, or invalid weights')
    if require_network and neural and not few and network is None:
        raise ValueError('Missing network in full-history trial. Check training before comparing.')
    if (n != len(ranks) or set(ranks) - set('0123-')
            or counts(group) != [n, ranks.count('1'), sum(c in '123' for c in ranks)]
            or test['all']['samples'] + test['sparse']['samples'] != n
            or group['coverage'] != (n - ranks.count('-')) / n
            or group['false_positive'] != ranks.count('0') / n
            or paired['sparse'] != few or data['model'] != general
            or data['method'] != row['method'] or data['budget_ms'] != meta['wait_ms']
            or data['split'][1:] != [0, n]
            or (few and not min(10, 4 * n - 4) <= data['split'][0] <= min(10, 4 * n))
            or (not few and not 4 * n - 4 <= data['split'][0] <= 4 * n)
            or paired['general_submissions'] != row['submissions']
            or row['submissions'] > (n if general else 0)
            or paired['cpu_us'] != row['cpu_us'] or paired['elapsed_us'] != row['replay_us']
            or data['peak_bytes'] != row['peak_bytes']):
        raise ValueError('Input, count or resource mismatch')
    for field, key in [('top1', 'top1'), ('top3', 'top3'), ('coverage', 'coverage'),
                       ('timeout', 'timeout'), ('false_positive', 'false_positive'),
                       ('p50_us', 'first_p50_us'), ('p95_us', 'first_p95_us')]:
        if row[field] != group[key]:
            raise ValueError(f'Mismatched field: {field}')
    result = dict(row, ranks=ranks, algorithm=data['algorithm'], fit_us=data.get('fit_us'),
                  preload_ms=data['preload_ms'], network=network)
    if not few:
        result['groups'] = {k: counts(test[k]) for k in ('repeated', 'changed', 'new_context')
                            if test[k]['samples']}
        details = {key: timing(test[key]) for key in result['groups']}
        if ([sum(v) for v in zip(*result['groups'].values())] != counts(group)
                or sum(v['shown'] for v in details.values()) != n - ranks.count('-')
                or sum(v['timeouts'] for v in details.values()) != timing(group)['timeouts']):
            raise ValueError('Cohort totals do not match ranks or timeouts')
        result['context_timing'] = details
    return result


def collect(directory, *, require_network=False):
    meta = read(directory / 'meta.json')
    lines = (directory / 'measurements.jsonl').read_text(encoding='utf-8-sig').splitlines()
    order = [(build, method) for method in meta['methods'] for build in ('before', 'after')]
    expected = [(i, b, m) for i in range(1, meta['rounds'] + 1)
                for b, m in (order if i % 2 else reversed(order))]
    rows = [json.loads(line) for line in lines]
    if expected != [(r['round'], r['build'], r['method']) for r in rows]:
        raise ValueError(f'{directory.name}: missing runs or unexpected execution order')
    runs = {}
    for row in rows:
        key = (row['round'], row['build'], row['method'])
        filename = f"{row['build']}-{row['method']}-{row['round']}.json"
        runs[key] = verify_run(row, read(directory / filename), meta, require_network=require_network)
    for (i, build, method), row in runs.items():
        if build == 'after':
            baseline = runs[i, 'before', method]['ranks']
            row['first_changes'] = paired_changes(baseline, row['ranks'], '1')
            row['three_changes'] = paired_changes(baseline, row['ranks'], '123')
    return {'name': directory.name, 'inputs': meta, 'runs': list(runs.values())}


def combine_histories(groups):
    """Only the four frozen replicas can be pooled. A different future alone
    also changes the fixture digest, e.g. daily and transfer share a history.
    """
    histories, expected = set(), set()
    for seed in REPLICATION_SEEDS:
        history, future = confirmation(seed)
        histories.add(tuple(history))
        expected.add(hashlib.sha256(fixture_bytes(history + future)).hexdigest())
    metadata = [dict(group['inputs']) for group in groups]
    fixtures = {meta.pop('fixture_sha256').lower() for meta in metadata}
    if (len(groups) != len(REPLICATION_SEEDS) or len(histories) != len(groups)
            or fixtures != expected or metadata[0]['sparse_only']
            or any(meta != metadata[0] for meta in metadata[1:])):
        raise ValueError('Expected four frozen replicas with identical replay settings and binaries')

    def pool(method, build):
        rows = [r for group in groups for r in group['runs']
                if r['build'] == build and r['method'] == method]
        ranks = [''.join(r['ranks'] for r in rows if r['round'] == i)
                 for i in range(1, metadata[0]['rounds'] + 1)]

        def median(field):
            values = [r[field] for r in rows]
            return None if None in values else statistics.median(values)

        fields = ('p50_us', 'p95_us', 'cpu_us', 'peak_bytes', 'submissions', 'joules', 'timeout')
        return dict(requests_per_round=metadata[0]['requests'] * len(groups),
                    hits=[(s.count('1'), sum(c in '123' for c in s)) for s in ranks],
                    shown=[len(s) - s.count('-') for s in ranks],
                    wrong=[s.count('0') for s in ranks],
                    median_per_run={field: median(field) for field in fields})

    return {method: {build: pool(method, build) for build in ('before', 'after')}
            for method in metadata[0]['methods']}


def summary(group):
    n = group['inputs']['requests']
    for method in group['inputs']['methods']:
        for build in ('before', 'after'):
            rows = [r for r in group['runs'] if r['method'] == method and r['build'] == build]

            def median(field, scale=1):
                if any(r[field] is None for r in rows):
                    return None
                return round(statistics.median(r[field] for r in rows) * scale, 4)

            print(group['name'], method, build, 'first/three',
                  [(round(n * r['top1']), round(n * r['top3'])) for r in rows],
                  'shown/wrong/timeout', median('coverage', n),
                  median('false_positive', n), median('timeout', n),
                  'p50/p95-ms', median('p50_us', .001), median('p95_us', .001),
                  'networks', sum(r['network'] is not None for r in rows),
                  'calls', median('submissions'), 'CPU-s', median('cpu_us', 1e-6),
                  'replay-s', median('replay_us', 1e-6), 'peak-MiB', median('peak_bytes', 1 / 2**20),
                  'package-J', median('joules'), 'first', rows[0].get('first_changes', ''))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directories', nargs='+', type=Path)
    parser.add_argument('--output', type=Path)
    parser.add_argument('--combine-histories', action='store_true',
                        help='sum hits over the four frozen replica histories, keeping rounds separate')
    parser.add_argument('--require-network', action='store_true',
                        help='reject a full-history comparison if an enabled personal classifier was missing')
    args = parser.parse_args()
    groups = [collect(path, require_network=args.require_network) for path in args.directories]
    if args.combine_histories:
        print(json.dumps(combine_histories(groups), indent=2))
    else:
        for group in groups:
            summary(group)
    if args.output:
        # One line per process, preserving alternating order and paired ranks.
        def compact(value):
            return json.dumps(value, ensure_ascii=False, separators=(',', ':'))
        blocks = []
        for group in groups:
            runs = ',\n'.join('    ' + compact(r) for r in group['runs'])
            blocks.append('  {"name": ' + compact(group['name']) + ', "inputs": '
                          + compact(group['inputs']) + ', "runs": [\n' + runs + '\n  ]}')
        args.output.write_text('[\n' + ',\n'.join(blocks) + '\n]\n', encoding='utf-8', newline='\n')


if __name__ == '__main__':
    main()
