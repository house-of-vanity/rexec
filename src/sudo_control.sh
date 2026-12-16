umask 077
base=
pump=
cleanup() {
    if [ -n "$pump" ]; then kill "$pump" 2>/dev/null; wait "$pump" 2>/dev/null; fi
    [ -n "$base" ] || return 0
    : > "$base/stopping"
    for fifo in "$base"/q.*/reply; do
        if [ -p "$fifo" ]; then (printf '%s\n' '-' >&4) 4<>"$fifo"; fi
    done
    if [ -r "$base/job" ] && IFS= read -r pid < "$base/job"; then
        case $pid in ''|*[!0-9]*) ;; *)
            # OpenSSH starts a separate process group for each session.
            if kill -0 "-$pid" 2>/dev/null; then target=-$pid; else target=$pid; fi
            if kill -TERM "$target" 2>/dev/null; then
                sleep 1
                if [ -r "$base/job" ] && IFS= read -r current < "$base/job" && [ "$current" = "$pid" ]; then
                    kill -KILL "$target" 2>/dev/null || :
                fi
            fi ;;
        esac
    fi
    rm -rf "$base"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
for parent in "${TMPDIR:-/tmp}" "${HOME:-}"; do
    case $parent in /*) ;; *) continue ;; esac
    base=$(mktemp -d "$parent/.rexec.XXXXXXXXXX" 2>/dev/null) || continue
    if [ "${1:-sudo}" = plain ]; then break; fi
    cat > "$base/askpass" <<'REXEC_ASKPASS'
@HELPER@
REXEC_ASKPASS
    if chmod 700 "$base/askpass" && "$base/askpass" 2>/dev/null && mkfifo "$base/events"; then break; fi
    rm -rf "$base"
    base=
done
if [ -z "$base" ]; then
    if [ "${1:-sudo}" = plain ]; then printf 'error Cannot create a private SSH session directory.\n'
    else printf 'error Cannot start sudo askpass in temp or home. Use --tty.\n'; fi
    exit 1
fi
if [ "${1:-sudo}" = plain ]; then
    printf 'ready %s\n' "$(printf '%s' "$base" | base64 | tr -d '\r\n')"
    while IFS= read -r packet; do :; done
    exit 0
fi
id -un > "$base/user" || exit 1
exec 3<>"$base/events" || exit 1
printf 'ready %s\n' "$(printf '%s' "$base/askpass" | base64 | tr -d '\r\n')"
(
    while IFS=' ' read -r op id kind <&3; do
        case $op in
            ask) prompt=$(dd if="$base/$id/prompt" bs=4096 count=1 2>/dev/null | base64 | tr -d '\r\n'); printf 'ask %s %s %s\n' "$id" "$kind" "$prompt" ;;
            closed) printf 'closed %s\n' "$id" ;;
        esac
    done
) &
pump=$!
while IFS= read -r packet; do
    id=${packet%% *}
    case $id in q.*) ;; *) continue ;; esac
    case $id in *[!a-zA-Z0-9.]*|*..*) continue ;; esac
    fifo=$base/$id/reply
    # The controller owns the FIFO until shutdown. A late reply cannot reach another request.
    if [ -p "$fifo" ] && kill -0 "$(cat "$base/$id/pid")" 2>/dev/null; then
        (printf '%s\n' "${packet#* }" >&4) 4<>"$fifo"
    fi
    unset packet
done
