#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Checks tools/measure.py without a virtual machine: tools/boot.sh and git only pretend.

    tests/measure_test.py [another measure.py]

The pretended boot.sh notes how it was called, and prints what is planned for that boot.
"""
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile

TOOLS = pathlib.Path(__file__).resolve().parent.parent / "tools"
MEASURE = TOOLS / "measure.py"
RUN = "measure-pairs"
# A file plan/<accel>-<n> is for the nth boot of that kind, from 0. The last line of a plan is the exit status.
BOOT = r"""#!/bin/sh
root=$(cd "$(dirname "$0")/.." && pwd)
[ "$BUILD" != only ] || { echo built >>"$root/calls"; exit 0; }
n=$(grep -c "^$1" "$root/calls")
echo "$1 $2 $3 limit=${BOOT_LIMIT:-none} real=${BOOT_REAL_CPUS:-none}" >>"$root/calls"
plan=$root/plan/$1-$n
[ -e "$plan" ] || plan=$root/plan/good
grep -v '^exit' "$plan"
exit "$(sed -n 's/^exit //p' "$plan")"
"""
GIT = """#!/bin/sh
[ "$3" = status ] || echo abc1234
"""
GOOD = [
    "MEASURE kind=measure-pairs cpus=8 turn_us=1000",
    *(f"ROW GIVES_UP way={way} cpus=8 | round={number} ns={ns + number}" for number in (1, 2)
      for way, ns in (("one_queue", 100), ("one_queue_again", 101), ("taking", 80))),
    "MEASURE_END rows=6 failed=0",
    "RATES_AT_THE_END off=1 ok",
    "KERNEL_END good=true",
    "exit 0",
]
WRONG_RATE = [*GOOD[:-3], "RATES_AT_THE_END off=9 NOT_EXPECTED", "KERNEL_END good=false", "exit 1"]
WITHOUT_KVM = f"tcg 8 {RUN} limit=none real=none"
WITH_KVM = f"kvm 8 {RUN} limit=60 real=none"


def bad(*lines, ends=True):
    return [*GOOD[:-2], *lines, *["KERNEL_END good=false"] * ends, "exit 1"]


def logs_of(*names):
    return {f"{RUN}-{name}.log" for name in ("without-kvm", *names)}


def measure(*calls, plans=(), old=(), most_steal=1000):
    """Calls it with each of these arguments, one after the other. Returns the last exit status, all that was printed,
    how boot.sh was called, and the logs that are there then."""
    with tempfile.TemporaryDirectory() as folder:
        root = pathlib.Path(folder)
        for name in ("tools", "plan", "bin", "uefi-elf-loader/build", "build/measure"):
            (root / name).mkdir(parents=True)
        text = pathlib.Path(MEASURE).read_text()
        # A pretended boot takes some ms, so a single step of 10 ms that is stolen from it would be too much.
        assert text.count("MOST_STEAL = 5.0") == 1
        text = text.replace("MOST_STEAL = 5.0", f"MOST_STEAL = {most_steal}")
        shutil.copy(TOOLS / "join.py", root / "tools")
        for name, program in (("tools/measure.py", text), ("tools/boot.sh", BOOT), ("bin/git", GIT)):
            (root / name).write_text(program)
        for name in ("tools/measure.py", "tools/join.py", "tools/boot.sh", "bin/git"):
            (root / name).chmod(0o755)
        (root / "uefi-elf-loader/build/kernel.elf").write_text("a kernel")
        (root / "calls").touch()
        for name, lines in {"good": GOOD, **dict(plans)}.items():
            (root / "plan" / name).write_text("\n".join(lines) + "\n")
        for name in old:
            (root / "build/measure" / name).write_text("old\n")
        environment = dict(os.environ, PAUSE="0", BOOT_LOCK=str(root / "lock"), PATH=f"{root}/bin:{os.environ['PATH']}")
        results = [subprocess.run([sys.executable, root / "tools/measure.py", *arguments], env=environment, text=True,
                                  stdout=subprocess.PIPE, stderr=subprocess.STDOUT) for arguments in calls]
        logs = {path.name: path.read_text() for path in (root / "build/measure").iterdir()}
        return (results[-1].returncode, "".join(result.stdout for result in results),
                (root / "calls").read_text().splitlines(), logs)


def main():
    results = []

    def check(name, is_good, *found):
        results.append(is_good)
        print("good " if is_good else "WRONG", name)
        if not is_good:
            print(*found, sep="\n")

    found = status, text, calls, logs = measure(
        (RUN, "--boots", "2"), old=(f"{RUN}-01-left-out-1.log", f"{RUN}-09.log", "measure-shares-01.log"))
    check("first without KVM, the limit only with it, and only old logs of the same run are removed",
          status == 0 and calls == ["built", WITHOUT_KVM, WITH_KVM, WITH_KVM]
          and set(logs) == logs_of("01", "02") | {"measure-shares-01.log"} and "too few boots, 2 of 10" in text
          and "COMMIT abc1234 kernel=" in logs[f"{RUN}-01.log"], *found)

    found = status, text, calls, logs = measure((RUN, "--boots", "2"), (RUN, "--boots", "2", "--series", "2"))
    check("two series are joined",
          status == 0 and set(logs) == logs_of("01", "02", "03", "04") and "SERIES 2" in logs[f"{RUN}-03.log"]
          and "4 boots of" in text, *found)

    found = status, text, calls, logs = measure(
        (RUN, "--boots", "4", "--from", "3"), old=[f"{RUN}-{name}.log" for name in ("01", "02", "03", "05")])
    check("the boots before the one it begins with stay",
          calls == ["built", WITHOUT_KVM, WITH_KVM, WITH_KVM] and set(logs) == logs_of("01", "02", "03", "04")
          and [logs[f"{RUN}-0{number}.log"] == "old\n" for number in (1, 2, 3, 4)] == [True, True, False, False], *found)

    for begin in ("0", "3"):
        found = status, text, calls, logs = measure((RUN, "--boots", "2", "--from", begin), old=[f"{RUN}-01.log"])
        check(f"--from {begin} of 2 is refused", status == 2 and not calls and len(logs) == 1, *found)

    found = status, text, calls, logs = measure((RUN,), plans={"tcg-0": bad("FAILED x")})
    check("not good without KVM, so nothing with it",
          status == 1 and calls == ["built", WITHOUT_KVM] and "nothing is started with KVM" in text, *found)

    found = status, text, calls, logs = measure(
        (RUN, "--boots", "1"), plans={"kvm-0": bad("NOT_QUIET round=1"), "kvm-1": WRONG_RATE})
    check("not quiet, then a wrong rate: made again",
          status == 0 and calls.count(WITH_KVM) == 3 and "LEFT_OUT 2" in logs[f"{RUN}-01.log"]
          and set(logs) == logs_of("01", "01-left-out-1", "01-left-out-2") and "made again: 2" in text, *found)

    for name, plan, says in (
        ("a line FAILED beside it", bad("NOT_QUIET round=1", "FAILED x"), None),
        ("something else is not as expected", bad("CLOCKS cpu=1 NOT_EXPECTED"), None),
        ("no end", bad("NOT_QUIET round=1", ends=False), "NOT_GOOD the kernel did not get to its end"),
        ("bad without a reason", bad(), "NOT_GOOD no line of the kernel says why"),
    ):
        found = status, text, calls, logs = measure((RUN, "--boots", "3"), plans={"kvm-1": plan})
        log = logs.get(f"{RUN}-02-stopped.log", "")
        check(f"{name}: the series ends",
              status == 1 and calls.count(WITH_KVM) == 2 and log and "the series ends here" in text
              and (says in log if says else "NOT_GOOD" not in log), *found)

    found = status, text, calls, logs = measure((RUN, "--boots", "1"), most_steal=-1)
    check("too much stolen each time: 4 boots, then the end",
          status == 1 and calls.count(WITH_KVM) == 4 and "not used 4 times" in text and f"{RUN}-01.log" not in logs, *found)

    found = status, text, calls, logs = measure((RUN, "--boots", "1", "--real", "4"))
    check("4 real CPUs, only with KVM",
          status == 0 and calls == ["built", WITHOUT_KVM, f"kvm 8 {RUN} limit=60 real=4"]
          and f"{RUN}-real-4-01.log" in logs and "Server: real 4" in text, *found)

    found = status, text, calls, logs = measure(("stacks",))
    check("a run that takes no times is refused", status == 2 and not calls, *found)

    print(f"{sum(map(bool, results))} of {len(results)} good")
    return not all(results)


if __name__ == "__main__":
    if len(sys.argv) > 1:
        MEASURE = sys.argv[1]
    sys.exit(main())
