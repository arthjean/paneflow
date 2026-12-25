#!/bin/sh

set -e

systemd-sysusers /usr/lib/sysusers.d/paneflow-relay.conf
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload
    if [ "$1" -gt 1 ]; then
        systemctl try-restart paneflow-relay.service || true
    fi
fi

exit 0
