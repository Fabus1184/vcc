#!/bin/sh
# Vibe every tests/*.c, all at once, and compare the output with *.expected.
# This calls the model and costs money. Extra arguments go to vcc.
#   N=5 tests/run.sh      compiles each program 5 times
#   KEEP=dir tests/run.sh keeps the assembly
# Programs run in a sandbox: no network, no home. *.flags holds linker flags,
# *.exit the expected exit code if it is not 0.
cd "$(dirname "$0")" || exit 1
tmp=$(mktemp -d) && trap 'rm -rf "$tmp"' EXIT

check() {  # source, run number, vcc arguments
    src=$1 t=${1%.c} id=${1%.c}.$2; shift 2
    flags=$(cat "$t.flags" 2>/dev/null)
    ../vcc "$src" -o "$tmp/$id" --save-asm "$tmp/$id.s" "$@" $flags 2> "$tmp/$id.log" || return
    timeout 10 prlimit --as=1000000000 --cpu=5 --fsize=10000000 \
        bwrap --unshare-all --die-with-parent --ro-bind /usr /usr \
        --symlink usr/lib /lib --symlink usr/lib /lib64 --tmpfs /tmp \
        --ro-bind "$tmp/$id" /prog /prog > "$tmp/$id.out" 2>> "$tmp/$id.log"
    code=$?
    want=$(cat "$t.exit" 2>/dev/null || echo 0)
    [ $code = "$want" ] || { echo "exit code $code, expected $want" >> "$tmp/$id.log"; return; }
    cmp "$tmp/$id.out" "$t.expected" >> "$tmp/$id.log" 2>&1 && touch "$tmp/$id.ok"
}

for src in *.c; do
    for i in $(seq "${N:-1}"); do check "$src" "$i" "$@" & done
done
wait
[ -n "$KEEP" ] && mkdir -p "$KEEP" && cp "$tmp"/*.s "$KEEP"
fail=0
for log in "$tmp"/*.log; do
    id=$(basename "$log" .log)
    if [ -e "$tmp/$id.ok" ]; then echo "ok   $id"; else echo "FAIL $id"; fail=1; fi
    grep -v 'all builds so far' "$log" | sed 's/^/       /'
done
../vcc --costs | tail -1
exit $fail
