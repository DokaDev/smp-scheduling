# SPDX-License-Identifier: GPL-2.0-or-later
.PHONY: check check-library check-kernel test boot clean

# The tries of docs/plan.md once more, with other ways of the library.
WAYS = stacks queues
# Each ends in a report of the kernel that is made for it.
REPORTS = page-fault overflow reports too-long task-overflow task-too-long all-wait
RUNS = wake $(WAYS) $(REPORTS)

# Everything except the boot. The two parts do not depend on each other: make -j2 check.
check: check-library check-kernel

check-library:
	./dev sh -c 'cargo fmt --check && \
	    cargo clippy --all-targets -- -D warnings && \
	    cargo build --lib --target x86_64-unknown-none && \
	    cargo test'

check-kernel:
	./dev sh -c 'cd kernel && cargo fmt --check && \
	    for run in "" $(RUNS); do \
	        cargo clippy --target-dir /work/build/kernel/target --features "$$run" -- -D warnings && \
	        cargo build --release --target-dir /work/build/kernel/target --features "$$run" || exit 1; \
	    done'

test:
	./dev cargo test

# In QEMU with the loader of uefi-elf-loader. Needs /dev/kvm; tools/boot.sh tcg does not.
boot:
	for run in "" stacks; do for cpus in 1 2 3 4 8; do tools/boot.sh kvm $$cpus $$run || exit 1; done; done
	for run in $(REPORTS); do tools/boot.sh kvm 8 $$run || exit 1; done

clean:
	rm -rf build
