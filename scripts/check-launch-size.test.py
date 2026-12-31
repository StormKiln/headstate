#!/usr/bin/env python3
"""Proof that the launch budget can fail, and that it counts the right files
(#2143).

Run: python3 scripts/check-launch-size.test.py
"""

import contextlib
import importlib.util
import io
import pathlib
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("budget", HERE / "check-launch-size.py")
budget = importlib.util.module_from_spec(spec)
spec.loader.exec_module(budget)

# What Vite writes: the entry, the chunks it imports statically, and a
# stylesheet, which is not JavaScript.
INDEX = """<!doctype html><html><head>
<script>/* the inline splash */</script>
<script type="module" crossorigin src="/assets/index-a1.js"></script>
<link rel="modulepreload" crossorigin href="/assets/shared-b2.js">
<link rel="stylesheet" crossorigin href="/assets/index-c3.css">
</head><body></body></html>"""

cases = 0


def run(files: dict[str, int], index: str | None = INDEX) -> tuple[int, str]:
    global cases
    cases += 1
    with tempfile.TemporaryDirectory() as tmp:
        dist = pathlib.Path(tmp)
        (dist / "assets").mkdir()
        if index is not None:
            (dist / "index.html").write_text(index)
        for name, size in files.items():
            (dist / "assets" / name).write_bytes(b"x" * size)
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            code = budget.main(["check-launch-size.py", str(dist)])
        return code, out.getvalue()


B = budget.BUDGET

code, out = run({"index-a1.js": B - 10, "shared-b2.js": 10, "index-c3.css": 10_000_000, "lazy-d4.js": 10_000_000})
assert code == 0, f"exactly on budget passes; CSS and lazy chunks are not counted: {out}"
assert f"{B:,} bytes in 2 scripts" in out, out

code, out = run({"index-a1.js": B - 10, "shared-b2.js": 11})
assert code == 1 and "1 over its budget" in out and "/assets/shared-b2.js" in out, out

# Moving code to a chunk the entry still imports statically saves nothing.
code, _ = run({"index-a1.js": 10, "shared-b2.js": B})
assert code == 1

# Unmeasured is not small.
code, out = run({"index-a1.js": 10})
assert code == 2 and "could not measure" in out, out
code, out = run({}, index=None)
assert code == 2 and "yarn build" in out, out
code, out = run({}, index="<html></html>")
assert code == 2 and "loads no script" in out, out

# The budget has to be tight enough to notice what made it necessary.
assert 1_658_711 < B < 1_658_711 + 160_000, "the budget would let the HTML parser back in"

print(f"check-launch-size: {cases} cases passed")
