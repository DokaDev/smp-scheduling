#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""What a CPU runs when a task gives up, sleeps or wakes another one, and nobody else uses the queues.

Builds the run `paths` of the kernel and boots it with two CPUs, without KVM. There one CPU stops after each
instruction and notes the address. This counts them, and those that are locked, and names the function each locked
one comes from. Exit status 0 if there are as many locked ones as listed here.
"""
import collections
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
KERNEL = "build/kernel/target/x86_64-unknown-none/release/kernel"

# Locked ones: gives up, sleeps, wakes, wakes on a CPU that has halted. Each lock of a queue is one, and its release
# is none. The last one has the count of the calls in it, which only the tries of the kernel need.
LOCKED = {
    "one_queue": [2, 2, 2, 3],
    "passed_over": [1, 2, 2, 3],
    "waited_for": [1, 2, 2, 3],
    "lock_held": [1, 2, 2, 3],
    "fixed": [2, 2, 2, 3],
    "taking": [3, 2, 3, 5],
    "taking_half": [3, 2, 3, 5],
    "to_halted": [3, 2, 3, 5],
    "evening_out": [2, 2, 2, 3],
    "both": [3, 2, 3, 5],
}

# Only what these are called for says something.
WRAPPERS = ("swap", "fetch_add", "compare_exchange", "fence")


def dev(*command, **more):
    return subprocess.run([ROOT / "dev", *command], stdout=subprocess.PIPE, text=True, check=True, **more).stdout


def instructions():
    """By address."""
    listing = dev("objdump", "-d", "-M", "intel", "--no-show-raw-insn", KERNEL)
    steps = (re.fullmatch(r"\s*([0-9a-f]+):\s+(\S.*?)\s*", line) for line in listing.splitlines())
    return {int(step[1], 16): re.sub(r"\s+", " ", step[2]) for step in steps if step}


def is_locked(step):
    # With memory it is locked without saying so.
    return step.startswith("lock ") or step.startswith("xchg ") and "[" in step


def paths(log):
    for line in log.splitlines():
        if line.startswith("PATH "):
            _, what, way, _, *addresses = line.split()
            yield what, way.removeprefix("way="), [int(address, 16) for address in addresses]


def without_end(steps):
    """Without the three instructions that clear the trap flag, and what follows."""
    ends = [place for place, step in enumerate(steps) if step.startswith("and QWORD PTR [rsp],0xfffffffffffffeff")]
    if not ends:
        sys.exit("instructions.py: a path without an end")
    return steps[:ends[-1] - 1]


def short(function):
    """The last name of a path, without types."""
    while function != (less := re.sub(r"<[^<>]*>", "", function)):
        function = less
    return [name for name in function.split("::") if name][-1]


def places(addresses):
    """The function each one comes from, and the one that has it in itself."""
    text = dev("addr2line", "-a", "-f", "-i", "-C", "-e", KERNEL, input="\n".join(f"{a:#x}" for a in addresses))
    found, current = {}, None
    for line in text.splitlines():
        if re.fullmatch(r"0x[0-9a-f]+", line):
            current = found.setdefault(int(line, 16), [])
        elif not re.search(r":(\d+|\?)( \(.*\))?$", line) and short(line) not in WRAPPERS:
            current.append(short(line))
    # The function itself is first, and what was put into it comes behind.
    return {address: names[-1] if len(set(names)) == 1 else f"{names[1]} in {names[0]}"
            for address, names in found.items()}


def main():
    subprocess.run([ROOT / "tools/boot.sh", "tcg", "2", "paths"], stdout=subprocess.DEVNULL, check=True)
    log = (ROOT / "build/kernel/boot.log").read_text(errors="replace")
    table = instructions()
    found = []
    for what, way, addresses in paths(log):
        steps = without_end([table[address] for address in addresses])
        locked = [address for address, step in zip(addresses, steps) if is_locked(step)]
        found.append((way, what, steps, locked))
    if not found:
        sys.exit("instructions.py: no path in the output of the kernel")
    named = places(sorted({address for *_, locked in found for address in locked}))
    good = True
    counts = collections.defaultdict(list)
    for way, what, steps, locked in found:
        counts[way].append(len(locked))
        by = [f"{table[address].removeprefix('lock ').split()[0]} ({named[address]})" for address in locked]
        print(f"{way:12} {what:20} {len(steps):4} instructions, {len(locked)} locked: {', '.join(by)}")
    for way, locked in counts.items():
        if LOCKED.get(way) != locked:
            good = False
            print(f"{way}: NOT_EXPECTED, {locked} locked and not {LOCKED.get(way)}")
    sys.exit(not good)


if __name__ == "__main__":
    main()
