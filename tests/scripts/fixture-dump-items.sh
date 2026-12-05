#!/usr/bin/env bash
#
# fixture-dump-items.sh — the fixture builder reads a leaf's item from a tree
# dump, never the node pointer that carries the same key (#811).
#
# `btrfs inspect-internal dump-tree` prints a node's pointer to each child with
# that child's first key. When the item under test is its leaf's first, the
# pointer comes ahead of it, and a reader that takes the first line with the
# key then reads the fields of whichever leaf is printed next.
#
# Each reader here is run as the recipe holds it, over a small dump whose leaf
# begins with the item under test, so this needs no guest and no image. Each is
# also run over a dump holding only the pointer, where it must find nothing.
#
#   bash tests/scripts/fixture-dump-items.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

PYTHONDONTWRITEBYTECODE=1 python3 - "$REPO/test-disks/guest-build-images.sh" <<'PY'
import re, subprocess, sys

recipe = open(sys.argv[1]).read()
fails = 0


def expect(what, got, want):
    global fails
    if got == want:
        print('ok', what)
    else:
        fails += 1
        print('not ok %s: got %r, want %r' % (what, got, want), file=sys.stderr)


def only(what, pattern):
    """The one place the recipe holds `pattern`. A reader that is gone fails."""
    found = re.findall(pattern, recipe, re.S)
    if len(found) != 1:
        sys.exit('FAIL  the recipe holds %s %d times, expected once' % (what, len(found)))
    return found[0]


def run(argv, dump):
    done = subprocess.run(argv, input=dump, capture_output=True, text=True)
    if done.stderr:
        sys.exit('FAIL  %s: %s' % (argv[0], done.stderr))
    return done.stdout.strip()


def item(n, key, body):
    return '\titem %d key (%s) itemoff 3942 itemsize 53\n' % (n, key) + body


def data(byte, compression):
    return ('\t\tgeneration 7 type 1 (regular)\n'
            '\t\textent data disk byte %d nr 4096\n'
            '\t\textent data offset 0 nr 4096 ram 4096\n'
            '\t\textent compression %d\n' % (byte, compression))


# A node whose second pointer carries `key`, then its two leaves: the first
# holds another file's extent, the second begins with the item under test.
def split_tree(key, other, under_test):
    pointers = ('node 30408704 level 1 items 2 free space 119 generation 7 owner 5\n'
                '\tkey (256 INODE_ITEM 0) block 30425088 gen 7\n'
                '\tkey (%s) block 30441472 gen 7\n' % key)
    return pointers, (pointers
                      + 'leaf 30425088 items 1 free space 3000 generation 7 owner 5\n' + other
                      + 'leaf 30441472 items 1 free space 3000 generation 7 owner 5\n' + under_test)


# btrfs-verity: the address of tamper.bin's first data extent.
awk = only("the verity recipe's extent reader",
           r"""awk -v k="\(\$ino EXTENT_DATA 0\)" '([^']*)'""")
key = '259 EXTENT_DATA 0'
pointers, dump = split_tree(key, item(0, '258 EXTENT_DATA 0', data(13631488, 0)),
                            item(0, key, data(14680064, 0)))
argv = ['awk', '-v', 'k=(%s)' % key, awk]
expect("verity: the extent is the one of the item, not of the leaf after the pointer",
       run(argv, dump), '14680064')
expect('verity: a pointer alone names no extent', run(argv, pointers + item(
    0, '258 EXTENT_DATA 0', data(13631488, 0))), '')
expect("verity: an item with no disk extent does not take the next item's",
       run(argv, item(0, key, '\t\tinline extent data size 5 ram_bytes 5 compression 0\n')
           + item(1, '260 EXTENT_DATA 0', data(13631488, 0))), '')

# dirty log compressedcut: the compression of the logged sector at 32768.
# The recipe streams the dump from a file one item at a time, so the reader is
# run with the recipe's own record splitter and search, over a file.
search = only("the compressedcut recipe's item reader",
              r'(?m)^    logged = (search\(.*?, dump\))\n')
helpers = only("the dirty log recipe's streaming search",
               r'(?m)^(ITEM_LIMIT = .*?^def search\(pattern, path\):\n    return [^\n]*\n)')


def logged(dump):
    import os, tempfile
    with tempfile.NamedTemporaryFile('w', suffix='.dump', delete=False) as f:
        f.write(dump)
    try:
        scope = {'re': re}
        exec(helpers, scope)
        scope['dump'] = f.name
        found = eval(search, scope)
        return found and found.group(1)
    finally:
        os.unlink(f.name)


key = '257 EXTENT_DATA 32768'
pointers, dump = split_tree(key, item(0, '257 EXTENT_DATA 0', data(13631488, 2)),
                            item(0, key, data(14680064, 0)))
expect('compressedcut: the compression is the one of the item', logged(dump), '0')
expect('compressedcut: a pointer alone shows no logged sector', logged(
    pointers + item(0, '257 EXTENT_DATA 0', data(13631488, 0))), None)
expect("compressedcut: an item without the field does not take the next item's",
       logged(item(0, key, '\t\tinline extent data size 5 ram_bytes 5\n')
              + item(1, '257 EXTENT_DATA 65536', data(13631488, 0))), None)

# btrfs-squota: how many keyed owner references the extent tree holds.
grep = only("the squota recipe's owner reference count",
            r"""dump-tree -t extent "\$img" \| grep (-\w+ '[^']*EXTENT_OWNER_REF[^']*')""")
flags, pattern = grep.split(' ', 1)
key = '13631488 EXTENT_OWNER_REF 5'
_, dump = split_tree(key, item(0, '13631488 EXTENT_ITEM 4096', '\t\trefs 1 gen 7 flags DATA\n'),
                     item(0, key, ''))
expect('squota: one owner reference at the start of a leaf counts once',
       run(['grep', flags, pattern.strip("'")], dump), '1')

if fails:
    print('FAIL  %d fixture-dump-items violation(s)' % fails, file=sys.stderr)
    sys.exit(1)
print('PASS  the fixture builder takes leaf items from a dump, never node pointers')
PY
