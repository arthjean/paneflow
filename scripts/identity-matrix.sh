#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat >&2 <<'EOF'
usage: identity-matrix.sh [--out <dir>] [--skip-build] [<distribution>...]

Runs the caller identity tests (caller_identity, linux_kernel_matrix) on the
real kernel of each distribution, in a throwaway KVM virtual machine booted
from its cloud image, then again with /proc remounted hidepid=2, and prints
one Markdown row per distribution.

Distributions: ubuntu-22.04 ubuntu-24.04 debian-13 arch opensuse-leap-16
(ubuntu-22.04 and ubuntu-24.04 when none is named).

Needs: /dev/kvm, qemu-system-x86_64, qemu-img, genisoimage, podman, curl, ssh, python3.
Images are kept in ${PANEFLOW_MATRIX_CACHE:-~/.cache/paneflow-identity-matrix}.
EOF
  exit 2
}

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CACHE="${PANEFLOW_MATRIX_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/paneflow-identity-matrix}"
BUILD_IMAGE="${PANEFLOW_MATRIX_BUILD_IMAGE:-docker.io/library/ubuntu:22.04}"
GUEST_ROOT="/opt/paneflow-matrix"
GUEST_USER="matrix"
OUT=""
SKIP_BUILD=0
DISTROS=()

while [ "$#" -gt 0 ]; do
  case "$1" in
    --out)
      [ "$#" -ge 2 ] || usage
      OUT="$2"
      shift 2
      ;;
    --skip-build)
      SKIP_BUILD=1
      shift
      ;;
    -h | --help) usage ;;
    -*) usage ;;
    *)
      DISTROS+=("$1")
      shift
      ;;
  esac
done
if [ "${#DISTROS[@]}" -eq 0 ]; then
  DISTROS=(ubuntu-22.04 ubuntu-24.04)
fi
TESTS=(integration)

image_url() {
  case "$1" in
    ubuntu-22.04) echo "https://cloud-images.ubuntu.com/jammy/current/jammy-server-cloudimg-amd64.img" ;;
    ubuntu-24.04) echo "https://cloud-images.ubuntu.com/noble/current/noble-server-cloudimg-amd64.img" ;;
    debian-13) echo "https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-amd64.qcow2" ;;
    arch) echo "https://geo.mirror.pkgbuild.com/images/latest/Arch-Linux-x86_64-cloudimg.qcow2" ;;
    opensuse-leap-16) echo "https://download.opensuse.org/distribution/leap/16.0/appliances/Leap-16.0-Minimal-VM.x86_64-Cloud.qcow2" ;;
    *)
      echo "unknown distribution '$1'" >&2
      return 1
      ;;
  esac
}

for tool in qemu-system-x86_64 qemu-img genisoimage curl ssh scp ssh-keygen python3; do
  command -v "$tool" >/dev/null || {
    echo "identity-matrix: $tool is missing" >&2
    exit 1
  }
done
[ -w /dev/kvm ] || {
  echo "identity-matrix: /dev/kvm is not writable, so the virtual machines cannot use KVM" >&2
  exit 1
}
for distro in "${DISTROS[@]}"; do
  image_url "$distro" >/dev/null
done

mkdir -p "$CACHE/images" "$CACHE/target"
if [ -z "$OUT" ]; then
  OUT="$(mktemp -d "${TMPDIR:-/tmp}/paneflow-identity-matrix.XXXXXX")"
fi
mkdir -p "$OUT"
RUN="$(mktemp -d "${TMPDIR:-/tmp}/paneflow-matrix-run.XXXXXX")"
QEMU_PID=""

cleanup() {
  if [ -n "$QEMU_PID" ] && kill -0 "$QEMU_PID" 2>/dev/null; then
    kill "$QEMU_PID" 2>/dev/null || true
    wait "$QEMU_PID" 2>/dev/null || true
  fi
  rm -rf "$RUN"
}
trap cleanup EXIT

read_test_artifacts() {
  python3 -c '
import json
import sys

prefix = sys.argv[1]
tests = set(sys.argv[2:])
for line in sys.stdin:
    if not line.startswith("{"):
        sys.stderr.write(line)
        continue
    message = json.loads(line)
    if message["reason"] == "compiler-message":
        sys.stderr.write(message["message"].get("rendered") or "")
    if message["reason"] != "compiler-artifact":
        continue
    target = message["target"]
    executable = message.get("executable")
    if target["kind"] != ["test"] or target["name"] not in tests or not executable:
        continue
    if not executable.startswith(prefix):
        sys.exit(f"identity-matrix: unexpected Cargo test path {executable}")
    print(target["name"], executable[len(prefix):], sep="\t")
' "$GUEST_ROOT/target/" "${TESTS[@]}"
}

