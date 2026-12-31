#!/usr/bin/env python3
"""Proof that check-focus-css.sh can fail, and on what (#690, #2140).

Runs the real script against a `src/index.css` written to a temporary
directory, then against the repository's own.

Run: python3 scripts/check-focus-css.test.py
"""

import pathlib
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
SCRIPT = HERE / "check-focus-css.sh"

FOCUS = """@layer base {
  :focus-visible {
    outline: 2px solid #58a6ff;
    outline-offset: 2px;
  }
}
"""
MOTION = """@media (prefers-reduced-motion: reduce) {
  *,
  ::before,
  ::after {
    animation-duration: 0.01ms !important;
    animation-iteration-count: 1 !important;
  }
}
"""

failures: list[str] = []
cases = 0


def run(cwd: pathlib.Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(["bash", str(SCRIPT)], cwd=cwd, capture_output=True, text=True)


def expect(name: str, css: str, error: str | None):
    """`error` is text the failure must carry, or None for a pass."""
    global cases
    cases += 1
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        (root / "src").mkdir()
        (root / "src" / "index.css").write_text(css)
        got = run(root)
    if error is None:
        if got.returncode != 0:
            failures.append(f"{name}: failed\n{got.stderr}")
    elif got.returncode != 1 or error not in got.stderr:
        failures.append(f"{name}: exit {got.returncode}, stderr {got.stderr!r}")


NO_MOTION = "no rule that stops animation under reduced motion"

expect("both rules", FOCUS + MOTION, None)
expect("animation: none", FOCUS + "@media (prefers-reduced-motion:reduce){*{animation:none !important}}", None)

expect("no focus rule", MOTION, "no ':focus-visible' rule")
expect("focus rule commented out", f"/* {FOCUS} */" + MOTION, "no ':focus-visible' rule")
expect("focus colour without a width", FOCUS.replace("2px solid ", "").replace("outline-offset: 2px;", "") + MOTION, "no non-zero outline width")

expect("no reduced-motion rule", FOCUS, NO_MOTION)
expect("reduced-motion rule commented out", FOCUS + f"/* {MOTION} */", NO_MOTION)
# The duration alone leaves an infinite animation looping, faster.
expect("still loops", FOCUS + MOTION.replace("    animation-iteration-count: 1 !important;\n", ""), NO_MOTION)
expect("beaten by a utility", FOCUS + MOTION.replace(" !important", ""), NO_MOTION)
expect("only one class", FOCUS + MOTION.replace("*,\n  ::before,\n  ::after", ".animate-pulse"), NO_MOTION)
expect("the opposite preference", FOCUS + MOTION.replace("reduce)", "no-preference)"), NO_MOTION)
expect("outside the media query", FOCUS + "* { animation: none !important }", NO_MOTION)

cases += 1
real = run(HERE.parent)
if real.returncode != 0:
    failures.append(f"the real src/index.css: {real.stderr}")

if failures:
    print(f"{len(failures)} case(s) failed:")
    for f in failures:
        print(f"  - {f}")
    sys.exit(1)
print(f"check-focus-css: {cases} cases passed")
