#!/bin/sh
# Invoked through a per-test symlink: each fixture gets independent state while
# this executable stays immutable, avoiding ETXTBSY from concurrent fork/exec.
state=${0%/*}
case "$1" in
    worker)
        trap 'echo stopped > "$state/stopped"; exit 0' TERM INT
        echo started > "$state/started"
        while :; do sleep 0.02; done
        ;;
    run)
        "$0" worker </dev/null &
        echo "$!" > "$state/pid"
        while [ ! -f "$state/started" ]; do sleep 0.01; done
        echo client-ready > "$state/client-ready"
        while [ ! -f "$state/allow-client-exit" ]; do sleep 0.01; done
        echo "attached client exited"
        exit "$2"
        ;;
    rm)
        echo cleanup-started > "$state/cleanup-started"
        if [ -f "$state/gate" ]; then
            while [ ! -f "$state/allow-cleanup" ]; do sleep 0.01; done
        fi
        if [ ! -f "$state/stopped" ]; then
            kill -TERM "$(cat "$state/pid")"
            while [ ! -f "$state/stopped" ]; do sleep 0.01; done
        fi
        exit 0
        ;;
esac
exit 2
