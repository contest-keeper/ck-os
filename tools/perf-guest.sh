# shellcheck shell=bash
# Runs inside the guest, typed on the serial console by tools/qemu-smoke perf: boot time, memory, processes, stick
# traffic after the desktop is up and how long the contest programs take to open. It prints numbers and judges none; a
# number it could not take ends the run as failed.
# No tab characters: the interactive shell that reads this would complete on them.
export SYSTEMD_PAGER="" SYSTEMD_COLORS=0
missing=
uptime_s() { cut -d' ' -f1 /proc/uptime; }
disk=/sys/class/block/$(lsblk -no PKNAME "$(findmnt -no SOURCE /home | sed 's/\[.*//')" | head -1)
mb() { awk -v f="$1" '{printf "%.1f", $f / 2048}' "$disk/stat"; }
cuid=$(id -u contestant)
as_user() { runuser -u contestant -- env HOME=/home/contestant DISPLAY=:0 XAUTHORITY=/home/contestant/.Xauthority XDG_RUNTIME_DIR="/run/user/$cuid" DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$cuid/bus" "$@"; }
windows() { for w in $(as_user xprop -root _NET_CLIENT_LIST | grep -o '0x[0-9a-f]*'); do as_user xprop -id "$w" WM_CLASS; done 2>/dev/null; }
# warm=-warm keeps what ck-warm-up read at boot; otherwise the caches are emptied first.
drop() { [ -n "$warm" ] || { sync; echo 3 >/proc/sys/vm/drop_caches; }; }
warm=
# launch NAME COMMAND...: the time until a window of class NAME is on screen.
launch() {
  drop
  local start read0 seen=timeout
  start=$(date +%s%N) read0=$(mb 3)
  as_user setsid -f "${@:2}" >/dev/null 2>&1
  for _ in $(seq 600); do if windows | grep -qiE "$1"; then seen=ok; break; fi; sleep 0.2; done
  [ $seen = ok ] || missing+=" $1"
  echo "launch$warm $1 $seen $(( ($(date +%s%N) - start) / 1000000 ))ms read_MB $(awk -v a="$(mb 3)" -v b="$read0" 'BEGIN{print a - b}')"
  sleep 20
  echo "with $1 open: $(free -m | awk '/^Mem:/{print "used_MB " $3 " available_MB " $7}')"
  pkill -u contestant -i "$1"; sleep 5; pkill -9 -u contestant -i "$1"; sleep 2
}
# timed NAME COMMAND...: how long the command takes as the contestant.
timed() {
  drop
  local start
  start=$(date +%s%N)
  as_user "${@:2}" >/dev/null 2>&1
  local status=$?
  [ $status = 0 ] || missing+=" $1"
  echo "timed$warm $1 exit $status $(( ($(date +%s%N) - start) / 1000000 ))ms"
}
echo PERF_$((1+1))_BEGIN
# The desktop first, so the disk counters are the ones of the moment it appears.
panel=
for _ in $(seq 240); do panel=$(pgrep -u contestant -o -x 'xfce4-panel|icewm-session') && break; sleep 1; done
if [ -n "$panel" ]; then
  echo "panel started at $(awk -v u="$(uptime_s)" -v e="$(ps -o etimes= -p "$panel")" 'BEGIN{print u - e}')s after the kernel; read from the disk so far: $(mb 3) MB, written: $(mb 7) MB"
else
  missing+=" panel"
fi
timeout 240 systemctl is-system-running --wait
# Past the recorder's 60 s start delay, so the encoder is part of what is measured.
sleep 100
systemd-analyze
systemctl --failed --no-legend --plain
systemd-analyze blame | head -n 25
systemd-analyze critical-chain graphical.target
free -m
swapon --show
du -sh /boot/initrd.img-* /usr 2>/dev/null
df -m / /mnt/ck-ro 2>/dev/null | tail -n +2
echo "recorder $(cat /run/ck-recorder/state 2>/dev/null)"
ps -eo rss,comm --sort=-rss | head -n 20
echo "rss sum MB $(ps -eo rss= | awk '{s += $1} END {print int(s / 1024)}')"
sync; w0=$(mb 7)
top -b -n 2 -d 60 -o %CPU | awk '/^top -/{n++} n==2' | head -n 20
sync; echo "written to the disk in 60 idle seconds: $(awk -v a="$(mb 7)" -v b="$w0" 'BEGIN{print a - b}') MB"
# Warm first: the cold launches below empty the caches the boot filled.
browser=firefox; command -v chromium >/dev/null && browser=chromium
warm=-warm
launch 'firefox|chromium' "$browser" about:blank
launch 'codium|codeoss' codium
d=$(as_user mktemp -d); printf '#include <bits/stdc++.h>\nint main(){std::puts("x");}\n' >"$d/a.cpp"; chmod 0644 "$d/a.cpp"
timed g++ g++ -O2 -o "$d/a" "$d/a.cpp"
warm=
launch 'firefox|chromium' "$browser" about:blank
launch 'codium|codeoss' codium
launch codeblocks /usr/local/bin/ck-codeblocks
d=$(as_user mktemp -d); printf '#include <bits/stdc++.h>\nint main(){std::puts("x");}\n' >"$d/a.cpp"; echo 'class A{public static void main(String[] a){}}' >"$d/A.java"; chmod 0644 "$d"/*
timed g++ g++ -O2 -o "$d/a" "$d/a.cpp"
if [ -e /etc/ck/languages ] && ! grep -qw java /etc/ck/languages; then echo "timed javac skipped: this image has no Java"; else timed javac javac -d "$d" "$d/A.java"; fi
[ -z "$missing" ] || echo "PERF_$((1+1))_MISSING$missing"
echo PERF_$((1+1))_END
