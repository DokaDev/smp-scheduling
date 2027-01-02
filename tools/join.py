#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Tables over the measurements of several boots of one kind, and which differences count.

    tools/join.py [--least N] [--series N] build/measure/measure-pairs-[0-9][0-9].log
    tools/join.py build/measure/measure-shares-[0-9][0-9].log --access build/measure/measure-pairs-[0-9][0-9].log

tools/measure.py makes the logs and calls this.

What is calculated from several numbers is calculated in each round. The number of a boot is the median of its rounds,
p90 and p99 are of all its single tries. Each cell is the median of the boots, and in brackets the smallest and the
largest. Times are in ns.

Two ways are divided by each other in each round. The median of these is the ratio in a boot, and the median of the
boots is the ratio of the two. In each group of rows that are compared one is there under a second name that ends in
_again. The pair counts if there are at least N boots, 10 if not said otherwise, if the ratio is on the same side of 1
in all of them, and if it is further from 1 than that of the two names in any boot.

With --series only the logs are taken whose line SERIES has that number.

With --access the table of LIMIT also has the work that is calculated from the time of one access to the queue. That is
GIVES_UP way=one_queue cpus=1, which is in the boots of measure-pairs only.

The longest wait for a lock cannot be longer than its block. A > is in front of each number that would be another one
with all those without an end that were nearly as long as their blocks, and nothing is divided by such a row.

A * is behind the time of a turn if at least half of the blocks ended because they had sent all the messages that they
may send.

