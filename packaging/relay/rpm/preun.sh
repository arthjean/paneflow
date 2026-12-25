#!/bin/sh

set -e

if [ "$1" = "0" ]; then
    if [ -d /run/systemd/system ]; then
        systemctl disable --now paneflow-relay.service || true
    fi
    if [ ! -e /usr/bin/paneflow-server ]; then
        rm -f /etc/yum.repos.d/paneflow.repo
        rm -f /etc/zypp/repos.d/paneflow.repo
    fi
fi

exit 0
