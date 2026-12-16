#!/bin/sh
[ "$#" -gt 0 ] || exit 0
umask 077
base=${0%/*}
req=$(mktemp -d "$base/q.XXXXXXXXXX") || exit 1
id=${req##*/}
mkfifo "$req/reply" || exit 1
exec 4<>"$req/reply" || exit 1
printf '%s' "$1" > "$req/prompt" || exit 1
printf '%s\n' "$$" > "$req/pid"
kind=single
if mkdir "$base/seen.$PPID" 2>/dev/null && [ "$1" = "sudo password for $(cat "$base/user"): " ]; then
    kind=password
fi
exec 5>"$base/events" || exit 1
trap 'printf "closed %s\n" "$id" >&5' EXIT
trap 'exit 1' HUP INT TERM
printf 'ask %s %s\n' "$id" "$kind" >&5 || exit 1
IFS= read -r answer <&4 || exit 1
case $answer in
    +*) printf '%s\n' "${answer#+}" ;;
    *) exit 1 ;;
esac
