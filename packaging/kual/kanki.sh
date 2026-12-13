#!/bin/bash
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
export DISPLAY=:0
export HOME=/mnt/us
if [ -z "${TZ:-}" ]; then
    if [ -r /var/local/system/tz ]; then
        KANKI_TZ="$(tr -d '\r\n' < /var/local/system/tz)"
        [ -n "$KANKI_TZ" ] && export TZ="$KANKI_TZ"
    elif [ -r /etc/localtime ]; then
        export TZ=":/etc/localtime"
    fi
fi
export XDG_CACHE_HOME=/tmp/kanki_xdg/cache
export XDG_DATA_HOME=/tmp/kanki_xdg/data
export SQLITE_TMPDIR="$SCRIPT_DIR/.tmp"
export KANKI_LOG_DIR="$SCRIPT_DIR/logs"
rm -rf "$SQLITE_TMPDIR"
mkdir -p "$XDG_CACHE_HOME" "$XDG_DATA_HOME" "$SQLITE_TMPDIR" "$KANKI_LOG_DIR"
cd "$SCRIPT_DIR"
chmod +x kanki-armel
exec ./kanki-armel > /tmp/kanki_stdio.log 2>&1