build() {
  command -v podman >/dev/null || {
    echo "identity-matrix: podman is missing; it builds the tests against the oldest glibc" >&2
    exit 1
  }
  local cargo_home="${CARGO_HOME:-$HOME/.cargo}"
  local rustup_home="${RUSTUP_HOME:-$HOME/.rustup}"
  podman run --rm --security-opt label=disable \
    -v "$REPO:$REPO:ro" \
    -v "$cargo_home:/cargo" \
    -v "$rustup_home:/rustup:ro" \
    -v "$CACHE/target:$GUEST_ROOT/target" \
    -e CARGO_HOME=/cargo -e RUSTUP_HOME=/rustup \
    -e CARGO_TARGET_DIR="$GUEST_ROOT/target" \
    -e CARGO_BUILD_BUILD_DIR="$GUEST_ROOT/target" \
    -e PATH=/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    -w "$REPO" "$BUILD_IMAGE" bash -euc '
      export DEBIAN_FRONTEND=noninteractive
      apt-get update -qq >/dev/null
      apt-get install -y -qq gcc libc6-dev >/dev/null
      cargo test --locked --offline -p paneflow-server --test integration --no-run --message-format=json
    ' | read_test_artifacts
}

HOST_BINARY="$CACHE/target/debug/paneflow-server"
FIXTURE_BINARY="$CACHE/target/debug/paneflow-session-fixture"
test_binary() {
  local dir roots=()
  for dir in "$CACHE/target/debug/deps" "$CACHE/target/debug/build/paneflow-server"; do
    [ ! -d "$dir" ] || roots+=("$dir")
  done
  [ "${#roots[@]}" -gt 0 ] || return 0
  find "${roots[@]}" -type f -name "$1-*" -perm -u+x -printf '%T@ %p\n' | sort -rn | sed -n '1s/^[^ ]* //p'
}
declare -A TEST_BINARIES=()
if [ "$SKIP_BUILD" -eq 0 ]; then
  echo "identity-matrix: building the identity tests in $BUILD_IMAGE" >&2
  build > "$RUN/test-artifacts"
  while IFS=$'\t' read -r name path; do
    TEST_BINARIES[$name]="$CACHE/target/$path"
  done < "$RUN/test-artifacts"
fi
for name in "${TESTS[@]}"; do
  if [ "$SKIP_BUILD" -eq 1 ]; then
    TEST_BINARIES[$name]="$(test_binary "$name")"
  fi
  if [ ! -x "${TEST_BINARIES[$name]:-}" ]; then
    echo "identity-matrix: the $name test binary is missing under $CACHE/target; run without --skip-build" >&2
    exit 1
  fi
done
if [ ! -x "$HOST_BINARY" ] || [ ! -x "$FIXTURE_BINARY" ]; then
  echo "identity-matrix: the built binaries are missing under $CACHE/target; run without --skip-build" >&2
  exit 1
fi

ssh-keygen -q -t ed25519 -N "" -f "$RUN/key"
SSH_OPTS=(-i "$RUN/key" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=5 -o BatchMode=yes)

free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'
}

guest() {
  ssh "${SSH_OPTS[@]}" -p "$PORT" "$GUEST_USER@127.0.0.1" "$@"
}

cat >"$RUN/probe.sh" <<'EOF'
#!/bin/sh
field() {
  printf '%s=%s\n' "$1" "$(printf '%s' "$2" | tr '\n' ' ' | sed 's/  */ /g; s/ $//')"
}
tests="$1"
. /etc/os-release
field distribution "$PRETTY_NAME"
field kernel "$(uname -r)"
expected="$(uname -r | awk -F. '{ if ($1 > 6 || ($1 == 6 && $2 + 0 >= 5)) print "SO_PEERPIDFD"; else print "SO_PEERCRED" }')"
field expected_peer_source "$expected"
suite() {
  out="$(PANEFLOW_EXPECT_PEER_SOURCE="$expected" "$tests" linux_kernel_matrix:: --test-threads=1 --nocapture 2>&1)"
  field "${1}matrix_exit" "$?"
  field "${1}matrix" "$(printf '%s\n' "$out" | awk '/^kernel-matrix:|^test |test result/ { print } /panicked/ { print; getline; print }')"
  out="$("$tests" caller_identity:: --test-threads=1 2>&1)"
  field "${1}identity_exit" "$?"
  field "${1}identity" "$(printf '%s\n' "$out" | awk '/^test |test result/ { print } /panicked/ { print; getline; print }')"
}
field proc_mount "$(grep ' /proc proc ' /proc/mounts)"
suite ""
sudo mount -o remount,hidepid=2 /proc
field hidepid_proc_mount "$(grep ' /proc proc ' /proc/mounts)"
field hidepid_visible_root_processes "$(ps -e -o user= | grep -c '^root')"
suite hidepid_
sudo mount -o remount,hidepid=0 /proc
EOF

value() {
  sed -n "s/^$2=//p" "$1" | head -n 1
}

