#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
PROFILE_TEMPLATE="$ROOT/packaging/browser-runtime/apparmor.profile.in"
SYSTEM_DIR="/usr/lib/paneflow/browser-runtime"
SHARE_DIR="/usr/share/paneflow/browser-runtime"
PACKAGE="paneflow-browser-runtime"
MAINTAINER="Arthur Jean <arthur.jean@strivex.fr>"
HOMEPAGE="https://paneflow.dev"
DEB_DEPENDS="libnss3, libnspr4, libatk1.0-0, libatk-bridge2.0-0, libatspi2.0-0, libcups2, libdrm2, libgbm1, libxkbcommon0, libxcomposite1, libxdamage1, libxfixes3, libxrandr2, libxext6, libx11-6, libxcb1, libpango-1.0-0, libcairo2, libasound2, libdbus-1-3, libexpat1, libudev1, libglib2.0-0"
ARCHIVE=""
VERSION=""
TARGET=""
OUT=""
FORMATS="deb rpm"

usage() {
  cat <<'USAGE'
usage: package-browser-runtime.sh --archive <tar.zst> --version <semver> --target <triple> --out <dir>
                                  [--format deb|rpm|all]

Turns one signed browser runtime archive into system packages for Paneflow's
APT and RPM repository:

  <out>/paneflow-browser-runtime-<version>_<debversion>_<arch>.deb   the runtime
  <out>/paneflow-browser-runtime_<debversion>_<arch>.deb             depends on it
  <out>/paneflow-browser-runtime-<version>-<rpmversion>-1.<arch>.rpm the runtime
  <out>/paneflow-browser-runtime-<rpmversion>-1.<arch>.rpm           requires it

The runtime package installs the archive's files root-owned under
/usr/lib/paneflow/browser-runtime/<version>/ and, where AppArmor 4 is present,
loads a profile that grants user namespaces to the host of that directory only.
Packages of different versions install side by side. Every package is unpacked
again and compared with the archive; a difference fails before anything is
left in <out>.

examples:
  scripts/package-browser-runtime.sh --archive dist/paneflow-browser-runtime-0.2.0-x86_64-unknown-linux-gnu.tar.zst \
    --version 0.2.0 --target x86_64-unknown-linux-gnu --out dist/packages
USAGE
}

fail() {
  echo "package-browser-runtime: $*" >&2
  exit 1
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --archive) ARCHIVE="${2:-}"; shift 2 ;;
    --version) VERSION="${2:-}"; shift 2 ;;
    --target) TARGET="${2:-}"; shift 2 ;;
    --out) OUT="${2:-}"; shift 2 ;;
    --format)
      case "${2:-}" in
        deb) FORMATS="deb" ;;
        rpm) FORMATS="rpm" ;;
        all) FORMATS="deb rpm" ;;
        *) usage >&2; exit 2 ;;
      esac
      shift 2
      ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
  esac
done

[ -n "$ARCHIVE" ] && [ -n "$VERSION" ] && [ -n "$TARGET" ] && [ -n "$OUT" ] || { usage >&2; exit 2; }
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || fail "$VERSION is not a runtime version"
[ -f "$ARCHIVE" ] || fail "no archive at $ARCHIVE"
[ -f "$PROFILE_TEMPLATE" ] || fail "no AppArmor profile template at $PROFILE_TEMPLATE"
case "$TARGET" in
  x86_64-unknown-linux-gnu) DEB_ARCH=amd64; RPM_ARCH=x86_64 ;;
  aarch64-unknown-linux-gnu) DEB_ARCH=arm64; RPM_ARCH=aarch64 ;;
  *) fail "$TARGET is not a Linux runtime target" ;;
esac
for tool in tar zstd; do
  command -v "$tool" >/dev/null || fail "$tool is required"
done
DEB_VERSION="${VERSION/-/\~}"
RPM_VERSION="${VERSION/-/\~}"
NAME="$PACKAGE-$VERSION"
DIR="$SYSTEM_DIR/$VERSION"
PROFILE_NAME="$PACKAGE-$VERSION"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/archive" "$WORK/result"
tar -I zstd -xf "$ARCHIVE" -C "$WORK/archive"
mapfile -t tops < <(find "$WORK/archive" -mindepth 1 -maxdepth 1)
[ "${#tops[@]}" -eq 1 ] && [ -d "${tops[0]}" ] || fail "$ARCHIVE does not hold exactly one directory"
UNPACKED="${tops[0]}"
[ -f "$UNPACKED/runtime.json" ] || fail "$ARCHIVE has no runtime.json"
grep -q "\"runtime_version\": *\"$VERSION\"" "$UNPACKED/runtime.json" || fail "$ARCHIVE is not runtime version $VERSION"
grep -q "\"target\": *\"$TARGET\"" "$UNPACKED/runtime.json" || fail "$ARCHIVE is not built for $TARGET"
[ -x "$UNPACKED/paneflow-browser-host" ] || fail "$ARCHIVE has no executable paneflow-browser-host"
for format in $FORMATS; do
  case "$format" in
    deb) command -v dpkg-deb >/dev/null || fail "dpkg-deb is required to build the .deb packages" ;;
    rpm)
      for tool in rpmbuild rpm2cpio cpio rpm; do
        command -v "$tool" >/dev/null || fail "$tool is required to build the .rpm packages"
      done
      ;;
  esac
