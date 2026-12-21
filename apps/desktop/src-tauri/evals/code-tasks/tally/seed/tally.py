#!/usr/bin/env python3
"""Count lines, words and characters in files."""
import sys


def count(text):
    return len(text.splitlines()), len(text.split()), len(text)


def main(argv):
    if not argv:
        print("usage: tally.py FILE...", file=sys.stderr)
        return 2
    for path in argv:
        with open(path, encoding="utf-8") as f:
            lines, words, chars = count(f.read())
        print(f"{lines:>6} {words:>6} {chars:>7} {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
