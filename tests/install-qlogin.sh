#!/bin/sh
# ./install qlogin against a scratch DESTDIR and a fake systemctl: the real system is never asked anything.
# Run it as a normal user:  tests/install-qlogin.sh
repo=$(cd "$(dirname "$0")/.." && pwd)
t=$(mktemp -d "${TMPDIR:-/tmp}/fd-install.XXXXXX") || exit 1
mkdir -p "$t/bin" "$t/target/release"
cat > "$t/bin/systemctl" <<'F'
#!/bin/sh
echo "$*" >> "$CALLS"
[ -n "${FAIL_ON:-}" ] && case "$*" in *"$FAIL_ON"*) exit 1 ;; esac
exit 0
F
chmod 755 "$t/bin/systemctl"
export CALLS="$t/calls" PATH="$t/bin:$PATH" SYSTEMCTL="$t/bin/systemctl"
fails=0
ok() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }
run() { : > "$CALLS"; out=$(DESTDIR="$t/root" CARGO_TARGET_DIR="$t/target" "$repo/install" "$@" 2>&1); code=$?; }
bin=$t/root/usr/local/bin/finedesktop-qlogin
unit=$t/root/etc/systemd/system/finedesktop-qlogin@.service

run qlogin
ok "no verb: usage and exit 2" '[ $code = 2 ] && [ ! -e "$t/root" ] && [ ! -s "$CALLS" ]'
: > "$CALLS"; out=$(env -u DESTDIR CARGO_TARGET_DIR="$t/target" "$repo/install" qlogin try 2>&1); code=$?
ok "not root and no DESTDIR: refused, nothing asked of systemctl" '[ $code = 1 ] && [ ! -s "$CALLS" ] && echo "$out" | grep -q root'
run qlogin try
ok "nothing built: refused, never builds" '[ $code = 1 ] && [ ! -e "$bin" ] && echo "$out" | grep -q "cargo build"'
printf 'an older build without the console login\n' > "$t/target/release/finedesktop"
run qlogin try
ok "a build without the console login is not installed as root program" '[ $code = 1 ] && [ ! -e "$bin" ] && [ ! -s "$CALLS" ]'
printf 'new finedesktop qlogin: the login on a text console\n' > "$t/target/release/finedesktop"
run qlogin try
ok "try: exit 0, both files, binary 755, unit 644" '[ $code = 0 ] && cmp -s "$bin" "$t/target/release/finedesktop" && [ "$(stat -c %a "$bin")" = 755 ] && [ "$(stat -c %a "$unit")" = 644 ]'
ok "try: tty4 only" '[ "$(cat "$CALLS")" = "daemon-reload
stop getty@tty4.service
start finedesktop-qlogin@tty4.service" ]'
FAIL_ON="start finedesktop-qlogin" run qlogin try
ok "try that cannot start gives tty4 back to getty" '[ $code = 1 ] && [ "$(tail -n 1 "$CALLS")" = "start getty@tty4.service" ]'
run qlogin use
ok "use: sddm off and tty1 on from the next boot, nothing stopped or started now" '[ $code = 0 ] && grep -qx "disable sddm.service" "$CALLS" && grep -qx "enable finedesktop-qlogin@tty1.service" "$CALLS" && ! grep -Eq "^(stop|start|restart)|--now" "$CALLS"'
FAIL_ON="enable finedesktop-qlogin" run qlogin use
ok "use that cannot enable puts sddm back" '[ $code = 1 ] && [ "$(tail -n 1 "$CALLS")" = "enable sddm.service" ]'
run qlogin undo
ok "undo: sddm back, tty4 back to getty" '[ $code = 0 ] && grep -qx "enable sddm.service" "$CALLS" && grep -qx "disable finedesktop-qlogin@tty1.service" "$CALLS" && grep -qx "stop finedesktop-qlogin@tty4.service" "$CALLS" && grep -qx "start getty@tty4.service" "$CALLS"'
ok "undo never stops tty1, where a session may be running" '! grep -Eq "stop.*tty1|--now.*tty1" "$CALLS"'
run --help
ok "help names qlogin try, use and undo" 'echo "$out" | grep -q "qlogin try" && echo "$out" | grep -q "qlogin use" && echo "$out" | grep -q "qlogin undo"'
ok "unit: runs the root-owned copy, on its own tty, getty only gives way there" 'grep -qx "ExecStart=/usr/local/bin/finedesktop-qlogin" "$repo/contrib/finedesktop-qlogin@.service" && grep -qx "TTYPath=/dev/%I" "$repo/contrib/finedesktop-qlogin@.service" && grep -qx "Conflicts=getty@%i.service" "$repo/contrib/finedesktop-qlogin@.service" && ! grep -q "autovt" "$repo/contrib/finedesktop-qlogin@.service"'
echo "$fails failed"
[ "$fails" = 0 ]
