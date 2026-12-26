#!/bin/sh
set -eu

BASE_URL=https://github.com/arthjean/paneflow/releases
PUBLIC_KEYS='@PANEFLOW_PUBLIC_KEYS@'
MODE=
CHECK=
VERSION=
REPLACES=any
WORK=
NEW=
APP=
APP_OLD=
MARKER=.paneflow-server-install
MARKER_TITLE='folder made by paneflow-server-install.sh'
WRITTEN='bin/paneflow bin/paneflow-server bin/paneflow-net-tailscale launch LICENSE THIRD_PARTY_NOTICES.md APP_THIRD_PARTY_NOTICES.md CRATE_LICENSES.md NET_TAILSCALE_LICENSES.txt'

usage() {
    cat <<'USAGE'
usage: paneflow-server-install.sh [--user | --package] [--check]
                                  [--version X.Y.Z] [--replaces X.Y.Z]
                                  [--base-url URL] [--public-key KEY]

Installs or updates the Paneflow server and the paneflow command line on a
Linux machine without a screen (x86_64 or arm64, glibc 2.35 or later).

  --user            Install in ~/.local/paneflow-server, for your account alone.
                    The default without administrator rights.
  --package         Install the deb or rpm package, for every account. Needs
                    root. The default for root when apt, dnf or zypper is there.
  --check           Say what would be installed, and change nothing.
  --version X.Y.Z   Install this version instead of the latest one.
  --replaces X.Y.Z  Stop when another version than this one is installed. An
                    empty value stands for no version.
  --base-url URL    Download from a copy of the releases page. It must serve
                    latest/download/<file> and download/vX.Y.Z/<file>.
  --public-key KEY  Trust this minisign public key instead of Paneflow's.

Every download is checked against its signature before anything changes. Run
the script again to update.
USAGE
}

say() { printf 'paneflow: %s\n' "$*"; }

fail() {
    printf 'paneflow: %s\n' "$1" >&2
    shift
    for line in "$@"; do printf '  %s\n' "$line" >&2; done
    exit 1
}

has() { command -v "$1" >/dev/null 2>&1; }

cleanup() {
    status=$?
    set +e
    trap - EXIT
    trap '' PIPE
    [ -z "$NEW" ] || [ ! -e "$NEW" ] || discard "$NEW"
    [ -z "$APP_OLD" ] || recover_old
    [ -z "$WORK" ] || rm -rf "$WORK"
    exit "$status"
}

value_of() {
    [ "$2" -ge 2 ] || { usage >&2; exit 2; }
}

read_arguments() {
    while [ "$#" -gt 0 ]; do
        case "$1" in
        --user) MODE=user ;;
        --package) MODE=package ;;
        --check) CHECK=yes ;;
        --version) value_of "$1" "$#"; VERSION=${2#v}; shift ;;
        --replaces) value_of "$1" "$#"; REPLACES=$2; shift ;;
        --base-url) value_of "$1" "$#"; BASE_URL=${2%/}; shift ;;
        --public-key) value_of "$1" "$#"; PUBLIC_KEYS=$2; shift ;;
        -h | --help) usage; exit 0 ;;
        *) printf 'paneflow: unknown option %s\n' "$1" >&2; usage >&2; exit 2 ;;
        esac
        shift
    done
    case "$PUBLIC_KEYS" in
    @*) fail "this copy of the script holds no public key, so it cannot check a download." \
        "Download paneflow-server-install.sh from a release, or pass --public-key." ;;
    esac
    [ -z "$VERSION" ] || require_version "$VERSION"
}

require_version() {
    case "$1" in
    *[!0-9A-Za-z.-]*) fail "'$1' is not a version such as 0.21.0." ;;
    esac
    printf '%s\n' "$1" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.]+)?' ||
        fail "'$1' is not a version such as 0.21.0."
}

read_machine() {
    system=$(uname -s)
    [ "$system" = Linux ] || fail "this script installs the server on Linux, not on $system."
    machine=$(uname -m)
    case "$machine" in
    x86_64 | amd64) ARCH=amd64 ;;
    aarch64 | arm64) ARCH=arm64 ;;
    *) fail "there is no Paneflow server for $machine, only for x86_64 and arm64." ;;
    esac
    [ "$(getconf LONG_BIT 2>/dev/null || echo 64)" = 64 ] ||
        fail "this system runs 32-bit programs, and the Paneflow server is a 64-bit one."
    glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null | sed 's/^glibc //') || glibc=
    [ -n "$glibc" ] || fail "this system does not use glibc, which the Paneflow server needs."
    [ "$(printf '2.35\n%s\n' "$glibc" | sort -V | head -n 1)" = 2.35 ] ||
        fail "this system has glibc $glibc, and the Paneflow server needs 2.35 or later."
}

