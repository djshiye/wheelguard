#!/bin/sh
# Boot a throw-away Ubuntu 26.04 VM (QEMU, no KVM needed), run tests/vm/e2e.py in it and print its JSON result.
# Usage: tests/vm/run.sh UBUNTU_CLOUD_IMAGE RUST_BINARY PYTHON_EVDEV_DIR [PHASES]
#   PHASES              comma-separated, default functional,service,bench
#   UBUNTU_CLOUD_IMAGE  resolute-server-cloudimg-amd64.img, checksum- and signature-verified by the caller
#   RUST_BINARY         the built wheelguard-daemon
#   PYTHON_EVDEV_DIR    an evdev package built for the VM's Python (site-packages/evdev)
# Needs qemu-system-x86, qemu-utils and genisoimage. The image is never modified (a temporary overlay is used).
set -eu
img=$(realpath "$1"); bin=$(realpath "$2"); evdev=$(realpath "$3"); phases=${4:-functional,service,bench}
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/seed/payload/bin" "$work/seed/payload/pylib" "$work/seed/payload/src"
cp "$root/tests/vm/e2e.py" "$root/build-aux/wheelguard.service" "$work/seed/payload/"
cp "$bin" "$work/seed/payload/bin/wheelguard-daemon"
cp -r "$evdev" "$work/seed/payload/pylib/"
cp -r "$root/wheelguard" "$root/wheelguard-daemon" "$work/seed/payload/src/"
find "$work/seed/payload" -name __pycache__ -prune -exec rm -rf {} +
printf '%s\n' "$phases" | tr -cd 'a-z,\n' > "$work/seed/payload/phases"
printf 'instance-id: wg-e2e\nlocal-hostname: wg-e2e\n' > "$work/seed/meta-data"
cat > "$work/seed/user-data" <<'CFG'
#cloud-config
runcmd:
  - mkdir -p /mnt/p
  - mount -o ro /dev/sr0 /mnt/p
  - modprobe uinput || true
  - sh -c 'cd /tmp && python3 -sP /mnt/p/payload/e2e.py $(cat /mnt/p/payload/phases) > /tmp/result.json 2> /tmp/e2e.err; echo "rc=$?" >> /tmp/e2e.err'
  - sh -c '{ echo =====RESULT=====; cat /tmp/result.json; echo =====ERR=====; tail -c 20000 /tmp/e2e.err; echo =====END=====; } > /dev/ttyS0'
  - poweroff
CFG
genisoimage -quiet -output "$work/seed.iso" -volid cidata -R -J "$work/seed"
qemu-img create -q -f qcow2 -F qcow2 -b "$img" "$work/disk.qcow2" 12G
timeout 5400 qemu-system-x86_64 -accel tcg,thread=multi -cpu max -smp 4 -m 3072 -display none -no-reboot \
  -drive file="$work/disk.qcow2",if=virtio -drive file="$work/seed.iso",media=cdrom,readonly=on \
  -nic user,model=virtio-net-pci -serial file:"$work/serial.log" -monitor none
[ -n "${WG_VM_LOG:-}" ] && cp "$work/serial.log" "$WG_VM_LOG"
sed -n '/=====RESULT=====/,/=====END=====/p' "$work/serial.log" | tr -d '\r'