guest_user_data() {
  cat <<EOF
#cloud-config
users:
  - name: $GUEST_USER
    sudo: ALL=(ALL) NOPASSWD:ALL
    shell: /bin/sh
    ssh_authorized_keys:
      - $(cat "$RUN/key.pub")
runcmd:
  - |
      set -eu
      mkdir -p $GUEST_ROOT/target/debug/deps
      chown -R $GUEST_USER $GUEST_ROOT
      touch $GUEST_ROOT/ready
EOF
}

run_distro() {
  local distro="$1" url image overlay log report
  url="$(image_url "$distro")"
  image="$CACHE/images/$distro.qcow2"
  overlay="$RUN/$distro.qcow2"
  log="$OUT/$distro.console.log"
  report="$OUT/$distro.report"
  if [ ! -s "$image" ]; then
    echo "identity-matrix: downloading $url" >&2
    curl -fL --retry 3 --proto '=https' -o "$image.part" "$url" >&2
    mv "$image.part" "$image"
  fi
  qemu-img create -q -f qcow2 -F qcow2 -b "$image" "$overlay" 12G
  mkdir -p "$RUN/seed-$distro"
  guest_user_data "$distro" > "$RUN/seed-$distro/user-data"
  printf 'instance-id: paneflow-matrix-%s\nlocal-hostname: matrix\n' "$distro" >"$RUN/seed-$distro/meta-data"
  genisoimage -quiet -output "$RUN/seed-$distro.iso" -volid cidata -joliet -rock \
    "$RUN/seed-$distro/user-data" "$RUN/seed-$distro/meta-data"
  PORT="$(free_port)"
  qemu-system-x86_64 -enable-kvm -cpu host -m 3072 -smp 4 \
    -drive "file=$overlay,if=virtio" \
    -drive "file=$RUN/seed-$distro.iso,if=virtio,format=raw,readonly=on" \
    -nic "user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:$PORT-:22" \
    -display none -serial "file:$log" &
  QEMU_PID="$!"
  local deadline=$((SECONDS + 900))
  until guest test -e "$GUEST_ROOT/ready" 2>/dev/null; do
    if ! kill -0 "$QEMU_PID" 2>/dev/null || [ "$SECONDS" -ge "$deadline" ]; then
      echo "identity-matrix: $distro never became ready; see $log" >&2
      printf 'distribution=%s\nboot=failed\n' "$distro" >"$report"
      return 1
    fi
    sleep 5
  done
  local deps="$GUEST_ROOT/target/debug/deps" name
  scp -q "${SSH_OPTS[@]}" -P "$PORT" "$HOST_BINARY" "$GUEST_USER@127.0.0.1:$GUEST_ROOT/target/debug/paneflow-server"
  scp -q "${SSH_OPTS[@]}" -P "$PORT" "$FIXTURE_BINARY" "$GUEST_USER@127.0.0.1:$GUEST_ROOT/target/debug/paneflow-session-fixture"
  for name in "${TESTS[@]}"; do
    scp -q "${SSH_OPTS[@]}" -P "$PORT" "${TEST_BINARIES[$name]}" "$GUEST_USER@127.0.0.1:$deps/$name"
  done
  scp -q "${SSH_OPTS[@]}" -P "$PORT" "$RUN/probe.sh" "$GUEST_USER@127.0.0.1:$GUEST_ROOT/"
  guest sh "$GUEST_ROOT/probe.sh" "$deps/integration" >"$report" || true
  guest sudo poweroff >/dev/null 2>&1 || true
  local stop=$((SECONDS + 60))
  while kill -0 "$QEMU_PID" 2>/dev/null && [ "$SECONDS" -lt "$stop" ]; do
    sleep 1
  done
  kill "$QEMU_PID" 2>/dev/null || true
  wait "$QEMU_PID" 2>/dev/null || true
  QEMU_PID=""
  rm -f "$overlay"
}

passes() {
  local key
  for key in "${@:2}"; do
    if [ "$(value "$1" "$key")" != "0" ]; then
      echo "Fails"
      return
    fi
  done
  echo "Pass"
}

status=0
echo "| Distribution | Kernel | Expected peer source | Identity tests | Identity tests, \`/proc\` hidepid=2 |"
echo "|---|---|---|---|---|"
for distro in "${DISTROS[@]}"; do
  echo "identity-matrix: running $distro" >&2
  if ! run_distro "$distro"; then
    echo "| $distro | not booted | not run | not run | not run |"
    status=1
    continue
  fi
  report="$OUT/$distro.report"
  [ "$(passes "$report" matrix_exit identity_exit hidepid_matrix_exit hidepid_identity_exit)" = "Pass" ] || status=1
  echo "| $(value "$report" distribution) | $(value "$report" kernel) | $(value "$report" expected_peer_source) | $(passes "$report" matrix_exit identity_exit) | $(passes "$report" hidepid_matrix_exit hidepid_identity_exit) |"
done
echo "identity-matrix: full reports and console logs are in $OUT" >&2
exit "$status"
