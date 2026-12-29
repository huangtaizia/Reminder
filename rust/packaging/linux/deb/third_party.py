#!/usr/bin/env python3
"""Writes the third-party notices of the release binary to stdout: every
crate linked into it (normal dependencies that are not proc macros, resolved
for this platform) with its version, licence expression and source, followed
by the texts of the licence files shipped in those crates. A text that
several crates ship is printed once. Needs cargo and python3."""
import glob
import hashlib
import json
import os
import re
import subprocess
import sys

# rust/packaging/linux/deb/third_party.py -> rust/
rust = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
PREFIXES = ('LICEN', 'COPYING', 'UNLICEN', 'NOTICE', 'COPYRIGHT')


def cargo(*args):
    return subprocess.run(['cargo', *args], cwd=rust, check=True,
                          stdout=subprocess.PIPE, text=True).stdout


def main():
    meta = json.loads(cargo('metadata', '--format-version', '1'))
    root_id = meta['resolve']['root']
    # "name vX.Y.Z" with an optional marker such as " (*)" after it
    linked = set()
    for line in cargo('tree', '--edges', 'normal,no-proc-macro', '--prefix', 'none',
                      '--format', '{p}').splitlines():
        if line.endswith('(proc-macro)'):
            continue
        match = re.match(r'^(\S+) v(\S+)', line)
        if match:
            linked.add('%s %s' % match.groups())
    texts = {}  # sha256 of the text -> (number, text)
    entries = []
    for pkg in sorted(meta['packages'], key=lambda p: (p['name'], p['version'])):
        if pkg['id'] == root_id or '%s %s' % (pkg['name'], pkg['version']) not in linked:
            continue
        directory = os.path.dirname(pkg['manifest_path'])
        files = [os.path.join(directory, pkg['license_file'])] if pkg.get('license_file') else []
        for path in sorted(glob.glob(os.path.join(directory, '*'))):
            name = os.path.basename(path)
            if os.path.isfile(path) and name.upper().startswith(PREFIXES) and path not in files:
                files.append(path)
        refs = []
        for path in files:
            with open(path, encoding='utf-8', errors='replace') as handle:
                text = handle.read().strip()
            if not text:
                continue
            digest = hashlib.sha256(text.encode()).hexdigest()
            if digest not in texts:
                texts[digest] = (len(texts) + 1, text)
            refs.append((os.path.basename(path), texts[digest][0]))
        entries.append((pkg, refs))

    out = sys.stdout
    out.write('Third-party notices for Reminder\n')
    out.write('===============================\n\n')
    out.write('The binary is built from the crates listed below. Each entry gives the\n'
              'crate name and version, the licence expression from its Cargo manifest\n'
              'and where it comes from, then the licence files the crate ships, each\n'
              'followed by the number of its text in the second part ([L1], [L2], ...).\n'
              'Identical texts are printed once.\n')
    # A crate without licence files still gets the text of the licences its
    # licence expression names, from a crate that ships it.
    canon = {}
    for key, probe in (('Apache-2.0', 'Apache License'), ('MIT', 'Permission is hereby granted, free of charge')):
        for number, text in sorted(texts.values()):
            if probe in text[:300]:
                canon[key] = number
                break

    out.write('\nPart 1: crates\n--------------\n')
    without = 0
    for pkg, refs in entries:
        out.write('\n%s %s\n' % (pkg['name'], pkg['version']))
        licence = pkg.get('license') or '(none stated in the manifest)'
        out.write('    licence: %s\n' % licence)
        source = pkg.get('repository') or pkg.get('homepage')
        if not source:
            source = ('https://crates.io/crates/%s' % pkg['name']) if pkg.get('source') \
                else os.path.relpath(os.path.dirname(pkg['manifest_path']), rust)
        out.write('    source: %s\n' % source)
        if refs:
            out.write('    licence files: %s\n' % ', '.join('%s [L%d]' % (n, i) for n, i in refs))
        else:
            named = [k for k in canon if re.search(r'\b%s\b' % re.escape(k), licence)]
            if named:
                out.write('    licence files: none in the crate; text of %s named in the licence: %s\n'
                          % (', '.join(named), ' '.join('[L%d]' % canon[k] for k in named)))
            else:
                without += 1
                out.write('    licence files: none in the crate\n')
    out.write('\nPart 2: licence texts\n---------------------\n')
    by_number = sorted(texts.values())
    for number, text in by_number:
        owners = sorted('%s %s: %s' % (p['name'], p['version'], n) for p, refs in entries for n, i in refs if i == number)
        out.write('\n[L%d] %s\n' % (number, owners[0]))
        if len(owners) > 1:
            out.write('     also shipped by %d other crate(s)\n' % (len(owners) - 1))
        out.write('\n' + text + '\n')
    out.write('\n%d crates, %d of them without a licence file or a licence text, %d distinct licence texts.\n'
              % (len(entries), without, len(texts)))
    return 0


if __name__ == '__main__':
    sys.exit(main())
