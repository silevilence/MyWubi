"""Build fixed, disjoint future windows after the ranking policy is frozen.

All UD Chinese GSDSimp material stays in the external test window. Reuse
the verified local source file. No personal profile or model is read.
"""
import argparse
import hashlib
import json
from pathlib import Path
from urllib.request import urlopen

from prepare_generation_evaluation import BASE, ROOT, eligible_sentences


DATA = ROOT / 'evaluation'
SOURCE = 'zh_gsdsimp-ud-test.conllu'
CUES = ('她提醒我，', '记事本上写着，', '我想起来了，', '他说，', '我们说好，')
REPLICATION_SEEDS = range(20261225, 20261229)


def shuffled(rows, epoch):
    # A fixed permutation within each epoch, independent of Python's RNG.
    indices = sorted(range(len(rows)), key=lambda i: hashlib.sha256(f'pf2/{epoch}/{i}'.encode()).digest())
    return [rows[i] for i in indices]


def personal():
    lines = (DATA / 'adaptive-patterns.tsv').read_text(encoding='utf-8').splitlines()
    patterns = [line.split('\t') for line in lines if not line.startswith('#')]
    if len(patterns) != 80 or len(set(p[1] for p in patterns)) != 80:
        raise ValueError('Expected 80 different history contexts')
    training, future = [], []
    for epoch in range(16):
        batch = []
        for i, (_, prefix, main, other, _, _) in enumerate(patterns):
            # Stable, occasional alternatives, roughly tied, then switches
            # in both directions. Always use the same chronological cutoff.
            kind = i % 8
            alternate = ((kind in (3, 4) and epoch in (3, 10, 14))
                         or (kind == 5 and epoch % 2 == 0)
                         or (kind == 6 and epoch >= 11)
                         or (kind == 7 and epoch < 11))
            batch.append((prefix, other if alternate else main))
        training.extend(shuffled(batch, epoch))
    latest = dict(training)
    for i, (_, prefix, main, other, new_prefix, new_word) in enumerate(patterns):
        last = latest[prefix]
        different = other if last == main else main
        future.extend([
            (prefix, last),
            (prefix, different if i % 8 >= 4 else last),
            (CUES[i % len(CUES)] + prefix, last),
            (new_prefix, last if new_word == '=' else new_word),
        ])
    words = {word for _, word in training}
    repeated = sum(latest.get(p) == w for p, w in future)
    unseen = {p for p, _ in future if p not in latest}
    if (repeated, len(unseen), sum(w not in words for _, w in future)) != (120, 160, 40):
        raise ValueError('Unexpected repeated, new-context or unknown-word count')
    return training, shuffled(future, 'future')


def confirmation(seed=20261224):
    name = 'replication' if seed in REPLICATION_SEEDS else 'confirmation'
    lines = (DATA / f'adaptive-{name}.tsv').read_text(encoding='utf-8').splitlines()
    patterns = [line.split('\t') for line in lines if not line.startswith('#')]
    if len(patterns) != 64 or len(set(p[1] for p in patterns)) != 64:
        raise ValueError('Expected 64 new confirmation contexts')

    def draw(i, epoch):
        key = f'{seed}/{i}/{epoch}'.encode()
        return int.from_bytes(hashlib.sha256(key).digest(), 'big')

    def choose(i, epoch):
        switch = 12 + draw(i, 'switch') % 7
        probability = (95, 75, 50, 90 if epoch < switch else 10)[i % 4]
        return patterns[i][2 if draw(i, epoch) % 100 < probability else 3]

    training, future = [], []
    for epoch in range(20):
        batch = [(p[1], choose(i, epoch)) for i, p in enumerate(patterns)]
        training.extend(shuffled(batch, epoch))
    for i, (_, prefix, _, _, paraphrase, novel, target) in enumerate(patterns):
        future.extend([
            (prefix, choose(i, 20)),
            (prefix, choose(i, 21)),
            (CUES[i % len(CUES)] + prefix, choose(i, 22)),
            (paraphrase, choose(i, 23)),
            (novel, target),
        ])
    if len({p for p, _ in future}) != 256:
        raise ValueError('Unexpected duplicate confirmation context')
    return training, shuffled(future, 'confirmation')


