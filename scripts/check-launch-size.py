#!/usr/bin/env python3
"""The JavaScript the app loads at launch stays inside a budget (#2143).

What went wrong: `HelpButton`, on most pages, imported `Markdown`
statically, so the launch bundle carried a 170 KB HTML parser for help text
nobody had opened. Nobody saw it arrive. The only guard was a test on the
import shape of the chart routes, and the comments around it still quoted a
945,919 byte launch chunk when the real figure was 1,827,124.

What is counted: every script `dist/index.html` loads before the app
renders -- the entry and its `modulepreload` links, which are the chunks the
entry imports statically. Uncompressed bytes, because the app reads them
from disk: nothing is downloaded, and parsing is the cost.

The budget is headroom over a measured 1,658,711 bytes, and smaller than
what the two known regressions add: the HTML parser (170 KB) and the
charting library (360 KB, #838). If this fails, find what became a static
import before raising it. A real feature can raise it: say what in the
commit.

Needs a build: `make check-launch-size`, or `yarn build` and then
python3 scripts/check-launch-size.py [dist]
"""

import pathlib
import sys
from html.parser import HTMLParser

BUDGET = 1_740_000


class _Scripts(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.paths: list[str] = []

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == "script" and a.get("src"):
            self.paths.append(a["src"])
        elif tag == "link" and a.get("rel") == "modulepreload" and a.get("href"):
            self.paths.append(a["href"])


def launch_scripts(html: str) -> list[str]:
    """The script paths `index.html` loads at launch, each once."""
    parser = _Scripts()
    parser.feed(html)
    return list(dict.fromkeys(parser.paths))


def measure(dist: pathlib.Path) -> dict[str, int]:
    """Bytes per launch script. Raises rather than count a missing file as
    nothing: a size that could not be read is not a small size."""
    index = dist / "index.html"
    if not index.is_file():
        raise FileNotFoundError(f"{index} not found -- run `yarn build` first")
    paths = launch_scripts(index.read_text(encoding="utf-8"))
    if not paths:
        raise ValueError(f"{index} loads no script, so there is nothing to measure")
    return {p: (dist / p.lstrip("/")).stat().st_size for p in paths}


def main(argv: list[str]) -> int:
    dist = pathlib.Path(argv[1] if len(argv) > 1 else "dist")
    try:
        sizes = measure(dist)
    except (OSError, ValueError) as e:
        print(f"ERROR: could not measure the launch JavaScript: {e}", file=sys.stderr)
        return 2
    total = sum(sizes.values())
    if total <= BUDGET:
        print(f"launch size: {total:,} bytes in {len(sizes)} scripts, budget {BUDGET:,}")
        return 0
    print(f"ERROR: launch JavaScript is {total:,} bytes, {total - BUDGET:,} over its budget of {BUDGET:,} (#2143)", file=sys.stderr)
    for path, size in sorted(sizes.items(), key=lambda kv: -kv[1]):
        print(f"  {size:>10,}  {path}", file=sys.stderr)
    print(
        "  Something large is probably imported statically that could load when it is\n"
        "  first used. See scripts/check-launch-size.py before raising the budget.",
        file=sys.stderr,
    )
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
