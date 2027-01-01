#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Build the kernel, start it in QEMU with the loader of uefi-elf-loader, print the serial output:
#   tools/boot.sh [kvm|tcg] [CPUs] [run]
# A run is a feature of kernel/Cargo.toml. Without one the kernel makes all tries of docs/plan.md.
#     wake            only wakes the CPUs, and each says what it is
#     stacks          the same tries and some more with the other ways to keep two CPUs off one stack
#     queues          the same with a queue for each CPU
#     page-fault      the last CPU ends in the report of a page fault
#     overflow        the stack of the last CPU runs over its end: a double fault, and the report names the stack
#     reports         all CPUs have a page fault at the same moment, and every report that has begun comes out whole
#     too-long        the last CPU does not come back, and the report says which one that is
#     task-overflow   a task runs over the end of its stack, on another CPU than the one it began on
#     task-too-long   one task loops and one sleeps for good: the report says where both are
#     all-wait        two tasks wait for each other. That is seen when the last CPU halts, not at the end of the time
# Without KVM only, as what they do is a mistake. Each ends in a report of the limit for it:
#     timer-too-late  a handler sets the timer to a time that has passed, again and again
#     timer-too-often the handler of the timer is called again at once, all the time
#     rates           each measurement of the clocks differs from the one before
# Runs on the host. Exit status 0 only if the kernel reported success and has found as many CPUs as the
# machine has. It has room for 8, others are counted and stopped. Leaves build/kernel/boot.log.
# BUILD=no        starts what was built before
# BUILD=only      builds and starts nothing
# BOOT_LIMIT      limit in time, in seconds
# BOOT_REAL_CPUS  how many CPUs of the computer the CPUs of the machine have to share, all of the computer if not set
set -eu
accel=${1:-kvm} cpus=${2:-2} run=${3:-}
case $accel in
    kvm) cpu=host limit=60 ;;
    tcg) cpu=max limit=240 ;;
    *) echo "usage: tools/boot.sh [kvm|tcg] [CPUs] [run]" >&2; exit 2 ;;
esac
limit=${BOOT_LIMIT:-$limit}
root=$(cd "$(dirname "$0")/.." && pwd)
loader=$root/uefi-elf-loader
if [ ! -e "$loader/dev" ]; then
    echo "boot.sh: uefi-elf-loader/ is empty, fetch it with: git submodule update --init" >&2
    exit 2
fi
log=$root/build/kernel/boot.log

if [ "${BUILD:-yes}" != no ]; then
    # shellcheck disable=SC2016
    "$root/dev" sh -c 'cd kernel &&
        cargo build --release --features "$1" --target-dir /work/build/kernel/target' sh "$run"
    mkdir -p "$loader/build"
    cp "$root/build/kernel/target/x86_64-unknown-none/release/kernel" "$loader/build/kernel.elf"
    (cd "$loader" && ./dev sh -c 'zig build loader &&
        tools/mkimage.sh build/kernel.img zig-out/bin/BOOTX64.efi build/kernel.elf')
fi
[ "${BUILD:-yes}" != only ] || exit 0

# The same virtual machine as in tests/machine.py of uefi-elf-loader, with more CPUs. The limit of the container is
# a share of time for all its CPUs together: with no more than the machine has, QEMU itself would use some of it
# up, and then all of them stop at once.
status=0
# shellcheck disable=SC2016
(cd "$loader" && DEV_CPUS=$((cpus < 8 ? cpus + 1 : 9)) ./dev sh -c 'cp /usr/share/OVMF/OVMF_VARS_4M.fd /tmp/vars.fd
    exec ${5:+taskset -c "0-$(($5 - 1))"} timeout -k 5 "$4" qemu-system-x86_64 -machine q35 -accel "$1" -cpu "$2" -m 256 \
        -smp "$3" -nodefaults -vga std -display none -no-reboot \
        -drive if=pflash,format=raw,unit=0,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd \
        -drive if=pflash,format=raw,unit=1,file=/tmp/vars.fd \
        -drive format=raw,snapshot=on,file=build/kernel.img \
        -serial stdio -device isa-debug-exit,iobase=0xf4,iosize=0x04' \
    sh "$accel" "$cpu" "$cpus" "$limit" "${BOOT_REAL_CPUS:-}") </dev/null >"$log" || status=$?

# The firmware moves the cursor and clears the screen.
sed -i 's/\x1b\[[0-9;?=]*[A-Za-z]//g; s/\r//g' "$log"
cat "$log"
if [ "$status" -ne 33 ]; then
    echo "boot.sh: QEMU ended with status $status, 33 is success" >&2
    exit 1
fi
if ! grep -q "^CPUS .* arrived=$cpus " "$log"; then
    echo "boot.sh: the machine has $cpus CPUs, the kernel has not found so many" >&2
    exit 1
fi