def external(used, fetch):
    frozen = [json.loads((DATA / f'generation-{suffix}.json').read_text(encoding='utf-8'))
              for suffix in ('holdout', 'acceptance')]
    previous = {r['source']['sentence_sha256'] for plan in frozen for r in plan['samples']
                if 'sentence_sha256' in r['source']}
    if len(previous) != 56:
        raise ValueError('Check previous evaluation cutoffs before selecting sentences')
    used.update(r['prefix'] for plan in frozen for r in plan['samples'])
    cache = ROOT.parent / 'target' / 'generation-corpus' / SOURCE
    if not cache.exists() and fetch:
        with urlopen(BASE + SOURCE, timeout=40) as response:
            contents = response.read()
        if hashlib.sha256(contents).hexdigest() != frozen[0]['source_hashes'][SOURCE]:
            raise ValueError('Unexpected corpus revision')
        cache.parent.mkdir(exist_ok=True, parents=True)
        cache.write_bytes(contents)
    if not cache.is_file():
        raise FileNotFoundError(f'Missing {cache}. Pass --fetch once to fill the cache.')
    contents = cache.read_bytes()
    digest = hashlib.sha256(contents).hexdigest()
    if digest != frozen[0]['source_hashes'][SOURCE]:
        raise ValueError('Cached UD source hash differs from the recorded revision')
    records, _ = eligible_sentences(contents.decode('utf-8'))
    if previous - records.keys():
        raise ValueError('Earlier sentence identifiers do not match the source')
    selected, ids = [], []
    remainders = 0
    for key in sorted(records.keys() - previous):
        sid, _, choices = records[key]
        prefix, word = choices[0]
        remainder = len(selected) % 3 == 0 and len(word) > 1
        if remainder:
            prefix, word = prefix + word[0], word[1:]
        if prefix in used:
            continue
        used.add(prefix)
        selected.append((prefix, word))
        remainders += int(remainder)
        ids.append(sid)
        if len(selected) == 320:
            break
    if len(selected) != 320:
        raise ValueError('Insufficient new independent sentences')
    return selected, dict(source=BASE + SOURCE, sha256=digest, excluded_previous=len(previous),
                          attribution=frozen[0]['attribution'], word_remainders=remainders,
                          next_words=len(selected) - remainders, sentence_ids=ids)


def fixture_bytes(rows):
    if any(not p or not w or '\t' in p + w or '\n' in p + w for p, w in rows):
        raise ValueError('Invalid TSV row')
    return ''.join(f'{prefix}\t{target}\n' for prefix, target in rows).encode('utf-8')


def write_fixture(path, rows):
    contents = fixture_bytes(rows)
    if path.exists() and path.read_bytes() != contents:
        raise ValueError(f'Choose another directory. Existing fixture changed: {path}')
    path.write_bytes(contents)
    return hashlib.sha256(contents).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, default=ROOT.parent / 'target' / 'adaptive-replay')
    parser.add_argument('--fetch', action='store_true', help='download only if missing')
    args = parser.parse_args()
    train, daily = personal()
    used = {p for p, _ in train + daily}
    transfer, info = external(used, args.fetch)
    history, fresh = confirmation()
    if any(p in used for p, _ in history + fresh):
        raise ValueError('Confirmation context overlaps an earlier fixture')
    used.update(p for p, _ in history + fresh)
    fixtures = [('daily', train, daily), ('transfer', train, transfer), ('fresh', history, fresh)]
    for i, seed in enumerate(REPLICATION_SEEDS, 1):
        prior, rows = confirmation(seed)
        if any(p in used for p, _ in prior + rows):
            raise ValueError('Replication context overlaps an earlier fixture')
        fixtures.append((f'replica-{i}', prior, rows))
    args.out.mkdir(parents=True, exist_ok=True)
    summary = dict(history=len(train), daily=len(daily), transfer=len(transfer), external=info)
    summary['fresh'] = len(fresh)
    summary['replication_seeds'] = list(REPLICATION_SEEDS)
    for name, prior, rows in fixtures:
        digest = write_fixture(args.out / f'{name}.tsv', prior + rows)
        summary[f'{name}_sha256'] = digest
        print(f'{name} {len(prior)} + {len(rows)}   {digest}')
    (args.out / 'manifest.json').write_text(json.dumps(summary, ensure_ascii=False, indent=2) + '\n',
                                           encoding='utf-8', newline='\n')


if __name__ == '__main__':
    main()