read_mode() {
    if has apt-get && has dpkg; then MANAGER=apt
    elif has dnf && has rpm; then MANAGER=dnf
    elif has zypper && has rpm; then MANAGER=zypper
    else MANAGER=
    fi
    if [ -z "$MODE" ]; then
        if [ "$(id -u)" = 0 ] && [ -n "$MANAGER" ]; then MODE=package; else MODE=user; fi
    fi
    if [ "$MODE" = package ]; then
        [ -n "$MANAGER" ] || fail "--package needs apt, dnf or zypper. Use --user on this system."
        [ -n "$CHECK" ] || [ "$(id -u)" = 0 ] || fail "--package needs root: run this script with sudo, or use --user."
        case "$MANAGER" in apt) FORMAT=deb ;; *) FORMAT=rpm ;; esac
    else
        FORMAT=tar.gz
    fi
}

require_tools() {
    missing=
    has curl || has wget || missing="$missing curl"
    has openssl || missing="$missing openssl"
    if [ "$MODE" = user ]; then
        has tar || missing="$missing tar"
        has gzip || missing="$missing gzip"
    fi
    if [ -n "$missing" ]; then
        case "$MANAGER" in
        apt) command="apt-get update && apt-get install -y ca-certificates$missing" ;;
        dnf) command="dnf install -y$missing" ;;
        zypper) command="zypper install -y$missing" ;;
        *) command= ;;
        esac
        fail "these programs are missing:$missing. Nothing was changed." \
            ${command:+"As root, run: $command"}
    fi
    openssl pkeyutl -help 2>&1 | grep -q -- -rawin ||
        fail "checking a signature needs OpenSSL 3, and this system has $(openssl version)."
}

package_version() {
    if [ -z "$MANAGER" ]; then
        return
    elif [ "$MANAGER" = apt ]; then
        dpkg-query -W -f='${db:Status-Status} ${Version}\n' "$1" 2>/dev/null | sed -n 's/^installed //p'
    else
        rpm -q --qf '%{VERSION}\n' "$1" 2>/dev/null | grep -v 'not installed' || true
    fi | sed -e 's/-[0-9]*$//' -e 's/~/-/'
}

report() {
    printf 'owner=%s\nprogram=%s\ninstalled=%s\nversion=%s\naction=%s\n' "$@"
    exit 0
}

report_other_owner() {
    [ -n "$CHECK" ] || return 0
    report "$1" "$2" "$("$2" --version 2>/dev/null | sed -n '1s/^paneflow //p')" "" none
}

refuse_beside_the_application() {
    application=
    program=/usr/bin/paneflow
    if [ -e /usr/share/applications/paneflow.desktop ] && [ -x /usr/bin/paneflow ]; then
        application=/usr/bin/paneflow
    elif [ -e "${HOME:-}/.local/paneflow.app" ]; then
        application="$HOME/.local/paneflow.app"
        program="$application/bin/paneflow"
    fi
    [ -z "$application" ] || report_other_owner application "$program"
    [ -z "$application" ] ||
        fail "the Paneflow application is installed in $application. It already holds the server. Nothing was changed." \
            "To update it, update the application."
    [ -z "$(package_version paneflow-server)" ] || {
        report_other_owner package /usr/bin/paneflow
        fail "the paneflow-server package is installed for every account. Nothing was changed." \
            "To update it, run this script as root, or use $MANAGER."
    }
}

source_is_missing() {
    case "$MANAGER" in
    apt) [ ! -s /usr/share/keyrings/paneflow-archive.asc ] || [ ! -e /etc/apt/sources.list.d/paneflow.list ] ;;
    dnf) [ ! -e /etc/yum.repos.d/paneflow.repo ] ;;
    zypper) [ ! -e /etc/zypp/repos.d/paneflow.repo ] ;;
    esac
}

is_own_folder() { [ -d "$1" ] && [ ! -L "$1" ] && [ -O "$1" ]; }

has_marker() {
    is_own_folder "$1" && is_own_folder "${1%/*}" &&
        [ -f "$1/$MARKER" ] && [ ! -L "$1/$MARKER" ] &&
        [ "$(sed -n 1p "$1/$MARKER")" = "$MARKER_TITLE" ]
}