done


sed -e "s|@VERSION@|$VERSION|g" -e "s|@DIR@|$DIR|g" "$PROFILE_TEMPLATE" > "$WORK/apparmor-profile"

install_profile_script() {
  cat <<SCRIPT
SOURCE=$SHARE_DIR/$VERSION/apparmor-profile
PROFILE=/etc/apparmor.d/$PROFILE_NAME
if [ -f /etc/apparmor.d/abi/4.0 ]; then
    install -m 644 "\$SOURCE" "\$PROFILE"
    if command -v apparmor_parser >/dev/null 2>&1 && [ -d /sys/kernel/security/apparmor ]; then
        apparmor_parser -r -W "\$PROFILE" >/dev/null 2>&1 \\
            || echo "Paneflow: could not load \$PROFILE; it loads at the next boot" >&2
    fi
fi
SCRIPT
}

remove_profile_script() {
  cat <<SCRIPT
PROFILE=/etc/apparmor.d/$PROFILE_NAME
if [ -f "\$PROFILE" ]; then
    if command -v apparmor_parser >/dev/null 2>&1 && [ -d /sys/kernel/security/apparmor ]; then
        apparmor_parser -R "\$PROFILE" >/dev/null 2>&1 || true
    fi
    rm -f "\$PROFILE"
fi
SCRIPT
}

DESCRIPTION="Paneflow's browser engine $VERSION"
LONG_DESCRIPTION="The browser host and the Chromium Embedded Framework that Paneflow starts to show web pages, installed under $DIR."

tamper() {
  if [ -n "${PACKAGE_BROWSER_RUNTIME_TAMPER:-}" ]; then
    printf x >> "$1/$PACKAGE_BROWSER_RUNTIME_TAMPER"
  fi
}

compare_payload() {
  local label="$1" root="$2"
  if ! diff -r --no-dereference "$UNPACKED" "$root$DIR" > "$WORK/diff" 2>&1; then
    head -20 "$WORK/diff" >&2
    fail "$label does not carry the files of $ARCHIVE byte for byte"
  fi
  local extra
  extra="$(cd "$root" && find . -mindepth 1 \( -type f -o -type l \) | grep -v -e "^\.$DIR/" -e "^\.$SHARE_DIR/$VERSION/" || true)"
  [ -z "$extra" ] || fail "$label installs files outside $DIR and $SHARE_DIR/$VERSION: $extra"
}

build_deb() {
  local tree="$WORK/deb/runtime" meta="$WORK/deb/meta"
  mkdir -p "$tree/DEBIAN" "$tree$SYSTEM_DIR" "$tree$SHARE_DIR/$VERSION" "$meta/DEBIAN"
  cp -a "$UNPACKED" "$tree$DIR"
  tamper "$tree$DIR"
  install -m 644 "$WORK/apparmor-profile" "$tree$SHARE_DIR/$VERSION/apparmor-profile"
  local size
  size="$(du -sk --apparent-size "$tree" | cut -f1)"
  cat > "$tree/DEBIAN/control" <<CONTROL
Package: $NAME
Version: $DEB_VERSION
Architecture: $DEB_ARCH
Maintainer: $MAINTAINER
Installed-Size: $size
Depends: $DEB_DEPENDS
Section: web
Priority: optional
Homepage: $HOMEPAGE
Description: $DESCRIPTION
 $LONG_DESCRIPTION
CONTROL
  {
    echo '#!/bin/sh'
    echo 'set -e'
    echo 'if [ "$1" = configure ]; then'
    install_profile_script | sed 's/^/    /'
    echo 'fi'
    echo 'exit 0'
  } > "$tree/DEBIAN/postinst"
  {
    echo '#!/bin/sh'
    echo 'set -e'
    echo 'case "$1" in'
    echo 'remove|deconfigure)'
    remove_profile_script | sed 's/^/    /'
    echo '    ;;'
    echo 'esac'
    echo 'exit 0'
  } > "$tree/DEBIAN/prerm"
  {
    echo '#!/bin/sh'
    echo 'set -e'
    echo 'case "$1" in'
    echo 'remove|purge)'
    echo "    rm -f /etc/apparmor.d/$PROFILE_NAME"
    echo '    ;;'
    echo 'esac'
    echo 'exit 0'
  } > "$tree/DEBIAN/postrm"
  chmod 0755 "$tree/DEBIAN/postinst" "$tree/DEBIAN/prerm" "$tree/DEBIAN/postrm"
  local runtime_deb="$WORK/result/${NAME}_${DEB_VERSION}_${DEB_ARCH}.deb"
  dpkg-deb --root-owner-group -Zxz --build "$tree" "$runtime_deb" >/dev/null
  cat > "$meta/DEBIAN/control" <<CONTROL
Package: $PACKAGE
Version: $DEB_VERSION
Architecture: $DEB_ARCH
Maintainer: $MAINTAINER
Depends: $NAME (= $DEB_VERSION)
Section: web
Priority: optional
Homepage: $HOMEPAGE
Description: Paneflow's browser engine, newest version
 Depends on the newest runtime package, $NAME. Each runtime version is a
 package of its own, so a new one installs beside the one in use.
CONTROL
  dpkg-deb --root-owner-group --build "$meta" "$WORK/result/${PACKAGE}_${DEB_VERSION}_${DEB_ARCH}.deb" >/dev/null

  local check="$WORK/deb/check"
  mkdir -p "$check"
  dpkg-deb -x "$runtime_deb" "$check"
  compare_payload "$(basename "$runtime_deb")" "$check"
  if dpkg-deb -c "$runtime_deb" | awk '{print $2}' | grep -qv '^root/root$'; then
    fail "$(basename "$runtime_deb") holds a file not owned by root"
  fi
  [ "$(dpkg-deb -f "$runtime_deb" Package)" = "$NAME" ] || fail "the runtime .deb is not named $NAME"
}

