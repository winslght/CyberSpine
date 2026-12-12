# Synthetic stdio peer. Launched explicitly with /bin/sh.
set -eu
trap '' TERM
[ "$PATH" = /usr/bin:/bin ]
[ "${SYNTHETIC_MARKER-unset}" = unset ]
[ "$(pwd -P)" = "$2" ]
read -r probe
[ "$probe" = ping ]
case "$1" in
    silent) exec sleep 30 ;;
    crash) exit 1 ;;
esac
echo ready
while read -r request; do
    case "$1" in
        hang)
            sleep 30 &
            echo "$!" > child.pid
            wait
            ;;
        flood) exec cat /dev/zero ;;
        normal) echo '{"assessment":"low","decision":"quiet"}' ;;
    esac
done
