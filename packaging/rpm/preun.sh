#!/bin/sh

set -e

if [ "$1" = "0" ] && ! { [ -e /usr/bin/paneflow-server ] && [ -e /usr/bin/paneflow-relay ]; }; then
    rm -f /etc/yum.repos.d/paneflow.repo
    rm -f /etc/zypp/repos.d/paneflow.repo
fi

exit 0
