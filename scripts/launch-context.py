#!/usr/bin/env python3
"""Bind a controlled launch series to frozen sources, tools and lab settings."""
import argparse
import hashlib
import json
import platform
from pathlib import Path


def digest(path):
    sha = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            sha.update(chunk)
    return sha.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    parser.add_argument('tools', type=Path, help='directory with compare-launch and smoke-linux')
    for arm in ('baseline', 'candidate'):
        parser.add_argument(arm + '_source', type=Path, help=arm + ' source manifest')
        parser.add_argument(arm + '_binary', type=Path)
    settings = ('host', 'session', 'filesystem', 'package', 'features', 'cache', 'thermal_policy')
    for key in settings:
        parser.add_argument('--' + key.replace('_', '-'), required=True)
    args = parser.parse_args()
    record = {k: getattr(args, k).strip() for k in settings}
    if not all(record.values()):
        parser.error('supply every condition, using a pseudonymous host label')
    record.update(kernel=platform.release(), architecture=platform.machine(),
                  smoke_sha256=digest(args.tools / 'smoke-linux'),
                  harness_sha256=digest(args.tools / 'compare-launch'))
    for key in ('baseline_source', 'candidate_source', 'baseline_binary', 'candidate_binary'):
        path = getattr(args, key)
        if not path.stat().st_size:
            parser.error('empty input for ' + key)
        record[key] = digest(path)
    with args.output.open('x', encoding='utf-8') as target:
        json.dump(record, target, indent=2, sort_keys=True)
        target.write('\n')


if __name__ == '__main__':
    main()
