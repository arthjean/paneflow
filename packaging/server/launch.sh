#!/bin/sh
name=${0##*/}
if [ -e /usr/share/applications/paneflow.desktop ] && [ -x "/usr/bin/$name" ]; then
    exec "/usr/bin/$name" "$@"
fi
here=$(dirname "$(readlink -f "$0")")
exec "$here/bin/$name" "$@"