build_rpm() {
  local top="$WORK/rpm" payload="$WORK/rpm/payload"
  mkdir -p "$top"/{BUILD,RPMS,SPECS,SRPMS,BUILDROOT} "$payload$SYSTEM_DIR" "$payload$SHARE_DIR/$VERSION"
  cp -a "$UNPACKED" "$payload$DIR"
  tamper "$payload$DIR"
  install -m 644 "$WORK/apparmor-profile" "$payload$SHARE_DIR/$VERSION/apparmor-profile"
  local bundled
  bundled="$(cd "$UNPACKED" && find . -maxdepth 1 -name '*.so*' -printf '%f\n' | sed -e 's/\.so.*$//' -e 's/[.+]/\\&/g' | paste -sd'|')"
  cat > "$top/SPECS/runtime.spec" <<SPEC
%global debug_package %{nil}
%global source_date_epoch_from_changelog 0
%global _build_id_links none
%global __spec_install_post %{nil}
%global __os_install_post %{nil}
%global _binary_payload w6T.xzdio
%global __requires_exclude ^(${bundled})\\.so
AutoProv: no

Name: $NAME
Version: $RPM_VERSION
Release: 1
Summary: $DESCRIPTION
License: GPL-3.0-or-later AND BSD-3-Clause
URL: $HOMEPAGE

%description
$LONG_DESCRIPTION

%package -n $PACKAGE
Summary: Paneflow's browser engine, newest version
Requires: $NAME = $RPM_VERSION-1

%description -n $PACKAGE
Requires the newest runtime package, $NAME. Each runtime version is a package
of its own, so a new one installs beside the one in use.

%install
mkdir -p %{buildroot}
cp -a $payload/. %{buildroot}/

%post
$(install_profile_script)

%preun
if [ "\$1" -eq 0 ]; then
$(remove_profile_script)
fi

%files
%defattr(-,root,root,-)
%dir /usr/lib/paneflow
%dir $SYSTEM_DIR
$DIR
%dir /usr/share/paneflow
%dir $SHARE_DIR
$SHARE_DIR/$VERSION

%files -n $PACKAGE
SPEC
  rpmbuild --quiet -bb --target "$RPM_ARCH" \
    --define "_topdir $top" \
    --define "_rpmdir $WORK/result" \
    --define "_build_name_fmt %%{NAME}-%%{VERSION}-%%{RELEASE}.%%{ARCH}.rpm" \
    "$top/SPECS/runtime.spec" >/dev/null
  local runtime_rpm="$WORK/result/$NAME-$RPM_VERSION-1.$RPM_ARCH.rpm"
  [ -f "$runtime_rpm" ] || fail "rpmbuild did not write $(basename "$runtime_rpm")"
  [ -f "$WORK/result/$PACKAGE-$RPM_VERSION-1.$RPM_ARCH.rpm" ] || fail "rpmbuild did not write the $PACKAGE package"
  local check="$WORK/rpm/check"
  mkdir -p "$check"
  (cd "$check" && rpm2cpio "$runtime_rpm" | cpio -idm --quiet)
  compare_payload "$(basename "$runtime_rpm")" "$check"
  if rpm -qp --qf '[%{FILEUSERNAME}:%{FILEGROUPNAME}\n]' "$runtime_rpm" 2>/dev/null | grep -qv '^root:root$'; then
    fail "$(basename "$runtime_rpm") holds a file not owned by root"
  fi
}

for format in $FORMATS; do
  "build_$format"
done
mkdir -p "$OUT"
for package in "$WORK/result"/*; do
  mv "$package" "$OUT/"
  echo "$(basename "$package"): $(stat -c %s "$OUT/$(basename "$package")") bytes"
done