is_disposable() { has_marker "$1" && [ "$(sed -n 2p "$1/$MARKER")" = "${1##*/}" ]; }

write_marker() {
    if [ -e "$1" ] || [ -L "$1" ]; then return 1; fi
    (set -C; printf '%s\n%s\n' "$MARKER_TITLE" "$2" > "$1") 2>/dev/null
}

allow_removal_as() {
    write_marker "$NEW/$MARKER.part" "$2" ||
        fail "$NEW/$MARKER.part is in the way. Nothing was changed."
    mv -f "$NEW/$MARKER.part" "$1/$MARKER"
}

discard() {
    if ! is_disposable "$1"; then
        say "$1 was left as it is: this script cannot tell that it made it."
        return
    fi
    for path in $WRITTEN "$MARKER.part"; do
        case "$path" in
        bin/*) [ ! -L "$1/bin" ] || path=bin ;;
        esac
        if [ -L "$1/$path" ] || [ -f "$1/$path" ]; then rm -f "$1/$path"; fi
    done
    [ ! -d "$1/bin" ] || rmdir "$1/bin" 2>/dev/null || true
    rm -f "$1/$MARKER"
    rmdir "$1" 2>/dev/null ||
        say "$1 was left: it holds files this script did not write."
}

recover_old() {
    if [ ! -e "$APP" ] && is_disposable "$APP_OLD"; then mv "$APP_OLD" "$APP"; fi
}

read_installed() {
    if [ "$MODE" = package ]; then
        [ -z "$(package_version paneflow)" ] ||
            fail "the paneflow package is installed. It already holds the server, and the two cannot be installed together. Nothing was changed." \
                "To update it, use $MANAGER."
        if [ -n "$CHECK" ] && [ -e "${HOME:-}/.local/paneflow-server" ]; then
            fail "the Paneflow server is already installed for this account alone, in $HOME/.local/paneflow-server. Nothing was changed." \
                "To update it, leave out --package."
        fi
        INSTALLED=$(package_version paneflow-server)
        return
    fi
    refuse_beside_the_application
    [ -n "${HOME:-}" ] && [ -d "$HOME" ] || fail "HOME names no folder to install in."
    APP="$HOME/.local"
    [ ! -d "$APP" ] || APP=$(cd "$APP" && pwd -P)
    APP="$APP/paneflow-server"
    BIN="$HOME/.local/bin"
    for name in paneflow paneflow-server; do
        link="$BIN/$name"
        if [ -e "$link" ] || [ -L "$link" ]; then
            [ "$(readlink "$link" || true)" = "$APP/launch" ] ||
                fail "$link belongs to another installation of Paneflow. Nothing was changed." \
                    "Update that one, or remove it first."
        fi
    done
    if { [ -e "$APP" ] || [ -L "$APP" ]; } && ! has_marker "$APP"; then
        fail "this script did not make $APP. Nothing was changed." "Move that folder away first."
    fi
    INSTALLED=
    for home in "$APP" "$APP.old"; do
        if [ -z "$INSTALLED" ] && has_marker "$home" && [ -x "$home/bin/paneflow" ]; then
            INSTALLED=$("$home/bin/paneflow" --version | sed 's/^paneflow //') || INSTALLED=
        fi
    done
}

fetch() {
    protocols=
    case "$1" in https://*) protocols='=https' ;; esac
    if has curl; then
        curl -fsSL --retry 3 --connect-timeout 20 ${protocols:+--proto "$protocols"} -o "$2" "$1"
    else
        wget -q -T 20 -O "$2" "$1"
    fi || fail "cannot download $1. Nothing was changed."
}

hex() { od -An -v -tx1 | tr -d ' \n'; }

refuse_signature() { fail "the signature of $1 is not valid: $2. Nothing was changed."; }

check_ed25519() {
    openssl pkeyutl -verify -pubin -inkey "$WORK/key.der" -keyform DER -rawin \
        -in "$1" -sigfile "$2" >/dev/null 2>&1
}

verify() {
    checked=$1
    name=$2
    comment=$(sed -n '3s/^trusted comment: //p' "$checked.minisig")
    sed -n 2p "$checked.minisig" | tr -d '\r\n' | openssl base64 -d -A > "$WORK/signature"
    sed -n 4p "$checked.minisig" | tr -d '\r\n' | openssl base64 -d -A > "$WORK/global"
    if [ "$(wc -c < "$WORK/signature")" -ne 74 ] || [ "$(wc -c < "$WORK/global")" -ne 64 ] ||
        [ "$(head -c 2 "$WORK/signature")" != ED ]; then
        refuse_signature "$name" "it is not a minisign signature"
    fi
    signer=$(head -c 10 "$WORK/signature" | tail -c 8 | hex)
    tail -c 64 "$WORK/signature" > "$WORK/content"
    openssl dgst -blake2b512 -binary "$checked" > "$WORK/digest"
    { cat "$WORK/content"; printf '%s' "$comment"; } > "$WORK/commented"
    for key in $PUBLIC_KEYS; do
        printf '%s' "$key" | openssl base64 -d -A > "$WORK/key"
        if [ "$(wc -c < "$WORK/key")" -ne 42 ] || [ "$(head -c 2 "$WORK/key")" != Ed ]; then
            fail "'$key' is not a minisign public key. Nothing was changed."
        fi
        [ "$(head -c 10 "$WORK/key" | tail -c 8 | hex)" = "$signer" ] || continue
        { printf '\060\052\060\005\006\003\053\145\160\003\041\000'; tail -c 32 "$WORK/key"; } > "$WORK/key.der"
        check_ed25519 "$WORK/digest" "$WORK/content" ||
            refuse_signature "$name" "the file is not the one that was signed"
        check_ed25519 "$WORK/commented" "$WORK/global" ||
            refuse_signature "$name" "its comment was changed"
        [ "$comment" = "paneflow release artifact $name" ] ||
            refuse_signature "$name" "it was made for '$comment'"
        return 0
    done
    refuse_signature "$name" "it was made with a key this script does not trust"
}

download() {
    fetch "$BASE_URL/$1/$2" "$WORK/$2"
    fetch "$BASE_URL/$1/$2.minisig" "$WORK/$2.minisig"
    verify "$WORK/$2" "$2"
}

newest() { printf '%s\n%s\n' "$1" "$2" | tr - '~' | sort -V | tail -n 1 | tr '~' -; }

choose_version() {
    ASKED=$VERSION
    if [ -z "$VERSION" ]; then
        download latest/download paneflow-server-latest.txt
        VERSION=$(cat "$WORK/paneflow-server-latest.txt")
        require_version "$VERSION"
    fi
    OLDER=
    if [ -n "$INSTALLED" ] && [ "$INSTALLED" != "$VERSION" ] &&
        [ "$(newest "$INSTALLED" "$VERSION")" = "$INSTALLED" ]; then
        if [ -z "$ASKED" ]; then
            [ -z "$CHECK" ] || report_this "$INSTALLED" none
            say "Paneflow server $INSTALLED is installed, and the latest release is $VERSION. Nothing was changed."
            exit 0
        fi
        OLDER=yes
    fi
}

report_this() {
    if [ "$MODE" = package ]; then report package /usr/bin/paneflow "$INSTALLED" "$1" "$2"; fi
    report account "$BIN/paneflow" "$INSTALLED" "$1" "$2"
}

only_one_at_a_time() {
    has flock || return 0
    if [ "$MODE" = user ]; then exec 9<"${HOME:-/}"; else exec 9</root; fi
    flock -w 120 9 || fail "another installation of the Paneflow server is still running. Nothing was changed."
}

install_package() {
    chmod 755 "$WORK"
    say "installing the package with $MANAGER."
    trap '' HUP INT PIPE
    run_the_manager "$1" > "$WORK/log" 2>&1 </dev/null 9<&- || { cat "$WORK/log" >&2; exit 1; }
    [ "$(package_version paneflow-server)" = "$VERSION" ] ||
        fail "$MANAGER did not install Paneflow server $VERSION."
}

run_the_manager() {
    case "$MANAGER" in
    apt)
        DEBIAN_FRONTEND=noninteractive apt-get -o DPkg::Lock::Timeout=120 -o Dpkg::Use-Pty=0 install -y --no-install-recommends \
            ${OLDER:+--allow-downgrades} ${REPAIR:+--reinstall} "$1"
        ;;
    dnf)
        if [ -n "$OLDER" ]; then dnf downgrade -y "$1"
        elif [ -n "$REPAIR" ]; then dnf reinstall -y "$1"
        else dnf install -y "$1"
        fi
        ;;
    zypper)
        zypper --non-interactive --no-gpg-checks install --allow-unsigned-rpm \
            ${OLDER:+--oldpackage} ${REPAIR:+--force} "$1"
        ;;
    esac
}

install_for_user() {
    mkdir -p "$BIN"
    APP_OLD="$APP.old"
    recover_old
    NEW=$(mktemp -d "$APP.new.XXXXXX")
    write_marker "$NEW/$MARKER" "${NEW##*/}" || fail "cannot write in $NEW. Nothing was changed."
    chmod 755 "$NEW"
    tar -xzf "$1" -C "$NEW" --strip-components=1 --no-same-owner
    found=$("$NEW/bin/paneflow" --version) || fail "the downloaded paneflow does not run here."
    [ "$found" = "paneflow $VERSION" ] ||
        fail "the archive holds '$found', not Paneflow $VERSION."
    [ -x "$NEW/launch" ] || fail "the archive holds no launch script. Nothing was changed."
    if [ ! -e "$APP" ]; then
        mv "$NEW" "$APP"
    else
        allow_removal_as "$APP" "${NEW##*/}"
        if ! "$NEW/bin/paneflow" server exchange "$NEW" "$APP" 2>/dev/null; then
            [ ! -e "$APP_OLD" ] || [ -L "$APP_OLD" ] || ! is_disposable "$APP_OLD" || discard "$APP_OLD"
            if [ -e "$APP_OLD" ] || [ -L "$APP_OLD" ]; then
                fail "$APP_OLD is in the way, and this script did not make it. Nothing was changed."
            fi
            allow_removal_as "$APP" "${APP_OLD##*/}"
            mv "$APP" "$APP_OLD"
            mv "$NEW" "$APP"
        fi
    fi
    remove_leftovers
    NEW=
    link_commands
}