Exit status 1 if a boot did not get to its end, if something was wrong in one, or if a line is missing or is there
twice. The tables are printed all the same, and the reasons below them.
"""
import argparse
import collections
import itertools
import math
import re
import statistics
import sys

ENOUGH_BOOTS = 10
# Two series of the same thing may be so far apart.
MOST_BETWEEN_SERIES = 1.05
# In a reference block, in percent of the fastest CPU.
SLOW = 90
# One queue is the limit if it gets less than this part of what own queues get.
LIMIT_BELOW = 0.9
# The shortest work with which the accesses to one queue have room beside each other, in accesses. By chance it is that of
# Dandamudi, docs/papers.md.
CALCULATED_WORK = {"no": lambda cpus: cpus - 1, "yes": lambda cpus: 2 * cpus - 1}
# A pass over the memory is far longer if it takes so many times that of a task that stayed.
FAR_LONGER = 2
# What is measured one by one and is short has two states about a quarter apart. This is between them.
SLOWER_STATE = 1.15
TWO_STATES = (("sender_ns", r"MESSAGE other=(?!halted_5000)"), ("first_ns", r"MOVES kib=32 .*how=stays"))
# A wait of so much of its block would have been longer in a longer one.
AS_LONG_AS_THE_BLOCK = 0.9
SECOND_NAME = "_again"
ALL_ROUNDS = "all"
SUFFIXES = ((1e9, " G"), (1e6, " M"), (1e3, " k"))

# What is compared within rows that are the same in everything else, and by which number.
COMPARED = {
    "GIVES_UP": (("way",), "ns"),
    "GIVES_UP_SINGLE": (("way",), "ns"),
    "LIMIT": (("way",), "ns"),
    "WAKES": (("other",), "ns"),
    "MESSAGE": (("other",), "arrives_ns"),
    "UNEVEN": (("way",), "took_ns"),
    "SHARES": (("way",), "spread"),
    "MOVES": (("how",), "first_ns"),
    "LOCK": (("waits", "handed"), "ns"),
    "LOCK_LONGEST": (("waits", "handed"), "longest_ns"),
}
# And these in one kind of boot only.
COMPARED_TOO = {("measure-fewer", "LOCK"): ("way",)}
# Of these it is only said how far the two names are apart.
NAMES_TOO = {"GIVES_UP": ("cpu_least", "cpu_most")}
# Counts from another moment than the others.
NEVER_DIVIDED = {"MESSAGE other=off"}

# What the kernel does not print: for which rows, its name, from what, and how. `cpus` is that of the row, or that of
# the boot if the row has none.
CALCULATED = (
    ("GIVES_UP", "elsewhere", ("moves", "turns"), lambda moves, turns: 100 * moves / turns),
    ("LIMIT", "worked", ("work_ns", "us", "cpus"), lambda work, us, cpus: 100 * work / (us * 1000 * cpus)),
    ("WAKES", "sent_each", ("sent", "wakeups"), lambda sent, wakeups: sent / wakeups),
    ("WAKES", "halts_each", ("halts", "wakeups"), lambda halts, wakeups: halts / wakeups),
    ("UNEVEN", "of_best", ("took_ns", "best_ns"), lambda took, best: took / best),
    ("UNEVEN", "halted", ("halted_ns", "took_ns", "cpus"), lambda halted, took, cpus: 100 * halted / (took * cpus)),
    ("UNEVEN", "known", ("best_ns", "halted_ns", "took_ns", "cpus"),
     lambda best, halted, took, cpus: 100 * (cpus * best + halted) / (cpus * took)),
    ("SHARES", "spread", ("task_most", "task_least"), lambda most, least: most / least),
    ("SHARES", "together_part", ("together", "turns"), lambda together, turns: 100 * together / turns),
    ("LOCK", "wakeups_each", ("wakeups", "turns"), lambda wakeups, turns: wakeups / turns),
    ("LOCK", "sent_each", ("sent", "turns"), lambda sent, turns: sent / turns),
    ("LOCK", "halts_each", ("halts", "turns"), lambda halts, turns: halts / turns),
    ("LOCK", "waiting", ("waiting_ns", "us", "cpus"), lambda waiting, us, cpus: 100 * waiting / (us * 1000 * cpus)),
    ("LOCK", "cut_off_of_1000", ("cut_off", "turns"), lambda cut_off, turns: 1000 * cut_off / turns),
    ("LOCK_LONGEST", "longest_or_more", ("longest_ns", "us"),
     lambda longest, us: math.inf if longest >= AS_LONG_AS_THE_BLOCK * us * 1000 else longest),
)
PERCENT = {"elsewhere", "worked", "cpu_least", "cpu_most", "halted", "task_least", "task_most", "waiting",
           "together_part"}

# Rows, only those with these words, the word whose values become columns, and the columns with their titles. A row that
# lacks one of the columns is not in the table, and a table without rows is not printed.
TABLES = (
    ("CONTROL", {}, None, {"ns": "ns", "expected": "expected"}),
    ("EXIT", {}, None, {"ns": "ns", "p90": "90 of 100"}),
    ("GIVES_UP", {}, "cpus", {"ns": ""}),
    ("GIVES_UP", {"cpus": "8"}, None, {"elsewhere": "turns on another CPU than the one before",
                                       "cpu_least": "least share of a CPU", "cpu_most": "largest share"}),
    ("GIVES_UP_SINGLE", {}, None, {"ns": "single, median", "p99": "99 of 100"}),
    ("LIMIT", {}, "cpus", {"worked": ""}),
    ("WAKES", {}, None, {"ns": "until it runs", "p90": "90 of 100", "waker_ns": "until the waker goes on",
                         "sent_each": "messages for each wakeup",
                         "halts_each": "halts for each wakeup"}),
    ("WAKES", {}, None, {"answer_ns": "until the waker sees it"}),
    ("WAKES", {}, None, {"halted_least_ns": "had halted for, shortest", "halted_most_ns": "longest"}),
    ("WAKES", {}, None, {"late_ns": "from the end of the turn until it runs", "p90": "90 of 100"}),
    ("MESSAGE", {}, None, {"sender_ns": "sender pays", "arrives_ns": "arrives after", "p90": "90 of 100",
                           "answer_ns": "sender reads the answer after"}),
    ("MESSAGE", {}, None, {"halted_least_ns": "had halted for, shortest", "halted_most_ns": "longest"}),
    ("UNEVEN", {}, "first", {"of_best": ""}),
    ("UNEVEN", {"first": "short"}, None, {"halted": "halted before the end", "moves": "moves", "sent": "messages"}),
    ("SHARES", {}, "after_ms", {"task_least": "least", "task_most": "largest", "moves": "moves"}),
    ("SHARES", {}, None, {"late_ns": "the timer came late", "late_most": "at most", "together_part": "switched together"}),
    ("MOVES", {}, "how", {"first_ns": "first pass", "second_ns": "second pass"}),
    ("LOCK", {}, "work", {"ns": ""}),
    ("LOCK", {"work": "10000"}, "tasks", {"ns": ""}),
    ("LOCK", {"work": "10000"}, None, {"wakeups_each": "wakeups for each turn", "sent_each": "messages for each turn",
                                       "halts_each": "halts for each turn", "waiting": "CPU time of the waiting",
                                       "cut_off_of_1000": "holder lost its CPU, of 1,000 turns",
                                       "task_least": "least share of a task", "task_most": "largest"}),
    ("LOCK_LONGEST", {}, None, {"longest_ns": "longest wait"}),
)


def fields(text):
    return dict(re.findall(r"(\w+)=(\S+)", text))


def number(text):
    """Or the text, if it is a word."""
    try:
        return float(text)
    except ValueError:
        return text


def in_order(text):
    """Numbers by their size, and before words."""
    return [(0, int(part), "") if part.isdigit() else (1, 0, part) for part in re.split(r"(\d+)", text) if part]


def short(value):
    """Three digits, and more only for whole numbers below 1000."""
    for size, suffix in SUFFIXES:
        if abs(value) >= size:
            return f"{value / size:.3g}{suffix}" if abs(value) / size < 999.5 else f"{value / size:.0f}{suffix}"
    return f"{value:.3g}" if abs(value) < 100 else f"{value:.0f}"


def cell(values, unit=""):
    if None in values:
        return "no number"
    middle, low, high = (short(value) for value in (statistics.median(values), min(values), max(values)))
    return f"{middle}{unit}" if low == high else f"{middle} ({low} to {high}){unit}"


def cell_of(row, column):
    values = [row.of_boot(log, column) for log in row.rounds]
    if column == "longest_ns" and row.has("longest_or_more"):
        or_more = [row.of_boot(log, "longest_or_more") for log in row.rounds]
        middle, low, high = ("> " * (of(or_more) != of(values)) + short(of(values)) for of in (statistics.median, min, max))
        return middle if low == high else f"{middle} ({low} to {high})"
    mark = " *" if row.kind == "LOCK" and column == "ns" and row.ended_by_messages() else ""
    return cell(values, " %" if column in PERCENT else "") + mark


def further(ratio):
    return max(ratio, 1 / ratio)


class Row:
    """All that is known about one row, which is what stands in front of the bar."""

    def __init__(self, name):
        self.name = name
        self.kind, _, words = name.partition(" ")
        self.words = fields(words)
        self.rounds = {}  # of each boot: the number of the round and its fields
        self.broken = None

    def add(self, boot, cpus, values):
        """Returns what is wrong with it."""
        which = values.pop("round", None)
        if which is None:
            return f"{boot}: no round: {self.name}"
        rounds = self.rounds.setdefault(boot, {})
        if which in rounds:
            self.broken = "a line is there twice"
            return f"{boot}: twice: {self.name}, round {which}"
        if which != ALL_ROUNDS:
            known = {"cpus": cpus} | {word: number(text) for word, text in self.words.items()} | values
            for kind, name, needed, calculate in CALCULATED:
                if kind == self.kind and all(known.get(field) is not None for field in needed):
                    try:
                        values[name] = calculate(*(known[field] for field in needed))
                    except ZeroDivisionError:
                        values[name] = None
        rounds[which] = values
        return None

    def has(self, field):
        return all(any(field in values for values in rounds.values()) for rounds in self.rounds.values())

    def of_boot(self, boot, field):
        """The median of its rounds, or what is known of all rounds only."""
        rounds = self.rounds[boot]
        values = [values[field] for which, values in rounds.items() if which != ALL_ROUNDS and field in values]
        values = values or [rounds[ALL_ROUNDS][field]]
        return None if None in values else statistics.median(values)

    def median(self, field):
        return statistics.median(self.of_boot(log, field) for log in self.rounds)

    def ended_by_messages(self):
        """At least half of all its blocks."""
        ended = [values.get("ended_by") for rounds in self.rounds.values() for values in rounds.values()]
        return 2 * ended.count("messages") >= len(ended)

    def first_name(self):
        """Of the same thing, if this is the second one."""
        return " ".join([self.kind, *(f"{word}={text.removesuffix(SECOND_NAME)}" for word, text in self.words.items())])

    def is_second_name(self):
        return self.name != self.first_name()

    def group(self, word):
        """What is the same in all rows that are compared with this one. A second name is in every group of the first."""
        return self.kind, *(f"{name}={text.removesuffix(SECOND_NAME)}" for name, text in self.words.items() if name != word)


class Boots:
    def __init__(self):
        self.logs = []
        self.rows = {}
        self.lines = collections.defaultdict(dict)  # by their first word and the boot
        self.orders = []
        self.again = 0
        self.wrong = []

    def read(self, log):
        self.logs.append(log)
        with open(log, errors="replace") as file:
            lines = file.read().splitlines()
        cpus = next((number(fields(line)["cpus"]) for line in lines if line.startswith("MEASURE ")), None)
        found = 0
        for before, line in itertools.pairwise(["", *lines]):
            first, _, rest = line.partition(" ")
            if first == "ROW":
                found += 1
                name, bar, values = rest.partition(" | ")
                if not bar:
                    self.wrong.append(f"{log}: not a whole line: {line}")
                    continue
                values = {field: text if field == "round" else number(text) for field, text in fields(values).items()}
                if wrong := self.rows.setdefault(name, Row(name)).add(log, cpus, values):
                    self.wrong.append(wrong)
            elif first in ("MEASURE", "MEASURE_END", "APART", "SERVER", "HALF_A_SWITCH"):
                self.lines[first][log] = fields(rest)
            elif first in ("COMMIT", "LEFT_OUT", "SERIES"):
                self.lines[first][log] = rest.strip()
            elif first == "ORDER":
                self.orders.append(fields(rest)["ways"].strip(",").split(","))
            elif first == "AGAIN":
                self.again += 1
            elif first == "FAILED":
                self.wrong.append(f"{log}: {line}: {before}")
        end = self.lines["MEASURE_END"].get(log)
        if end is None:
            self.wrong.append(f"{log}: did not get to its end")
        elif end.get("not_quiet", "0") != "0":
            self.wrong.append(f"{log}: {end['not_quiet']} rounds were not quiet")
        elif end["failed"] != "0" or int(end["rows"]) != found:
            self.wrong.append(f"{log}: {found} rows found, rows={end['rows']} failed={end['failed']}")

    def check(self):
        """What can be seen only with all boots."""
        for what, lines in (
            ("commit", self.lines["COMMIT"]),
            *((word, {log: of.get(word) for log, of in self.lines["MEASURE"].items()}) for word in ("kind", "cpus")),
            ("number of real CPUs", {log: of.get("real") for log, of in self.lines["SERVER"].items()}),
        ):
            if len(set(lines.values())) > 1 or lines and len(lines) < len(self.logs):
                self.wrong.append(f"not all boots have the same {what}: "
                                  + ", ".join(f"{log} {lines.get(log, 'none')}" for log in self.logs))
        # Rows that are compared have as many rounds as each other.
        rounds = collections.defaultdict(set)
        for row in self.rows.values():
            for word in self.compared(row):
                rounds[row.group(word)].update(which for boot in row.rounds.values() for which in boot)
        for row in self.rows.values():
            expected = set().union(*(boot for boot in row.rounds.values()), *(rounds[row.group(word)]
                                                                             for word in self.compared(row)))
            for log in self.logs:
                for which in sorted(expected - set(row.rounds.get(log, ())), key=in_order):
                    row.broken = "a line is missing"
                    self.wrong.append(f"{log}: missing: {row.name}, round {which}")
            if len({frozenset(values) for boot in row.rounds.values() for which, values in boot.items()
                    if which != ALL_ROUNDS}) > 1:
                row.broken = "not the same fields in all rounds"
                self.wrong.append(f"not the same fields in all rounds: {row.name}")
            time = COMPARED.get(row.kind, ((), "ns"))[1]
            for log, boot in row.rounds.items():
                for which, values in boot.items():
                    # A task may have had nothing in a short time. The other times are never 0 and never below.
                    if time != "spread" and time in values and not values[time] > 0:
                        row.broken = "a time of 0 or below"
                        self.wrong.append(f"{log}: {time}={short(values[time])}: {row.name}, round {which}")

    def words(self, row):
        """Those by which this row is compared."""
        if row.name in NEVER_DIVIDED:
            return []
        words = COMPARED.get(row.kind, ((),))[0]
        for kind in {of.get("kind") for of in self.lines["MEASURE"].values()}:
            words += COMPARED_TOO.get((kind, row.kind), ())
        return [word for word in words if word in row.words]

    def compared(self, row):
        """The same, if it has the number for it."""
        return self.words(row) if row.kind in COMPARED and row.has(COMPARED[row.kind][1]) else []


def print_table(titles, lines):
    print(f"| {' | '.join(titles)} |\n|{'---|' * len(titles)}")
    for line in lines:
        print(f"| {' | '.join(line)} |")
    print()


def print_boots(boots):
    commits = ", ".join(dict.fromkeys(boots.lines["COMMIT"].values())) or "a commit that is not known"
    kinds = ", ".join(dict.fromkeys(of.get("kind", "?") for of in boots.lines["MEASURE"].values()))
    print(f"{len(boots.logs)} boots of {commits}: {kinds}\n")
    if left_out := boots.lines["LEFT_OUT"]:
        print(f"Boots that were made again: {sum(map(int, left_out.values()))}")
    for name, values in sorted(
        (name, [of[name] for of in boots.lines["SERVER"].values() if name in of])
        for name in {name for of in boots.lines["SERVER"].values() for name in of}
    ):
        # On how many CPUs is the same for all, and can be a word.
        print(f"Server: {name} " + (cell([float(text) for text in values]) if name != "real"
                                    else ", ".join(dict.fromkeys(values))))
    if apart := [number(text) for of in boots.lines["APART"].values() for text in of.values()]:
        print(f"Largest difference between two clocks, ns: {cell(apart)}")
    if half := [float(of["ns"]) for of in boots.lines["HALF_A_SWITCH"].values()]:
        print(f"Half a switch, ns: {cell(half)}")
    print_step(boots)
    print(f"Rounds that were made again: {boots.again}")
    # These rows are in each round of each kind. Some of the others have a reference block with fewer CPUs.
    blocks = {}
    if row := boots.rows.get("CONTROL what=empty"):
        for log, rounds in row.rounds.items():
            for which, values in rounds.items():
                if "gaps" in values:
                    blocks[log, which] = values["gaps"], values["gaps_ns"]
    us = {log: float(of["reference_us"]) * float(of["cpus"])
          for log, of in boots.lines["MEASURE"].items() if "reference_us" in of}
    if blocks and us:
        measured = sum(us[log] for log, _ in blocks)
        gaps, gaps_ns = (sum(values) for values in zip(*blocks.values()))
        print(f"Only computing: {gaps_ns / measured / 10:.2g} % of the time of the CPUs was missing, "
              f"in {1000 * gaps / measured:.2g} gaps for each ms of a CPU"
              + (f", of {short(gaps_ns / gaps)} ns on average" if gaps else ""))
    print_slowest(boots)
    if known := [values["known"] for row in boots.rows.values() if row.kind == "UNEVEN" and row.words["way"] != "fixed"
                 for rounds in row.rounds.values() for values in rounds.values() if "known" in values]:
        print(f"UNEVEN, all ways but fixed: work and halting were {cell(known)} % of the time of the CPUs in a round")
    ended = collections.Counter((row.kind, values["ended_by"]) for row in boots.rows.values()
                                for rounds in row.rounds.values() for values in rounds.values() if "ended_by" in values)
    for (kind, by), count in sorted(ended.items()):
        print(f"{kind}: {count} blocks ended by {by}")
    print_orders(boots)
    print()


def print_step(boots):
    """By the values within a boot, as each boot measures the rate of the clock anew. Not each of them has two that are
    only one step apart."""
    looks = [boots.rows[name] for name in ("CONTROL what=empty", "CONTROL what=hundred") if name in boots.rows]
    steps = []
    for log in boots.logs:
        values = sorted({values["ns"] for row in looks for values in row.rounds.get(log, {}).values() if "ns" in values})
        steps += [after - before for before, after in itertools.pairwise(values)]
    if steps:
        print("Step of the clock, the smallest difference between two values of empty and hundred in one boot, ns: "
              f"{short(min(steps))}")


def print_slowest(boots):
    """Of each reference block with more than one CPU, and for each number of CPUs in it."""
    blocks = {}
    for row in boots.rows.values():
        for log, rounds in row.rounds.items():
            boot = boots.lines["MEASURE"].get(log, {})
            cpus = boot.get("cpus")
            # LIMIT has one of its own if it is with fewer CPUs than there are. All its rows with so many share it.
            if row.kind == "LIMIT":
                cpus = row.words["cpus"]
            elif row.name != "CONTROL what=empty":
                continue
            for which, values in rounds.items():
                # All rounds of that kind have the one before the first round.
                is_another = which == "1" or boot.get("kind") != "measure-fewer"
                if "speed_least" in values and cpus not in (None, "1") and is_another:
                    blocks[log, which, cpus] = 100 * values["speed_least"] / values["speed"]
    if not blocks:
        return
    parts = collections.defaultdict(list)
    for (_, _, cpus), part in sorted(blocks.items(), key=lambda item: int(item[0][2])):
        parts[cpus].append(part)

    def count(some):
        return f"{sum(part < SLOW for part in some)} of {len(some)}"

    print(f"Only computing: in {count(blocks.values())} blocks the slowest CPU had less than {SLOW} % of the speed of the "
          f"fastest one ({', '.join(f'{cpus} CPUs: {count(some)}' for cpus, some in parts.items())}). "
          f"Smallest: {short(min(blocks.values()))} %")


def print_orders(boots):
    """An order has whole rows with / for spaces, or only what is compared."""
    first = collections.defaultdict(collections.Counter)
    for order in boots.orders:
        groups = collections.defaultdict(list)
        for name in order:
            row = Row(name.replace("/", " "))
            if "=" not in name:
                groups["", ""].append(name)
            for word in boots.words(row):
                way = row.words[word].removesuffix(SECOND_NAME)
                groups[row.kind, word, row.group(word)].append(way + SECOND_NAME * row.is_second_name())
        for (kind, word, *_), ways in groups.items():
            if len(ways) > 1:
                first[f"{kind} {word}: "[2 * (not kind):]][ways[0]] += 1
    for kind, ways in sorted(first.items()):
        print(f"{kind}how often each was the first one of its group in a round: "
              + ", ".join(f"{way} {count}" for way, count in sorted(ways.items())))


def print_tables(boots):
    """Returns the rows that are in none of them."""
    rows = sorted(boots.rows.values(), key=lambda row: [in_order(text) for text in row.words.values()])
    shown = set()
    for kind, only, across, columns in TABLES:
        lines, over, by_messages = {}, set(), {}
        for row in rows:
            if (row.kind != kind or any(row.words.get(word) != text for word, text in only.items())
                    or across and across not in row.words or not all(map(row.has, columns))):
                continue
            shown.add(row.name)
            value = row.words.get(across, "")
            over.add(value)
            words = tuple((word, text) for word, text in row.words.items() if word != across and word not in only)
            lines.setdefault(words, {})[value] = [cell_of(row, column) for column in columns]
            if kind == "LOCK" and "ns" in columns and row.ended_by_messages():
                by_messages.setdefault(tuple(word for word, _ in words), []).append(row.median("us"))
        over = sorted(over, key=in_order)
        # Each number of words has a table of its own.
        for names in dict.fromkeys(tuple(word for word, _ in words) for words in lines):
            print(" ".join([kind, *(f"{word}={text}" for word, text in only.items())]), end="\n\n")
            titles = [f"{across} {value}{', ' if title else ''}{title}" if across else title
                      for value in over for title in columns.values()]
            print_table([*names, *titles], [
                [text for _, text in words]
                + [text for value in over for text in values.get(value, [""] * len(columns))]
                for words, values in lines.items() if tuple(word for word, _ in words) == names
            ])
            if names in by_messages:
                print(f"`*`: at least half of the blocks ended by messages. Shortest of these rows, by the median: "
                      f"{short(min(by_messages[names]) / 1000)} ms\n")
    return [name for name in sorted(boots.rows) if name not in shown]


def read_access(boots, logs):
    """Returns the time of one access. Both kinds of boots are of the same commit."""
    others = Boots()
    for log in logs:
        others.read(log)
    others.check()
    boots.wrong += others.wrong
    commits = [{text.split(" ")[0] for text in some.lines["COMMIT"].values()} for some in (boots, others)]
    if commits[0] != commits[1]:
        boots.wrong.append("the access is from another commit")
    row = others.rows.get("GIVES_UP way=one_queue cpus=1")
    if not row or row.broken:
        boots.wrong.append("no access: GIVES_UP way=one_queue cpus=1 is missing or broken")
        return None
    print(f"An access to the queue, ns: {cell_of(row, 'ns')}, {len(others.logs)} other boots\n")
    return row.median("ns")


def print_limit(boots, access):
    """Up to which work one queue gets less than own queues."""
    rows = collections.defaultdict(dict)
    for row in boots.rows.values():
        if row.kind == "LIMIT" and row.words["way"] == "one_queue" and not row.broken:
            own = boots.rows.get(row.name.replace("way=one_queue ", "way=taking "))
            if own and not own.broken and row.words["cpus"] != "1":
                rows[row.words["chance"], row.words["cpus"]][int(row.words["work"])] = ratios(row, own, "worked")
    if not rows:
        return
    works = sorted(set().union(*rows.values()))
    lines = []
    for (chance, cpus), of_work in sorted(rows.items()):
        below = [work for work, of_boots in of_work.items() if statistics.median(of_boots) < LIMIT_BELOW]
        lines.append([chance, cpus, *(cell(of_work[work]) if work in of_work else "" for work in works),
                      short(max(below)) if below else f"below {short(min(of_work))}",
                      *([short(CALCULATED_WORK[chance](int(cpus)) * access)] if access else [])])
    print("LIMIT: the part of the time that was work, one_queue / taking\n")
    print_table(["chance", "cpus", *(f"work {short(work)}" for work in works),
                 f"longest work with less than {LIMIT_BELOW}", *(["calculated"] if access else [])], lines)


def print_far_longer(boots):
    """In how many blocks a first pass was far longer than that of a task that stayed, by the median of the boot. In the
    same round that one can be longer itself."""
    rows = [row for row in boots.rows.values() if row.kind == "MOVES" and "kib" in row.words and not row.broken]
    counts = collections.defaultdict(dict)
    for kib in sorted({row.words["kib"] for row in rows}, key=int):
        some = [row for row in rows if row.words["kib"] == kib]
        stays = [row for row in some if row.first_name().endswith("how=stays")]
        for row in some if stays else ():
            counts[kib][" ".join(row.name.split(" ")[2:])] = [
                [values[number] / statistics.median(values["first_ns"] for of in stays for which, values
                                                    in of.rounds[log].items() if which != ALL_ROUNDS)
                 for number in ("first_ns", "second_ns")]
                for log, rounds in row.rounds.items() for which, values in rounds.items() if which != ALL_ROUNDS]
    if not counts:
        return

    def count(some):
        if not some:
            return ""
        longer = [second for first, second in some if first > FAR_LONGER]
        return (f"{len(longer)} ({sum(second > FAR_LONGER for second in longer)}) of {len(some)}, "
                f"at most {short(max(first for first, _ in some))}")

    def not_longer(of):
        some = [first for name, some in of.items() if name.endswith(("how=read", "how=written")) for first, _ in some]
        return f"{sum(first <= FAR_LONGER for first in some)} of {len(some)}"

    print(f"MOVES: blocks whose first pass took more than {FAR_LONGER} times that of a task that stayed, in brackets "
          "those whose second pass did so too, and the longest first pass in such times\n")
    names = sorted(set().union(*counts.values()), key=in_order)
    print_table(["kib", *names, "read and read_back", "all others", "moved, and not longer"], [
        [kib, *(count(of.get(name)) for name in names),
         *(count([ratio for name, some in of.items() if ("how=read" in name) == is_read for ratio in some])
           for is_read in (True, False)), not_longer(of)] for kib, of in counts.items()])


def print_states(boots):
    """In how many rounds a row was in the slower one of its two states, and whether a CPU was slow in their block."""
    empty = boots.rows.get("CONTROL what=empty")
    slow = {(log, which) for log, rounds in (empty.rounds.items() if empty else ()) for which, values in rounds.items()
            if "speed_least" in values and 100 * values["speed_least"] < SLOW * values["speed"]}
    lines = []
    for number, pattern in TWO_STATES:
        sums = [0, 0, 0]
        for name, row in sorted(boots.rows.items()):
            if not re.match(pattern, name) or row.broken or not row.has(number):
                continue
            rounds = {(log, which): values[number] for log, rounds in row.rounds.items()
                      for which, values in rounds.items() if which != ALL_ROUNDS}
            slower = {block for block, time in rounds.items() if time > SLOWER_STATE * min(rounds.values())}
            others = [time for block, time in rounds.items() if block not in slower]
            apart = statistics.median(rounds[block] for block in slower) / statistics.median(others) if slower else None
            counts = [len(slower), len(rounds), len(slower & slow)]
            sums = [one + more for one, more in zip(sums, counts)]
            lines.append([name, number, f"{counts[0]} of {counts[1]}", f"{apart:.2f}" if apart else "", str(counts[2])])
        if sums[1]:
            lines.append([f"all {pattern.split(' ')[0]}", number, f"{sums[0]} of {sums[1]}", "", str(sums[2])])
    if lines:
        print(f"Rounds that took more than {SLOWER_STATE} times the shortest one of their row\n")
        print_table(["row", "number", "rounds", "medians of both, divided", "of these with a slow CPU in the block before"],
                    lines)


def print_loops(boots):
    """A holder that loses its CPU stops all others, and in a short block that comes only a few times."""
    lines = []
    for name, row in sorted(boots.rows.items(), key=lambda item: in_order(item[0])):
        if row.kind == "LOCK" and row.words.get("waits") == "loops" and not row.broken and row.has("cut_off"):
            values = [values for rounds in row.rounds.values() for values in rounds.values()]
            times = [of["ns"] for of in values]
            lines.append([name, f"{max(times) / min(times):.2f}", cell([of["cut_off"] for of in values])])
    if lines:
        print("Where all that wait only loop, over all rounds\n")
        print_table(["row", "longest turn / shortest", "holder lost its CPU in a round, times"], lines)


def print_names(boots):
    """Two names of the same thing, also by the numbers by which nothing else is compared."""
    lines = []
    for name, row in sorted(boots.rows.items(), key=lambda item: in_order(item[0])):
        first = boots.rows.get(row.first_name())
        if not row.is_second_name() or not first or row.broken or first.broken:
            continue
        for number in (COMPARED.get(row.kind, ((), "ns"))[1], *NAMES_TOO.get(row.kind, ())):
            if not row.has(number) or not first.has(number):
                continue
            both = [(first.rounds[log][which][number], values[number]) for log, rounds in row.rounds.items()
                    for which, values in rounds.items() if which != ALL_ROUNDS]
            cells = [cell_of(first, number), cell_of(row, number)]
            has_no_ratio = any(not one or not other for one, other in both) or any("> " in text for text in cells)
            lines.append([name, number, *cells,
                          "" if has_no_ratio else f"{max(ratios(row, first, number), key=further):.3f}",
                          "" if has_no_ratio else f"{sum(other > one for one, other in both)} of {len(both)}"])
    if lines:
        print("Two names of the same thing\n")
        print_table(["row", "number", "first name", "second name", "second / first, furthest from 1 in a boot",
                     "second is larger, rounds"], lines)


def print_series(boots):
    """Whether the boots of an hour are like those of another one."""
    series = boots.lines["SERIES"]
    names = sorted(set(series.values()))
    if len(names) < 2:
        return
    lines = []
    for name, row in sorted(boots.rows.items()):
        time = COMPARED.get(row.kind, ((), "ns"))[1]
        if row.broken or not row.has(time):
            continue
        values = [[row.of_boot(log, time) for log in row.rounds if series.get(log) == one] for one in names]
        if any(None in some or not some for some in values):
            continue
        medians = [statistics.median(some) for some in values]
        if max(medians) > MOST_BETWEEN_SERIES * min(medians):
            lines.append([name, time, *map(short, medians)])
    print(f"Rows whose series are more than {100 * MOST_BETWEEN_SERIES - 100:.0f} % apart: {len(lines)}\n")
    if lines:
        print_table(["row", "number", *(f"series {name}" for name in names)], lines)


def ratios(row, other, time):
    """Of each boot: the median of what comes out if the two are divided in each round."""
    return [
        statistics.median(values[time] / other.rounds[log][which][time]
                          for which, values in rounds.items() if which != ALL_ROUNDS)
        for log, rounds in row.rounds.items()
    ]


def why_not(row, other, names, time, least, of_boots):
    """Why a pair does not count, or None."""
    if len(of_boots) < least:
        return f"too few boots, {len(of_boots)} of {least}"
    if names is None:
        return "no second name"
    if all(ratio == 1 for ratio in of_boots):
        return "the same"
    if min(of_boots) <= 1 <= max(of_boots):
        return "sign"
    if further(statistics.median(of_boots)) <= further(names):
        return "inside the names"
    return None


def print_pairs(boots, least):
    groups = collections.defaultdict(list)
    for name, row in sorted(boots.rows.items(), key=lambda item: in_order(item[0])):
        for word in boots.compared(row):
            groups[word, row.group(word)].append(row)
    lines, warnings, divided, of_groups = [], [], 0, []
    for (word, group), rows in groups.items():
        time = COMPARED[group[0]][1]
        seconds = [row for row in rows if row.is_second_name()]
        firsts = [boots.rows.get(row.first_name()) for row in seconds]

        def reason(*some):
            for row in some:
                if row.broken:
                    return f"{row.words[word]}: {row.broken}"
                if any(values.get(time, 0) is None for rounds in row.rounds.values() for values in rounds.values()):
                    return f"{row.words[word]}: a share of 0"
                if "> " in cell_of(row, time):
                    return f"{row.words[word]}: as long as the block"
            return None

        names = [(ratio, row) for row, first in zip(seconds, firsts) if first and not reason(first, row)
                 for ratio in ratios(row, first, time)]
        names, second = max(names, key=lambda of: further(of[0])) if names else (None, None)
        of_groups.append(names)
        # Which one it is, if there are two.
        which = "".join(f", {text}" for text in second.words.values() if text.endswith(SECOND_NAME)
                        ) if second and len(seconds) > 1 else ""
        # The one with two names is what the others are divided by.
        rows = sorted((row for row in rows if row not in seconds), key=lambda row: row not in firsts)
        for other, row in itertools.combinations(rows, 2):
            line = [" ".join(group), f"{row.words[word]} / {other.words[word]}", time]
            if why := reason(other, row):
                lines.append([*line, "", "", "", "", "", f"does not count: {why}"])
                continue
            divided += 1
            of_boots = ratios(row, other, time)
            why = why_not(row, other, names, time, least, of_boots)
            if all(values[time] == other.rounds[log][which][time]
                   for log, rounds in row.rounds.items() for which, values in rounds.items() if which != ALL_ROUNDS):
                warnings.append(f"the same to the last digit in all rounds: {row.name}, {other.name}")
            above = sum(ratio > 1 for ratio in of_boots)
            lines.append([
                *line, *(f"{ratio:.3f}" for ratio in (statistics.median(of_boots), min(of_boots), max(of_boots))),
                f"{above} of {len(of_boots)}", "" if names is None else f"{names:.3f}{which}",
                f"does not count: {why}" if why else
                "counts" if least >= ENOUGH_BOOTS else f"counts, asked for with {least} boots",
            ])
    if not lines:
        return
    print("Pairs\n")
    print_table(["rows", "divided", "number", "ratio", "smallest", "largest", "above 1", "names", "result"], lines)
    if known := [further(names) for names in of_groups if names is not None]:
        print(f"Names, by group: {min(known):.3f} to {max(known):.3f} in {len(known)} groups, none in "
              f"{len(of_groups) - len(known)}\n")
    count = len(boots.logs)
    print(f"{divided} pairs were looked at. With {count} boots a pair that does not differ is on the same side of 1 in "
          f"all of them in 1 of {2 ** (count - 1)}, which is {divided / 2 ** (count - 1):.2g} of these.\n")
    for warning in warnings:
        print(f"Warning: {warning}")
    if warnings:
        print()


def series_of(log):
    with open(log, errors="replace") as file:
        return next((line.split()[1] for line in file if re.match(r"SERIES \S", line)), None)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--least", type=int, default=ENOUGH_BOOTS, metavar="N")
    parser.add_argument("--series", metavar="N")
    parser.add_argument("--access", nargs="+", metavar="LOG", default=[])
    parser.add_argument("logs", nargs="+")
    arguments = parser.parse_args()
    logs = [log for log in arguments.logs if arguments.series in (None, series_of(log))]
    if not logs:
        parser.error(f"no log of series {arguments.series}")
    if arguments.series:
        print(f"Series {arguments.series}, {len(logs)} of {len(arguments.logs)} logs")
    boots = Boots()
    for log in logs:
        boots.read(log)
    boots.check()
    print_boots(boots)
    boots.wrong += [f"in no table: {name}" for name in print_tables(boots)]
    print_limit(boots, read_access(boots, [log for log in arguments.access if arguments.series in (None, series_of(log))])
                if arguments.access else None)
    print_far_longer(boots)
    print_states(boots)
    print_loops(boots)
    print_series(boots)
    print_names(boots)
    print_pairs(boots, arguments.least)
    print("\n".join(boots.wrong) or "nothing failed, the same rows in every boot")
    return bool(boots.wrong)


if __name__ == "__main__":
    sys.exit(main())
