#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: smoke-linux-server.sh <ubuntu|debian|fedora> <version> <asset-directory>" >&2
  echo "  installs the server and the relay of <asset-directory> with paneflow-server-install.sh and with the package" >&2
  echo "  manager, as root in a throwaway container without a graphics library, and checks that they run;" >&2
  echo "  ci-retry-network.sh and minisign-with-openssl.sh must sit next to this script" >&2
  exit 2
fi

DISTRO="$1"
VERSION="${2#v}"
ASSETS="$(cd "$3" && pwd -P)"
SCRIPTS="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
RETRY=(bash "$SCRIPTS/ci-retry-network.sh")
export DEBIAN_FRONTEND=noninteractive

case "$DISTRO" in
  ubuntu | debian) FORMAT=deb ;;
  fedora) FORMAT=rpm ;;
  *)
    echo "::error::unknown distribution '$DISTRO' (expected ubuntu, debian or fedora)" >&2
    exit 2
    ;;
esac
case "$(uname -m)" in
  x86_64) ARCH=x86_64; PACKAGE_ARCH=amd64 ;;
  aarch64) ARCH=aarch64; PACKAGE_ARCH=arm64 ;;
  *) echo "::error::no Paneflow package for $(uname -m)" >&2; exit 2 ;;
esac

WORK="$(mktemp -d)"
chmod 755 "$WORK"
trap 'rm -rf "$WORK"' EXIT
SITE="$WORK/site"
SERVER="paneflow-server-$VERSION-linux-$PACKAGE_ARCH"
RELAY="paneflow-relay-$VERSION-linux-$PACKAGE_ARCH"

stage() { echo "== $*"; }

die() {
  echo "::error::$*"
  exit 1
}

expect_refusal() {
  local pattern="$1" output
  shift
  if output="$("$@" 2>&1)"; then
    die "expected a refusal matching '$pattern', got success: $output"
  fi
  grep -Eq -- "$pattern" <<< "$output" || die "expected a refusal matching '$pattern', got: $output"
  echo "$output"
}

expect_output() {
  local pattern="$1" output
  shift
  output="$("$@" 2>&1)" || die "$* failed: $output"
  grep -Eq -- "$pattern" <<< "$output" || die "expected output matching '$pattern', got: $output"
  echo "$output"
}

install_server() {
  sh "$SITE/latest/download/paneflow-server-install.sh" \
    --base-url "file://$SITE" --public-key "$(cat "$WORK/keys/public")"
}

install_file() {
  if [ "$FORMAT" = deb ]; then
    "${RETRY[@]}" apt-get install -y --no-install-recommends "$1"
  else
    "${RETRY[@]}" dnf install -y "$1"
  fi
}

remove_package() {
  if [ "$FORMAT" = deb ]; then apt-get purge -y "$1"; else dnf remove -y "$1"; fi
}

no_server_yet() {
  local path
  for path in /usr/bin/paneflow /usr/bin/paneflow-server /usr/bin/paneflow-net-tailscale /etc/apt/sources.list.d/paneflow.list /etc/yum.repos.d/paneflow.repo; do
    [ ! -e "$path" ] || die "$path exists, and nothing should be installed"
  done
}

server_answers() {
  local home="$1" team="$1/team"
  expect_output "^paneflow $VERSION$" paneflow --version
  expect_output '"pane_count": 0' paneflow ls
  mkdir -p "$team"
  {
    echo '#!/bin/sh'
    echo 'exec > "$0.part" 2>&1'
    echo 'command -v tmux'
    echo 'tmux -V'
    echo "tmux split-window -t \"\$TMUX_PANE\" -h -P -F '#{pane_id}' -- 'touch $team/teammate; sleep 60'"
    echo 'mv "$0.part" "$0.done"'
  } > "$team/claude"
  chmod +x "$team/claude"
  paneflow new --cwd "$team"
  paneflow api call surface.split --args "{
    \"direction\": \"vertical\",
    \"cwd\": \"$team\",
    \"command\": \"PATH=\\\"$home/.paneflow/bin/tmux-compat:\$PATH\\\" $team/claude\",
    \"env\": {\"PANEFLOW_TMUX_TEAM\": \"smoke\", \"TMUX\": \"paneflow-tmux-compat,0,0\", \"TMUX_PANE\": \"%0\"}
  }"
  for _ in $(seq 1 120); do
    if [ -e "$team/claude.done" ] && [ -e "$team/teammate" ]; then break; fi
    sleep 0.5
  done
  [ -e "$team/teammate" ] || die "the leader of a Claude team opened no teammate: $(cat "$team"/claude.* 2>&1)"
  expect_output "^$home/.paneflow/bin/tmux-compat/tmux$" cat "$team/claude.done"
  expect_output '"pane_count": 3' paneflow ls
  paneflow server stop --yes
}

