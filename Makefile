# SPDX-License-Identifier: GPL-2.0-or-later
.PHONY: check check-library check-kernel test boot boot-emulated boot-kvm instructions measure clean

# The tries of docs/plan.md once more with other ways of the library, and those with locks and counts.
WAYS = stacks queues sleeping
# Each ends in a report of the kernel that is made for it.
REPORTS = page-fault overflow reports too-long task-overflow task-too-long all-wait circle
# The same, for a mistake put in on purpose or a machine that lacks something. Without KVM only.
REPORTS_EMULATED = no-x2apic timer-too-late timer-too-often rates
# No tries, but times.
MEASURE = measure-pairs measure-shares measure-locks-a measure-locks-b measure-fewer
RUNS = wake paths $(WAYS) $(REPORTS) $(REPORTS_EMULATED) $(MEASURE)

# Everything except the boot. The two parts do not depend on each other: make -j2 check.
check: check-library check-kernel

check-library:
	./dev sh -c 'cargo fmt --check && \
	    cargo clippy --all-targets -- -D warnings && \
	    cargo build --lib --target x86_64-unknown-none && \
	    cargo test && \
	    python3 -I tests/join_test.py && \
	    python3 -I tests/measure_test.py'

check-kernel:
	./dev sh -c 'cd kernel && cargo fmt --check && \
	    for run in "" $(RUNS); do \
	        cargo clippy --target-dir /work/build/kernel/target --features "$$run" -- -D warnings && \
	        cargo build --release --target-dir /work/build/kernel/target --features "$$run" || exit 1; \
	    done'

test:
	./dev cargo test

# In QEMU with the loader of uefi-elf-loader, first without KVM: only there two CPUs may meet on one stack
# on purpose. The second half needs /dev/kvm.
# One after the other, also with -j: a kernel that has not passed without KVM does not run with it.
boot: boot-emulated
	$(MAKE) boot-kvm

boot-emulated:
	for run in "" $(WAYS); do for cpus in 1 2 3 4 8; do tools/boot.sh tcg $$cpus $$run || exit 1; done; done
	for run in $(REPORTS) $(REPORTS_EMULATED); do tools/boot.sh tcg 8 $$run || exit 1; done
	$(MAKE) instructions

boot-kvm:
	for run in "" $(WAYS); do for cpus in 1 2 3 4 8; do tools/boot.sh kvm $$cpus $$run || exit 1; done; done
	for run in $(REPORTS); do tools/boot.sh kvm 8 $$run || exit 1; done

# What a CPU runs for a switch and for a wakeup, and how much of it is locked. One boot, without KVM.
instructions:
	tools/instructions.py

# Only with nothing else running on the computer. 5 boots of each kind, and SERIES=2 for 5 more in another hour. The
# last line lets the 8 CPUs of the machine share 4 of the computer.
SERIES = 1
measure:
	for run in $(MEASURE); do tools/measure.py $$run --series $(SERIES) || exit 1; done
	tools/measure.py measure-fewer --real 4 --series $(SERIES)

clean:
	rm -rf build
