#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Checks tools/join.py with three made-up boots, and with the same ones changed.

    tests/join_test.py [another join.py]

The trap in them: `taking` is slower than `one_queue` by the medians of the boots and faster in two of three boots if
the two are divided in each round.
"""
import pathlib
import re
import subprocess
import sys
import tempfile

TOOL = pathlib.Path(__file__).resolve().parent.parent / "tools/join.py"
# For each way its times in the three rounds of each boot.
TIMES = {
    "one_queue": ((100, 104, 98), (130, 128, 134), (101, 99, 103)),
    "one_queue_again": ((102, 103, 99), (136, 135, 139), (99, 98, 102)),
    "taking": ((90, 92, 91), (120, 121, 119), (108, 107, 104)),
    "lock_held": ((103, 106, 102), (134, 131, 139), (104, 101, 106)),
    "waited_for": ((80, 84, 78), (104, 103, 107), (82, 79, 83)),
}
LAST = "ROW GIVES_UP way=taking cpus=8 | round=2 ns=107"


def logs(times=TIMES):
    boots = []
    for boot in range(3):
        rows = [f"ROW GIVES_UP way={way} cpus=8 | round={number + 1} ns={boots_of_way[boot][number]}"
                for number in range(3) for way, boots_of_way in times.items()]
        boots.append(["MEASURE kind=example cpus=8", *rows, f"MEASURE_END rows={len(rows)} failed=0",
                      "SERVER steal=1.00", "COMMIT abcdef0", "LEFT_OUT 0", "SERIES 1"])
    return boots


def join(boots, *options, access=()):
    """What the tool prints, with the names of the logs cut to boot-1 to boot-3, and its exit status."""
    with tempfile.TemporaryDirectory() as folder:
        names, others = ([pathlib.Path(folder, f"{word}-{number}") for number in range(1, len(some) + 1)]
                         for word, some in (("boot", boots), ("access", access)))
        for name, lines in zip([*names, *others], [*boots, *access]):
            name.write_text("\n".join(lines) + "\n")
        result = subprocess.run([sys.executable, "-I", TOOL, *options, *names, *(["--access", *others] if access else [])],
                                capture_output=True, text=True)
    return result.stdout.replace(f"{folder}/", "") + result.stderr, result.returncode


def changed(boot, change):
    """The logs with the lines of one boot changed."""
    boots = logs()
    boots[boot - 1] = change(boots[boot - 1])
    return boots


def replaced(old, new):
    def change(lines):
        assert sum(old in line for line in lines) == 1, old
        return [line.replace(old, new) for line in lines]
    return change


def pair(text, divided):
    """The fields of the line of a pair."""
    line = next(line for line in text.splitlines() if f"| {divided} |" in line)
    return [part.strip() for part in line.strip("|").split("|")][3:]


def counting(text):
    return re.findall(r"\| (\w+ / \w+) \|.*\| counts", text)


def main():
    least = ("--least", "3")
    plain, status = join(logs(), *least)
    results = []

    def check(name, good, text=""):
        results.append(good)
        print(f"{'good ' if good else 'WRONG'} {name}")
        if not good:
            print(text)

    cells = {"one_queue": "101 (100 to 130)", "one_queue_again": "102 (99 to 136)", "taking": "107 (91 to 120)",
             "lock_held": "104 (103 to 134)", "waited_for": "82 (80 to 104)"}
    check("the example: cells", status == 0 and all(f"| {way} | {text} |" in plain for way, text in cells.items()), plain)
    expected = {
        "taking / one_queue": ["0.923", "0.900", "1.069", "1 of 3", "1.046", "does not count: sign"],
        "lock_held / one_queue": ["1.030", "1.029", "1.031", "3 of 3", "1.046", "does not count: inside the names"],
        "waited_for / one_queue": ["0.800", "0.800", "0.806", "0 of 3", "1.046", "counts, asked for with 3 boots"],
    }
    check("the example: pairs", all(pair(plain, divided) == line for divided, line in expected.items()), plain)
    text, status = join(logs())
    check("without --least nothing counts", status == 0 and not counting(text)
          and text.count("does not count: too few boots, 3 of 10") == 6, text)

    for name, boots, reasons in (
        ("no MEASURE_END", changed(3, lambda lines: [line for line in lines if "MEASURE_END" not in line]),
         ["boot-3: did not get to its end"]),
        ("another number in rows=", changed(3, replaced("rows=15", "rows=16")), ["boot-3: 15 rows found, rows=16"]),
        ("failed=1", changed(2, replaced("failed=0", "failed=1")), ["boot-2: 15 rows found, rows=15 failed=1"]),
        ("a line FAILED", changed(3, replaced(LAST, f"{LAST}\nFAILED GIVES_UP: a reason")),
         [f"boot-3: FAILED GIVES_UP: a reason: {LAST}"]),
        ("a round that was not quiet", changed(2, replaced("failed=0", "failed=0 not_quiet=1")),
         ["boot-2: 1 rounds were not quiet"]),
        ("another commit", changed(2, replaced("COMMIT abcdef0", "COMMIT 1234567")),
         ["not all boots have the same commit: boot-1 abcdef0, boot-2 1234567, boot-3 abcdef0"]),
        ("another kind", changed(2, replaced("kind=example", "kind=other")),
         ["not all boots have the same kind: boot-1 example, boot-2 other, boot-3 example"]),
        ("half a line", changed(3, replaced(LAST, "ROW GIVES_UP way=tak")), ["boot-3: not a whole line"]),
    ):
        text, status = join(boots, *least)
        check(name, status == 1 and all(reason in text for reason in reasons), text)

    for name, change, reason in (
        ("a line is missing", lambda lines: [line.replace("rows=15", "rows=14") for line in lines if line != LAST],
         "boot-3: missing: GIVES_UP way=taking cpus=8, round 2"),
        ("a line is there twice", lambda lines: [line.replace("rows=15", "rows=16") for line in [LAST, *lines]],
         "boot-3: twice: GIVES_UP way=taking cpus=8, round 2"),
        ("a time is 0", replaced(LAST, LAST.replace("=107", "=0")),
         "boot-3: ns=0: GIVES_UP way=taking cpus=8, round 2"),
    ):
        text, status = join(changed(3, change), *least)
        others = [divided for divided in counting(plain) if "taking" not in divided]
        check(name, status == 1 and reason in text and counting(text) == others, text)

    text, status = join(logs({way: times for way, times in TIMES.items() if way != "one_queue_again"}), *least)
    check("no second name", status == 0 and not counting(text) and text.count("does not count: no second name") == 6, text)
    text, status = join([lines[:1] + lines[-5:] + lines[-6:0:-1] for lines in logs()], *least)
    check("all lines in another order", (text, status) == (plain, 0), text)
    text, status = join(logs(TIMES | {"taking": TIMES["one_queue"]}), *least)
    check("two ways are the same", status == 0 and "Warning: the same to the last digit" in text
          and pair(text, "taking / one_queue")[-1] == "does not count: the same", text)
    double = {way: (first, tuple(2 * time for time in second), third) for way, (first, second, third) in TIMES.items()}
    text, status = join(logs(double), *least)
    check("boot 2 twice as long", status == 0 and text.split("Pairs")[1] == plain.split("Pairs")[1]
          and text.split("Pairs")[0] != plain.split("Pairs")[0], text)
    first, second, third = TIMES["taking"]
    text, status = join(logs(TIMES | {"taking": (first[::-1], second, third)}), *least)
    # 91 / 100, 92 / 104 and 90 / 98 instead of 90 / 100, 92 / 104 and 91 / 98.
    check("rounds exchanged", status == 0 and pair(text, "taking / one_queue")[1] == "0.910"
          and text.split("Pairs")[0] == plain.split("Pairs")[0], text)
    # The names are 1.010, 1.046 and 0.941 apart, and the last one is the furthest. 1.050 is inside of it.
    again = (*TIMES["one_queue_again"][:2], (95, 93, 97))
    text, status = join(logs(TIMES | {"one_queue_again": again, "lock_held": ((105, 109, 103), (137, 134, 141),
                                                                             (106, 104, 108))}), *least)
    check("the names are furthest apart below 1", status == 0 and pair(text, "lock_held / one_queue")[3:]
          == ["3 of 3", "0.941", "does not count: inside the names"], text)

    # With all that the kernel prints behind the bar, and 10 boots in two series.
    def boot(number, ns):
        # Only `CONTROL what=empty` has the gaps of all CPUs for sure.
        rows = [f"ROW CONTROL what=empty | round={which} ns=20 expected=20 gaps=2 gaps_ns=4000 speed=200 speed_least=190"
                for which in (1, 2, 3)]
        rest = "halts=0 sent=4 received=4 gaps=7 gaps_ns=9000 speed=200 speed_least=100 ended_by="
        rows += [f"ROW GIVES_UP way={way} cpus=8 | round={which} ns={ns + more} turns={turns} moves={moves} cpu_least=99 "
                 f"cpu_most=101 {rest}{'messages' if which == 3 else 'time'}"
                 for way, more in (("one_queue", 0), ("one_queue_again", 1), ("taking", 50))
                 # A tenth of the turns in the middle round, and a fifth if the medians are divided.
                 for which, turns, moves in ((1, 100, 10), (2, 400, 20), (3, 100, 90))]
        single = [f"ROW GIVES_UP_SINGLE way=taking cpus=8 | round={which}" for which in (1, "all")]
        rows += [f"{single[0]} ns=70 {rest}tries", f"{single[1]} tries=1000 ns=71 p90=80 p99=90"]
        # Where both share a CPU there is no answer.
        for other, answer in (("same", ""), ("loops", " answer_ns=800")):
            name = f"ROW WAKES way=taking other={other}"
            rows += [f"{name} | round=1 ns=900 waker_ns=300{answer} wakeups=210 {rest}tries",
                     f"{name} | round=all tries=1000 ns=900 waker_ns=300{answer} p90=950 p99=990"]
        return ["MEASURE kind=example cpus=8 turn_us=1000 reference_us=2000",
                "ORDER round=1 ways=CONTROL/what=empty,GIVES_UP/way=taking/cpus=8,GIVES_UP/way=one_queue/cpus=8,",
                *rows, f"MEASURE_END rows={len(rows)} failed=0", "APART before_ns=40 after_ns=60",
                f"SERVER steal={number / 10} real=all", "COMMIT abcdef0 kernel=12345678", "LEFT_OUT 1",
                f"SERIES {1 if number <= 5 else 2}"]

    text, status = join([boot(number, 100 if number <= 5 else 110) for number in range(1, 11)])
    check("as the kernel prints it", status == 0 and all(part in text for part in (
        "| one_queue | 10 % | 99 % | 101 % |", "| taking | same | 900 | 950 | 300 |", "| taking | loops | 800 |",
        "nothing failed, the same rows in every boot", "| taking | 8 | 70 | 90 |", " gaps for each ms of a CPU, of 2 k ns on average",
        "GIVES_UP way: how often each was the first one of its group in a round: taking 10",
        "GIVES_UP: 30 blocks ended by messages", "GIVES_UP: 60 blocks ended by time",
        "Boots that were made again: 10", "Server: real all", "Server: steal 0.55 (0.1 to 1)",
        "Largest difference between two clocks, ns: 50 (40 to 60)",
        # 4 us of 8 times 2 ms, and 2 gaps in 16 ms of a CPU.
        "0.025 % of the time of the CPUs was missing, in 0.12 gaps for each ms of a CPU",
        "in 0 of 30 blocks the slowest CPU had less than 90 % of the speed of the fastest one (8 CPUs: 0 of 30). Smallest: 95 %",
        "more than 5 % apart: 3", "| GIVES_UP way=one_queue cpus=8 | ns | 100 | 110 |",
    )) and counting(text) == ["taking / one_queue"] and "counts, asked for" not in text, text)

    # Groups that share a second name. In each boot everything takes a little longer, so the ratios are the same.
    again = {"one_queue": "LOCK waits=sleeps_again handed=free way=one_queue",
             "taking": "LOCK waits=sleeps_again handed=free way=taking"}
    rows = {
        "LOCK waits=sleeps handed=free way=one_queue": 1000, again["one_queue"]: 1020,
        "LOCK waits=loops handed=free way=one_queue": 800, "LOCK waits=sleeps handed=always way=one_queue": 1300,
        "LOCK waits=sleeps handed=free way=taking": 900, again["taking"]: 1000,
        "LOCK waits=loops handed=free way=taking": 830, "LOCK waits=sleeps handed=always way=taking": 1200,
        "MESSAGE other=computes": 9000, "MESSAGE other=computes_again": 9050, "MESSAGE other=off": 3000,
        "MOVES from=0 to=1 how=stays": 750, "MOVES from=0 to=1 how=stays_again": 752,
        "MOVES from=0 to=1 how=written": 9000, "MOVES from=0 to=5 how=written": 15000,
    }

    def pairs(rows, kind="example"):
        number = {"LOCK": ("ns",), "MESSAGE": ("arrives_ns", "sender_ns", "answer_ns"), "MOVES": ("first_ns", "second_ns")}
        text, _ = join([[
            f"MEASURE kind={kind} cpus=8",
            *(f"ROW {name}{' work=10000' if 'LOCK' in name else ''} | round=1 "
              + " ".join(f"{field}={time + boot}" for field in number[name.split()[0]]) for name, time in rows.items()),
            f"MEASURE_END rows={len(rows)} failed=0 not_quiet=0",
        ] for boot in range(3)], *least)
        found = re.findall(r"\| (\w[^|]*) \| (\w+ / \w+) \|.*\| (?:does not count: )?([^|]*?)(?:, asked[^|]*)? \|", text)
        # Without a second name either of the two can be the one that is divided.
        return {(group.replace(" work=10000", ""), " / ".join(sorted(divided.split(" / ")))): result
                for group, divided, result in found}, text

    shared = {
        ("LOCK handed=free way=one_queue", "loops / sleeps"): "counts",
        ("LOCK waits=sleeps way=one_queue", "always / free"): "counts",
        ("LOCK handed=free way=taking", "loops / sleeps"): "inside the names",
        ("LOCK waits=sleeps way=taking", "always / free"): "counts",
        ("MOVES from=0 to=1", "stays / written"): "counts",
    }
    found, text = pairs(rows)
    check("groups that share a second name", found == shared, text)
    found, text = pairs({name: time for name, time in rows.items() if name != again["taking"]})
    check("no second name with own queues", found == {pair: "no second name" if "taking" in pair[0] else result
                                                      for pair, result in shared.items()}, text)
    found, text = pairs({name.replace("to=1 how=stays_again", "to=0 how=stays_again"): time
                            for name, time in rows.items()})
    check("the second name is in another group", found == {pair: "no second name" if "MOVES" in pair[0] else result
                                                           for pair, result in shared.items()}, text)

    # Where fewer CPUs run than the machine has, `way` is compared too, and a group can have two second names.
    # With computing=8 the one is further from 1, with computing=0 the other.
    def row(way, handed, computing, waits="sleeps"):
        return f"LOCK waits={waits} handed={handed} way={way} computing={computing}"

    rows, by_handed, by_way = {}, {}, {}
    for computing, again in ((8, 1300), (0, 1560)):
        rows |= {row("one_queue", "free", computing): 1000, row("one_queue", "always", computing): 1600,
                 row("taking", "free", computing): 1040, row("taking", "free", computing, "sleeps_again"): again,
                 row("taking", "always", computing): 16000, row("taking", "always_again", computing): 23100}
        by_handed |= {(f"LOCK waits=sleeps way=one_queue computing={computing}", "always / free"): "no second name",
                      (f"LOCK waits=sleeps way=taking computing={computing}", "always / free"): "counts"}
        by_way |= {(f"LOCK waits=sleeps handed=free computing={computing}", "one_queue / taking"): "inside the names",
                   (f"LOCK waits=sleeps handed=always computing={computing}", "one_queue / taking"): "counts"}
    found, text = pairs(rows, "measure-fewer")
    check("two second names in a group", found == by_handed | by_way and "| 1.444, always_again | counts" in text
          and "| 1.500, sleeps_again | counts" in text and "| 1.250 | does not count: inside the names" in text, text)
    found, text = pairs(rows, "measure-locks-a")
    check("by way in the other kind only", found == by_handed, text)
    found, text = pairs({name: time for name, time in rows.items() if "always_again" not in name}, "measure-fewer")
    check("one of the two second names is missing", "| 1.250 | counts" in text and found == by_handed | by_way
          | {pair: "no second name" for pair in by_way if "always" in pair[0]}, text)

    # Five rounds in each boot, mostly of 10 ms. For each boot: how long the longest wait was in them, in ms. And what
    # is said of this row divided by one that is never at the limit.
    def longest(of_boots, blocks):
        text, status = join([[
            "MEASURE kind=example cpus=8",
            *(f"ROW LOCK_LONGEST waits={waits} handed=free | round={which} longest_ns={ms * 1e6} us={us}"
              for waits, times in (("loops", boot), ("sleeps", (1, 1, 1, 1, 1)))
              for which, (ms, us) in enumerate(zip(times, blocks), 1)),
            f"MEASURE_END rows={2 * len(boot)} failed=0"] for boot in of_boots], *least)
        return [*re.findall(r"\| loops \| free \| (.*) \|", text), *re.findall(r"does not count: (.*) \|", text), status]

    blocks = (10000, 10100, 10200, 10300, 10400)
    low, high = (2, 3, 4, 9.9, 9.9), (1, 9.9, 9.9, 9.9, 2)
    cut, free = "loops: as long as the block", "no second name"
    for name, of_boots, blocks, expected, why in (
        ("never as long as the block", ((2, 3, 4, 5, 6), (1, 2, 3, 4, 5), (3, 4, 5, 6, 7)), blocks, "4 M (3 M to 5 M)", free),
        ("as long as the block in less than half of the rounds", (low, low, low), blocks, "4 M", free),
        ("as long as the block in one of three boots", (low, high, low), blocks, "4 M (4 M to > 9.9 M)", cut),
        ("as long as the block in two of three boots", (low, high, high), blocks, "> 9.9 M (4 M to > 9.9 M)", cut),
        ("as long as the block in two of four boots", (low, high, low, high), blocks, "> 6.95 M (4 M to > 9.9 M)", cut),
        # 9 ms of 10 are at the limit, 9.1 of 10.2 are not.
        ("right at the limit", ((9, 1, 1, 9.9, 9.9),) * 3, blocks, "> 9 M", cut),
        ("right below the limit", ((1, 1, 9.1, 9.9, 9.9),) * 3, blocks, "9.1 M", free),
        # The one that was cut off is the shortest. Without an end it would be the longest.
        ("cut off below the median", ((9.4, 10, 11, 12, 13),) * 3, (10000, *(16000,) * 4), "> 11 M", cut),
        ("the same in the shortest of three boots", ((9.4, 10, 11, 12, 13), (1, 12, 12, 12, 13), (1, 13, 13, 13, 13)),
         (10000, *(16000,) * 4), "12 M (> 11 M to 13 M)", cut),
        ("the same in the longest of three boots", ((9.4, 10, 11, 12, 13), (1, 8, 8, 8, 8), (1, 7, 7, 7, 7)),
         (10000, *(16000,) * 4), "8 M (7 M to > 11 M)", cut),
    ):
        found = longest(of_boots, blocks)
        check(name, found == [expected, why, 0], str(found))

    # For each row: how many of its four rounds ended by messages, and how long they took.
    text, status = join([[
        "MEASURE kind=example cpus=8",
        *(f"ROW LOCK waits={waits} work={work} | round={which} ns=1000 us={us} ended_by="
          f"{'messages' if which <= ended else 'time'}"
          for waits, work, ended, us in (("sleeps", 1000, 4, 2700), ("sleeps", 10000, 2, 9000), ("loops", 1000, 1, 800),
                                         ("loops", 10000, 0, 700)) for which in (1, 2, 3, 4)),
        "MEASURE_END rows=16 failed=0"]] * 2)
    check("blocks that ended by messages", status == 0 and "| sleeps | 1 k * | 1 k * |" in text
          and "| loops | 1 k | 1 k |" in text and text.count("by the median: 2.7 ms") == 1, text)

    # The reference block with all CPUs is that of CONTROL, and LIMIT has one more for each smaller number of them. Two
    # rows with as many CPUs have the same one. With one CPU there is no other to be slower than.
    empty = "ROW CONTROL what=empty | round={} ns=20 expected=20 speed=200 speed_least={}"
    limit = "ROW LIMIT way={} cpus={} work=1000 chance=no | round={} ns=1100 work_ns=900000 us=1000 turns=900 speed={} " \
            "speed_least={}"
    rows = [empty.format(1, 200), empty.format(2, 179),
            *(limit.format(way, *block) for way in ("one_queue", "taking") for block in (
                (1, 1, 100, 100), (1, 2, 200, 200), (2, 1, 200, 158), (2, 2, 200, 180), (4, 1, 200, 196), (4, 2, 200, 160),
                (8, 1, 200, 200), (8, 2, 200, 179)))]
    text, status = join([["MEASURE kind=example cpus=8", *rows, f"MEASURE_END rows={len(rows)} failed=0"]] * 2)
    check("blocks with a slow CPU", status == 0 and "in 6 of 12 blocks the slowest" in text
          and "(2 CPUs: 2 of 4, 4 CPUs: 2 of 4, 8 CPUs: 2 of 4). Smallest: 79 %" in text, text)
    rows = [empty.format(which, 170) for which in (1, 2, 3)]
    text, status = join([["MEASURE kind=measure-fewer cpus=8", *rows, "MEASURE_END rows=3 failed=0"]] * 2)
    check("one block for all rounds", status == 0 and "in 2 of 2 blocks the slowest" in text, text)

    # What an access costs is the time of giving up with one CPU, and nothing is taken from LIMIT for it.
    rows = [limit.format("one_queue", 1, 1, 200, 200),
            *(f"ROW GIVES_UP way={way} cpus={cpus} | round=1 ns={ns}"
              for way, cpus, ns in (("one_queue", 1, 34), ("one_queue", 8, 3940), ("taking", 1, 45), ("taking", 8, 62)))]
    text, status = join([["MEASURE kind=example cpus=8", *rows, f"MEASURE_END rows={len(rows)} failed=0"]] * 2)
    check("giving up with one CPU, and nothing beyond the work", status == 0 and "| way | cpus 1 | cpus 8 |" in text
          and "| one_queue | 34 | 3.94 k |" in text and text.count("\nLIMIT") == 1 and "beyond" not in text, text)

    rows = [f"ROW LOCK waits=sleeps handed={handed} way=taking tasks=32 work=10000 outside=40000 | round=1 ns=18000 "
            f"waiting_ns=800000 task_least=90 task_most=110 cut_off=0 us=10000 turns=500 sent={sent} halts=510 wakeups=499"
            for handed, sent in (("always", 490), ("free", 400))]
    text, status = join([["MEASURE kind=example cpus=8", *rows, "MEASURE_END rows=2 failed=0"]] * 2)
    check("messages for each turn, for each way to hand over the lock", status == 0 and all(
        f"| sleeps | {handed} | taking | 32 | 40000 | 0.998 | {each} | 1.02 |" in text
        for handed, each in (("always", "0.98"), ("free", "0.8"))) and "messages for each turn" in text, text)

    def boots_of(kind, rows):
        """One boot for each list of rows."""
        return [[f"MEASURE kind={kind} cpus=8", *some, f"MEASURE_END rows={len(some)} failed=0"] for some in rows]

    # Each boot has its own rate of the clock, so the values of two boots are less than a step apart. In the second boot
    # there are no two that are one step apart.
    looks = [((20, 80), (20, 90), (20, 80)), ((20.1, 80.3), (20.1, 80.3), (20.1, 80.3))]
    text, status = join(boots_of("example", [[f"ROW CONTROL what={what} | round={which} ns={values[number]} expected=20"
                                              for which, values in enumerate(boot, 1)
                                              for number, what in enumerate(("empty", "hundred"))] for boot in looks]))
    check("the step of the clock", status == 0 and "\nStep of the clock, the smallest difference between two values of empty and hundred in one boot, ns: 10\n" in text, text)

    # One queue against own queues: 0.5 and 0.89 of it, then 0.9 and 1. The second name is not asked.
    def limit_of(way, cpus, chance, parts):
        return [f"ROW LIMIT way={way} cpus={cpus} work={work} chance={chance} | round=1 ns=1000 us=1000 turns=900 "
                f"work_ns={part * cpus * 10000}" for work, part in zip((500, 1000, 2000, 5000), parts)]

    rows = [*limit_of("taking", 1, "no", (90,) * 4), *limit_of("one_queue", 1, "no", (10,) * 4)]
    for cpus, chance, parts in ((2, "no", (81, 90, 90, 90)), (4, "no", (72, 80, 82, 90)), (8, "yes", (45, 80, 81, 90))):
        rows += [*limit_of("taking", cpus, chance, (90,) * 4), *limit_of("one_queue", cpus, chance, parts)]
    rows += limit_of("one_queue_again", 8, "yes", (1,) * 4)
    text, status = join(boots_of("example", [rows] * 2))
    check("the longest work with which one queue is the limit", status == 0 and all(f"\n| {line} |\n" in text for line in (
        "no | 2 | 0.9 | 1 | 1 | 1 | below 500", "no | 4 | 0.8 | 0.889 | 0.911 | 1 | 1 k",
        "yes | 8 | 0.5 | 0.889 | 0.9 | 1 | 1 k")) and "\n| no | 1 | 0" not in text, text)

    # The median of the boots is 40, and the other number of CPUs and the second name are not asked.
    access = boots_of("other", [[f"ROW GIVES_UP way={way} cpus={cpus} | round=1 ns={ns}"
                                 for way, cpus, ns in (("one_queue", 1, one), ("one_queue_again", 1, 70), ("one_queue", 8, 4000))]
                                for one in (40, 30, 90)])
    text, status = join(boots_of("example", [rows] * 2), access=access)
    check("the calculated work", status == 0 and "than 0.9 | calculated |" in text and all(part in text for part in (
        "An access to the queue, ns: 40 (30 to 90), 3 other boots\n", " | below 500 | 40 |\n", "1 | 1 k | 120 |\n",
        "1 | 1 k | 600 |\n")), text)
    for name, logs_of_access, reason in (
        ("the access from another commit", [["COMMIT 1234567 kernel=1", *access[0]]], "the access is from another commit"),
        ("no access", boots_of("other", [["ROW GIVES_UP way=one_queue cpus=8 | round=1 ns=1"]]), "no access: GIVES_UP"),
        ("the access from a boot with a mistake", [[line.replace("failed=0", "failed=1") for line in access[0]]],
         "access-1: 3 rows found, rows=3 failed=1"),
    ):
        text, status = join(boots_of("example", [rows] * 2), access=logs_of_access)
        check(name, status == 1 and reason in text, text)

    # The median of both that stayed is 102 in the first boot and 204 in the second one. The one that is far longer in the
    # first boot itself does not hide the others of its round.
    def passes(boot):
        return [f"ROW MOVES kib=256 from=0 to={to} how={how} | round={which} first_ns={boot * first} "
                f"second_ns={boot * (205 if first in (300, 900) else 204)}"
                for how, to, firsts in (("stays", 1, (104, 104, 900)), ("stays_again", 1, (100, 100, 96)),
                                        ("read", 1, (204, 205, 300)), ("read_back", 1, (150, 100, 700)),
                                        ("written", 5, (199, 100, 400)))
                for which, first in enumerate(firsts, 1)]

    text, status = join(boots_of("example", [passes(1), passes(2)]))
    check("first passes that were far longer", status == 0 and "\n| 256 | 4 (2) of 6, at most 2.94 | 2 (0) of 6, at most 6.86 | "
          "2 (2) of 6, at most 8.82 | 0 (0) of 6, at most 0.98 | 2 (0) of 6, at most 3.92 | 6 (2) of 12, at most 6.86 | "
          "4 (2) of 18, at most 8.82 | 6 of 12 |\n" in text, text)

    # The largest share differs in each boot and nearly each round, the time does not.
    rows = [[f"ROW GIVES_UP way={way} cpus=8 | round={which} ns={100 + which} cpu_least=50 cpu_most={most}"
             for way, mosts in (("one_queue", (150, 160, 170)), ("one_queue_again", again)) for which, most in enumerate(mosts, 1)]
            for again in ((120, 130, 180), (150, 165, 160))]
    text, status = join(boots_of("example", rows))
    check("two names, also by their shares", status == 0 and all(f"\n| GIVES_UP way=one_queue_again cpus=8 | {line} |\n" in text
                                                                for line in (
        "ns | 102 | 102 | 1.000 | 0 of 6", "cpu_least | 50 % | 50 % | 1.000 | 0 of 6",
        "cpu_most | 160 % | 145 (130 to 160) % | 0.812 | 2 of 6")), text)
    rows = rows[0] + [f"ROW GIVES_UP way={way} cpus={cpus} | round=1 ns={ns}"
             for way, cpus, ns in (("one_queue", 2, 100), ("one_queue_again", 2, 80), ("taking", 2, 70), ("one_queue", 4, 100),
                                   ("taking", 4, 90))]
    text, status = join(boots_of("example", [rows] * 2))
    check("the names of all groups", status == 0 and "\nNames, by group: 1.000 to 1.250 in 2 groups, none in 1\n" in text, text)

    two = [boot(number, 100 if number <= 5 else 110) for number in range(1, 11)]
    text, status = join(two, "--series", "2", "--least", "5")
    alone, _ = join(two[5:], "--least", "5")
    check("one series only", status == 0 and text.startswith("Series 2, 5 of 10 logs\n5 boots")
          and text.split("\n", 1)[1] == alone and "| 110 " in text and "| 100 " not in text, text)
    text, status = join(two, "--series", "3")
    check("a series that is not there", status == 2 and "no log of series 3" in text, text)

    # The shortest one is 100, in the first boot. In its rounds 2 and 3 a CPU was slow.
    rows = [[f"ROW CONTROL what=empty | round={which} ns=20 expected=20 speed=200 speed_least={179 if boot == 1 and which > 1 else 180}"
             for which in (1, 2, 3)]
            + [f"ROW MESSAGE other={other} | round={which} sender_ns={ns} arrives_ns=900 halted_least_ns=1 halted_most_ns=2"
               for other, sent in (("off", ((100, 116, 114), (130, 110, 120))[boot - 1]), ("halted_50", (100, 101, 102)),
                                   ("halted_5000", (100, 200, 300)))
               for which, ns in enumerate(sent, 1)]
            + [f"ROW MOVES kib={kib} from=0 to=1 how={how} | round={which} first_ns={ns} second_ns=1"
               for kib, how, first in ((32, "stays", (600, 750, 750)), (32, "written", (1, 2, 3)), (256, "stays", (1, 2, 3)))
               for which, ns in enumerate(first, 1)] for boot in (1, 2)]
    text, status = join(boots_of("example", rows))
    lines = text.split("Rounds that took more than")[-1].split("\n\n")[1].splitlines()[2:]
    check("rounds in the slower state", status == 0 and lines == [
        "| MESSAGE other=halted_50 | sender_ns | 0 of 6 |  | 0 |", "| MESSAGE other=off | sender_ns | 3 of 6 | 1.09 | 1 |",
        "| all MESSAGE | sender_ns | 3 of 12 |  | 1 |", "| MOVES kib=32 from=0 to=1 how=stays | first_ns | 4 of 6 | 1.25 | 2 |",
        "| all MOVES | first_ns | 4 of 6 |  | 2 |"], text)

    # 8 CPUs for 100 ns: 8 times 60 of work and 240, 320 and 80 of halting. The one that is fixed is not in it.
    rows = [f"ROW UNEVEN way={way} first=short | round={which} took_ns=100 best_ns=60 halted_ns={halted} moves=1 sent=1"
            for way, some in (("one_queue", (240, 320, 80)), ("fixed", (0, 0, 0))) for which, halted in enumerate(some, 1)]
    text, status = join([[*lines, f"HALF_A_SWITCH ns={half}"] for lines, half in zip(boots_of("example", [rows] * 3),
                                                                                    (40.1, 55.1, 50.1))])
    check("work and halting, and half a switch", status == 0 and "halting were 90 (70 to 100) % of the time" in text
          and "Half a switch, ns: 50.1 (40.1 to 55.1)\n" in text, text)

    # The longest and the shortest turn are in two boots. Nothing is said about those that sleep.
    rows = [[f"ROW LOCK waits={waits} work=1000 | round={which} ns={ns * times} cut_off={cut} us=10000 turns=9"
             for waits in ("loops", "sleeps") for which, (ns, cut) in enumerate(((1000, 2), (1500, 0), (1200, 3)), 1)]
            for times in (1, 2)]
    text, status = join(boots_of("example", rows))
    check("turns where all only loop", status == 0 and "\n| LOCK waits=loops work=1000 | 3.00 | 2 (0 to 3) |\n\n" in text
          and "| LOCK waits=sleeps work=1000 |" not in text, text)
    print(f"{sum(results)} of {len(results)} good")
    return not all(results)


if __name__ == "__main__":
    if len(sys.argv) > 1:
        TOOL = sys.argv[1]
    sys.exit(main())
