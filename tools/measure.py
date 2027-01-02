#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Boots one of the runs that take times again and again, and joins the boots.

    tools/measure.py <run> [--boots N] [--series 1|2] [--from N] [--real N]

A run is a feature of kernel/Cargo.toml that begins with measure-. 5 boots are a series if not said otherwise, and the
second series belongs to another hour. --from N begins with the Nth boot of the series and keeps those before it.
--real N lets the 8 CPUs of the machine share N CPUs of this computer.

Runs on the host. Builds, makes the run once without KVM, and then the boots with KVM. Writes
build/measure/<run>-<boot>.log, with -real-<N> behind the run if that is given, and joins all boots of the run that are
there with tools/join.py. Those from before with the same numbers or higher ones are removed first, so the first
series also removes the second one.

Before and after each boot it reads how much time the machine underneath this computer has taken away, in percent of
the time in which the CPUs had something to do. A boot is not used if that was more than MOST_STEAL, if the kernel
found at its end that a clock did not have the rate it had measured, or if the computer was not quiet enough for one
of its rounds. It is kept as <run>-<boot>-left-out-<n>.log and made again, at most REPEATS times. Anything else that
is not good ends the series.

PAUSE seconds between boots, 30 if not set. BOOT_LOCK can name a file that is locked during each boot, if other things
start virtual machines too. This program is then not started with the same file locked: it would wait for itself.
"""
import argparse
import contextlib
import fcntl
import hashlib
import os
import pathlib
import re
import subprocess
import sys
import time

MOST_STEAL = 5.0
REPEATS = 3
LIMIT = "60"
CPUS = "8"

ROOT = pathlib.Path(__file__).resolve().parent.parent
LOGS = ROOT / "build/measure"
KERNEL = ROOT / "uefi-elf-loader/build/kernel.elf"


def times():
    """The time in which the CPUs of this computer had something to do, and how much of it was stolen."""
    with open("/proc/stat") as file:
        fields = [int(field) for field in file.readline().split()[1:9]]
    nothing_to_do = fields[3] + fields[4]
    return sum(fields) - nothing_to_do, fields[7]


def built():
    """The commit, with -dirty if it is not exactly that, and the kernel, as two that are dirty can differ."""
    git = ["git", "-C", ROOT]
    name = subprocess.run([*git, "rev-parse", "--short", "HEAD"], capture_output=True, text=True, check=True)
    changed = subprocess.run([*git, "status", "--porcelain"], capture_output=True, text=True, check=True)
    kernel = hashlib.sha256(KERNEL.read_bytes()).hexdigest()[:8]
    return f"{name.stdout.strip()}{'-dirty' if changed.stdout.strip() else ''} kernel={kernel}"


@contextlib.contextmanager
def locked():
    if not (lock := os.environ.get("BOOT_LOCK")):
        yield
        return
    with open(lock, "a") as file:
        try:
            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            print("waits for BOOT_LOCK, for ever if this was started with it locked", flush=True)
            fcntl.flock(file, fcntl.LOCK_EX)
        yield


def boot(accel, run, environment):
    """Returns the log, whether the kernel was content, and how much time was stolen, in percent."""
    with locked():
        busy_before, stolen_before = times()
        result = subprocess.run([ROOT / "tools/boot.sh", accel, CPUS, run], env=environment, text=True,
                                errors="replace", stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        busy_after, stolen_after = times()
    return result.stdout, result.returncode == 0, 100 * (stolen_after - stolen_before) / max(busy_after - busy_before, 1)


def says_why(text):
    """The lines with which the kernel says that something is wrong."""
    return [line for line in text.splitlines() if "NOT_EXPECTED" in line or line.startswith(("FAILED", "NOT_QUIET"))]


def got_to_its_end(text):
    return any(line.startswith("KERNEL_END") for line in text.splitlines())


def why_again(text, good, steal):
    """Why the boot has to be made again. Nothing if it can be used, None if something else is wrong with it."""
    wrong = says_why(text)
    rates = [line for line in wrong if line.startswith("RATES_AT_THE_END")]
    not_quiet = [line for line in wrong if line.startswith("NOT_QUIET")]
    if not good and not (got_to_its_end(text) and wrong and len(wrong) == len(rates) + len(not_quiet)):
        return None
    return [reason for reason, is_so in (
        (f"more than {MOST_STEAL} % stolen", steal > MOST_STEAL),
        ("a clock did not have its rate", rates),
        ("not quiet", not_quiet),
    ) if is_so]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("run")
    parser.add_argument("--boots", type=int, default=5)
    parser.add_argument("--series", type=int, choices=(1, 2), default=1)
    parser.add_argument("--from", type=int, default=1, dest="begin", metavar="N")
    parser.add_argument("--real", type=int)
    arguments = parser.parse_args()
    run, name = arguments.run, arguments.run
    if not run.startswith("measure-"):
        parser.error("not a run that takes times")
    if not 1 <= arguments.begin <= arguments.boots:
        parser.error("--from is not one of the boots")
    environment = dict(os.environ, BUILD="no")
    environment.pop("BOOT_REAL_CPUS", None)
    subprocess.run([ROOT / "tools/boot.sh", "kvm", CPUS, run], env=dict(environment, BUILD="only"), check=True)
    commit = built()
    LOGS.mkdir(parents=True, exist_ok=True)
    text, good, _ = boot("tcg", run, environment)
    (LOGS / f"{run}-without-kvm.log").write_text(text)
    if not good:
        sys.exit(f"{run}-without-kvm.log: NOT GOOD, so nothing is started with KVM")
    environment["BOOT_LIMIT"] = LIMIT
    if arguments.real:
        environment["BOOT_REAL_CPUS"] = str(arguments.real)
        name = f"{run}-real-{arguments.real}"
    first = (arguments.series - 1) * arguments.boots + 1
    numbers = range(first + arguments.begin - 1, first + arguments.boots)
    for old in LOGS.iterdir():
        its = re.fullmatch(rf"{re.escape(name)}-(\d+)(-left-out-\d+|-stopped)?\.log", old.name)
        # The last series may have been longer.
        if its and (int(its[1]) in numbers or int(its[1]) > numbers[-1]):
            old.unlink()
    pause = 0.0
    for number in numbers:
        for repeat in range(REPEATS + 1):
            time.sleep(pause)
            pause = float(os.environ.get("PAUSE", 30))
            begin = time.monotonic()
            text, good, steal = boot("kvm", run, environment)
            reasons = why_again(text, good, steal)
            kind = "-stopped" if reasons is None else f"-left-out-{repeat + 1}" if reasons else ""
            log = LOGS / f"{name}-{number:02}{kind}.log"
            if not good and not got_to_its_end(text):
                text += "\nNOT_GOOD the kernel did not get to its end\n"
            elif not good and not says_why(text):
                text += "\nNOT_GOOD no line of the kernel says why\n"
            log.write_text(f"{text}\nSERVER steal={steal:.2f} real={arguments.real or 'all'}\nCOMMIT {commit}\n"
                           f"LEFT_OUT {repeat}\nSERIES {arguments.series}\n")
            print(f"boot {number}: {time.monotonic() - begin:.0f} s, steal {steal:.2f} %"
                  + "".join(f", {reason}" for reason in reasons or ()), flush=True)
            if reasons is None:
                sys.exit(f"{log.name}: NOT GOOD, the series ends here")
            if not reasons:
                break
        else:
            sys.exit(f"boot {number}: not used {REPEATS + 1} times")
    print(flush=True)
    logs = sorted(log for log in LOGS.iterdir() if re.fullmatch(rf"{re.escape(name)}-\d+\.log", log.name))
    return subprocess.run([ROOT / "tools/join.py", *logs]).returncode


if __name__ == "__main__":
    sys.exit(main())