remove_leftovers() {
    for folder in "$APP".new.* "$APP.old"; do
        if [ -e "$folder" ] || [ -L "$folder" ]; then discard "$folder"; fi
    done
}

link_commands() {
    mkdir -p "$BIN"
    for name in paneflow paneflow-server; do
        ln -sfn "$APP/launch" "$BIN/$name"
    done
}

next_steps() {
    if [ -n "$INSTALLED" ]; then
        say "a server that is already running keeps its version until it restarts."
        return
    fi
    if [ "$MODE" = user ]; then
        case ":$PATH:" in
        *":$BIN:"*) ;;
        *) say "$BIN is not in your PATH. Add it to your shell profile." ;;
        esac
    fi
    say "run 'paneflow server install' to start the server with this machine."
}

main() {
    read_arguments "$@"
    read_machine
    read_mode
    require_tools
    [ -n "$CHECK" ] || only_one_at_a_time
    read_installed
    WORK=$(mktemp -d)
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM HUP PIPE
    choose_version
    case "$REPLACES" in
    any | "$INSTALLED") ;;
    *) [ -z "$INSTALLED" ] || [ "$INSTALLED" = "$VERSION" ] ||
        fail "Paneflow server $INSTALLED was installed in the meantime. Nothing was changed." ;;
    esac
    REPAIR=
    if [ "$INSTALLED" = "$VERSION" ] && [ "$MODE" = package ] && source_is_missing; then
        REPAIR=yes
        [ -n "$CHECK" ] || say "the package source of Paneflow is missing, so the package is installed again to restore it."
    elif [ "$INSTALLED" = "$VERSION" ] && { [ "$MODE" = package ] || [ -e "$APP" ]; }; then
        [ -z "$CHECK" ] || report_this "$VERSION" none
        if [ "$MODE" = user ]; then
            remove_leftovers
            link_commands
        fi
        say "Paneflow server $VERSION is already installed."
        exit 0
    fi
    file="paneflow-server-$VERSION-linux-$ARCH.$FORMAT"
    if [ -n "$CHECK" ]; then
        fetch "$BASE_URL/download/v$VERSION/$file.minisig" "$WORK/$file.minisig"
        report_this "$VERSION" install
    fi
    download "download/v$VERSION" "$file"
    say "the signature of $file is valid."
    if [ "$MODE" = package ]; then
        install_package "$WORK/$file"
    else
        install_for_user "$WORK/$file"
    fi
    if [ -n "$REPAIR" ]; then
        say "the package source of Paneflow is restored."
        return
    fi
    say "Paneflow server $VERSION is installed${INSTALLED:+, instead of $INSTALLED}."
    next_steps
}

main "$@"