stage "Install what the script needs, and no graphics library"
if [ "$FORMAT" = deb ]; then
  "${RETRY[@]}" apt-get update -qq
  "${RETRY[@]}" apt-get install -y --no-install-recommends ca-certificates curl openssl
else
  "${RETRY[@]}" dnf install -y --setopt=install_weak_deps=False curl openssl tar gzip util-linux
fi
graphics="$(ldconfig -p | grep -E 'lib(wayland|X11|xcb|xkbcommon|vulkan|GL|EGL|fontconfig|freetype)' || true)"
[ -z "$graphics" ] || die "this container has graphics libraries: $graphics"

stage "Serve the assets as a release does, signed with a throwaway key"
bash "$SCRIPTS/minisign-with-openssl.sh" new "$WORK/keys"
bash "$SCRIPTS/minisign-with-openssl.sh" new "$WORK/other-keys"
mkdir -p "$SITE/latest/download" "$SITE/download/v$VERSION"
cp "$ASSETS/paneflow-server-install.sh" "$ASSETS/paneflow-server-latest.txt" "$SITE/latest/download/"
cp "$ASSETS/$SERVER".* "$ASSETS/$RELAY".* "$SITE/download/v$VERSION/"
for file in "$SITE/latest/download/paneflow-server-latest.txt" "$SITE/download/v$VERSION"/*.{deb,rpm,tar.gz}; do
  bash "$SCRIPTS/minisign-with-openssl.sh" sign "$WORK/keys" "$file"
done
chmod -R a+rX "$SITE" "$WORK/keys"
chmod 600 "$WORK/keys/secret.pem"

stage "Refuse an unknown architecture and a wrong signature, and change nothing"
mkdir -p "$WORK/fake"
printf '#!/bin/sh\nif [ "$1" = -m ]; then echo riscv64; else echo Linux; fi\n' > "$WORK/fake/uname"
chmod +x "$WORK/fake/uname"
PATH="$WORK/fake:$PATH" expect_refusal "no Paneflow server for riscv64" install_server
no_server_yet
expect_refusal "a key this script does not trust" \
  sh "$SITE/latest/download/paneflow-server-install.sh" --base-url "file://$SITE" --public-key "$(cat "$WORK/other-keys/public")"
no_server_yet
cp "$SITE/download/v$VERSION/$SERVER.$FORMAT" "$WORK/genuine"
printf 'x' >> "$SITE/download/v$VERSION/$SERVER.$FORMAT"
expect_refusal "the file is not the one that was signed" install_server
no_server_yet
cp "$WORK/genuine" "$SITE/download/v$VERSION/$SERVER.$FORMAT"

stage "Install the package with the script"
install_server
server_answers "$HOME"
if [ "$FORMAT" = deb ]; then
  test -s /usr/share/doc/paneflow-server/copyright || grep -q '/usr/share/doc' -r /etc/dpkg/dpkg.cfg.d
  dpkg-deb -c "$SITE/download/v$VERSION/$SERVER.deb" | grep '/usr/share/doc/paneflow-server/CRATE_LICENSES.md'
  dpkg-deb -c "$SITE/download/v$VERSION/$SERVER.deb" | grep '/usr/bin/paneflow-net-tailscale$'
  dpkg-deb -c "$SITE/download/v$VERSION/$SERVER.deb" | grep '/usr/share/doc/paneflow-server/NET_TAILSCALE_LICENSES.txt$'
  grep -q 'pkg.paneflow.dev/apt stable main' /etc/apt/sources.list.d/paneflow.list
else
  rpm -qlp "$SITE/download/v$VERSION/$SERVER.rpm" | grep -Fx /usr/share/doc/paneflow-server/CRATE_LICENSES.md
  rpm -qlp "$SITE/download/v$VERSION/$SERVER.rpm" | grep -Fx /usr/bin/paneflow-net-tailscale
  rpm -qlp "$SITE/download/v$VERSION/$SERVER.rpm" | grep -Fx /usr/share/doc/paneflow-server/NET_TAILSCALE_LICENSES.txt
  grep -Fq 'baseurl=https://pkg.paneflow.dev/rpm' /etc/yum.repos.d/paneflow.repo
fi
tests="$(find / -xdev -path /proc -prune -o -path '*paneflow*' -name '*fixture*' -print)"
[ -z "$tests" ] || die "a test program is installed: $tests"

stage "A second run finds the same version"
expect_output "already installed" install_server

stage "A run restores the package source and its key"
if [ "$FORMAT" = deb ]; then
  rm /etc/apt/sources.list.d/paneflow.list /usr/share/keyrings/paneflow-archive.asc
else
  rm /etc/yum.repos.d/paneflow.repo
fi
expect_output "the package source of Paneflow is restored" install_server
if [ "$FORMAT" = deb ]; then
  test -s /etc/apt/sources.list.d/paneflow.list && test -s /usr/share/keyrings/paneflow-archive.asc
else
  test -s /etc/yum.repos.d/paneflow.repo
fi
expect_output "already installed" install_server

stage "The full package does not overwrite the server"
before="$(sha256sum /usr/bin/paneflow /usr/bin/paneflow-server)"
if [ "$FORMAT" = deb ]; then
  expect_refusal "conflicts with paneflow|conflicting packages" dpkg -i "$ASSETS/paneflow-$VERSION-$ARCH.deb"
else
  expect_refusal "conflicts with" rpm -i --nodigest --nosignature "$ASSETS/paneflow-$VERSION-$ARCH.rpm"
fi
[ "$(sha256sum /usr/bin/paneflow /usr/bin/paneflow-server)" = "$before" ] || die "the full package changed the server"

stage "Install the relay next to the server, then remove both"
install_file "$SITE/download/v$VERSION/$RELAY.$FORMAT"
expect_output "^paneflow-relay $VERSION$" paneflow-relay --version
getent passwd paneflow-relay
test -f /usr/lib/systemd/system/paneflow-relay.service
remove_package paneflow-server
[ ! -e /usr/bin/paneflow ] || die "removing the server left /usr/bin/paneflow"
if [ "$FORMAT" = deb ]; then
  grep -q 'signed-by=/usr/share/keyrings/paneflow-relay-archive.asc' /etc/apt/sources.list.d/paneflow.list
else
  test -f /etc/yum.repos.d/paneflow.repo
fi
remove_package paneflow-relay
[ ! -e /usr/bin/paneflow-relay ] || die "removing the relay left /usr/bin/paneflow-relay"
no_server_yet

stage "Install for one account, without administrator rights"
useradd --create-home --shell /bin/bash visitor
cp "$ASSETS/paneflow-server-install.sh" /home/visitor/install.sh
declare -f die expect_output server_answers > /home/visitor/checks.sh
chmod 644 /home/visitor/install.sh /home/visitor/checks.sh
as_visitor() { runuser -u visitor -- env -i HOME=/home/visitor USER=visitor PATH="/home/visitor/.local/bin:/usr/bin:/bin" "$@"; }
visitor_install=(as_visitor sh /home/visitor/install.sh --base-url "file://$SITE" --public-key "$(cat "$WORK/keys/public")")
"${visitor_install[@]}"
written="$(sed -n "s/^WRITTEN='\(.*\)'$/\1/p" /home/visitor/install.sh | tr ' ' '\n' | sort)"
[ "$written" = "$(cd /home/visitor/.local/paneflow-server && find . -type f ! -name '.paneflow-server-install' | sed 's,^\./,,' | sort)" ] ||
  die "the install script does not name every file it installs"
as_visitor VERSION="$VERSION" bash -euo pipefail -c '. ~/checks.sh; server_answers "$HOME"'
expect_output "already installed" "${visitor_install[@]}"
no_server_yet

stage "The full package takes the command of the account back"
FULL="$ASSETS/paneflow-$VERSION-$ARCH.$FORMAT"
expect_output "^Usage: paneflow" as_visitor sh -c 'paneflow || true'
if [ "$FORMAT" = deb ]; then dpkg --unpack --force-depends "$FULL"; else rpm -i --nodeps --noscripts --nosignature "$FULL"; fi
expect_output "error while loading shared libraries" as_visitor sh -c 'paneflow || true'
expect_refusal "the Paneflow application is installed in /usr/bin/paneflow" "${visitor_install[@]}"
if [ "$FORMAT" = deb ]; then dpkg --purge --force-depends paneflow; else rpm -e --noscripts paneflow; fi
rm -f /etc/apt/sources.list.d/paneflow.list /etc/yum.repos.d/paneflow.repo
expect_output "^Usage: paneflow" as_visitor sh -c 'paneflow || true'

stage "The full archive takes the command of the account back"
mkdir "$WORK/full"
tar -xzf "$ASSETS/paneflow-$VERSION-$ARCH.tar.gz" -C "$WORK/full"
chmod -R a+rX "$WORK/full"
as_visitor bash "$WORK/full/paneflow.app/install.sh"
expect_output "error while loading shared libraries" as_visitor sh -c 'paneflow || true'
expect_refusal "the Paneflow application is installed in /home/visitor/.local/paneflow.app" "${visitor_install[@]}"

echo "$DISTRO server smoke passed for paneflow $VERSION ($PACKAGE_ARCH)"
