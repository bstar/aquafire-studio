#!/usr/bin/env bash
# Finds ALSA node settings that let the Scarlett 2i2 play glitch-free at low latency.
#
# Needs: a loopback cable from the Scarlett headphone output into Input 1 (Line), the
# Aquafire Studio CLI built in release mode, and to be run inside `nix develop` (realtime config).
#
#   nix develop -c tools/scarlett-sweep.sh [--wait-until HH:MM] [--seconds N]
#
# For each candidate it writes a WirePlumber rule for the Scarlett's Pro Audio nodes,
# restarts WirePlumber, and runs the loopback glitch test at 256, 128 and 64 frames.
# On exit (any exit) it removes the rule, restarts WirePlumber and puts the card back on HiFi.

set -u
CARD=alsa_card.usb-Focusrite_Scarlett_2i2_USB-00
RULE="$HOME/.config/wireplumber/wireplumber.conf.d/90-aquafire-studio-scarlett-test.conf"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
CLI="$HERE/target/release/aquafire-studio-cli"
OUT="${SWEEP_OUT:-$HERE/spikes/scarlett-sweep-$(date +%Y%m%d-%H%M).txt}"
WAIT_UNTIL=""
SECONDS_PER_TEST=15
while [ $# -gt 0 ]; do
  case "$1" in
    --wait-until) WAIT_UNTIL="$2"; shift 2 ;;
    --seconds) SECONDS_PER_TEST="$2"; shift 2 ;;
    *) echo "unknown argument $1"; exit 2 ;;
  esac
done

log() { echo "$(date +%H:%M:%S) $*" | tee -a "$OUT" >&2; }
present() { pactl list cards short 2>/dev/null | grep -q "Focusrite_Scarlett_2i2"; }

cleanup() {
  rm -f "$RULE"
  systemctl --user restart wireplumber
  sleep 4
  present && pactl set-card-profile "$CARD" HiFi 2>/dev/null
  log "cleanup: test rule removed, WirePlumber restarted, card profile $(pactl list cards 2>/dev/null | awk "/Name: $CARD/{f=1} f&&/Active Profile/{print \$3; exit}")"
}

# Wait for the interface (it can drop off its USB hub), but never start after WAIT_UNTIL.
if ! present; then
  [ -n "$WAIT_UNTIL" ] || { log "Scarlett not connected"; exit 1; }
  deadline=$(date -d "$WAIT_UNTIL" +%s)
  [ "$deadline" -lt "$(date +%s)" ] && deadline=$(date -d "tomorrow $WAIT_UNTIL" +%s)
  log "waiting for the Scarlett (until $WAIT_UNTIL)…"
  until present; do
    if [ "$(date +%s)" -gt "$deadline" ]; then log "the Scarlett did not come back before $WAIT_UNTIL; nothing tested"; exit 0; fi
    sleep 20
  done
  log "the Scarlett is back"
  sleep 8
fi
trap cleanup EXIT

apply() { # name props
  local name="$1" props="$2"
  if [ -z "$props" ]; then
    rm -f "$RULE"
  else
    cat > "$RULE" <<EOF
## TEMPORARY (Aquafire Studio Scarlett sweep, candidate "$name"). Removed when the sweep ends.
monitor.alsa.rules = [
  {
    matches = [ { node.name = "~alsa_(input|output).usb-Focusrite_Scarlett_2i2_USB-00.pro-.*" } ]
    actions = { update-props = { $props } }
  }
]
EOF
  fi
  systemctl --user restart wireplumber
  sleep 4
  pactl set-card-profile "$CARD" pro-audio
  sleep 3
  local seen
  seen=$(pw-dump 2>/dev/null | python3 -I -c "
import json,sys
for o in json.load(sys.stdin):
    p=(o.get('info') or {}).get('props') or {}
    if 'Scarlett' in str(p.get('node.name','')) and 'pro-output' in str(p.get('node.name','')):
        print(' '.join(f'{k.split(\".\")[-1]}={p[k]}' for k in sorted(p) if k in ('api.alsa.period-size','api.alsa.period-num','api.alsa.headroom','api.alsa.disable-tsched','api.alsa.disable-batch')))
")
  log "── $name  [$seen]"
}

test_at() { # frames seconds
  local line
  line=$("$CLI" glitch-test --frames "$1" --seconds "$2" 2>&1 | tail -1)
  log "   $line"
  echo "$line"
}

log "Aquafire Studio Scarlett sweep · results in $OUT"
apply "probe (stock settings)" ""
probe=$(test_at 512 4)
if echo "$probe" | grep -q "NO SIGNAL"; then
  log "no tone came back through the loopback cable: stopping (connect headphone out → Input 1, Line)"
  exit 0
fi

declare -a NAMES PROPS
add() { NAMES+=("$1"); PROPS+=("$2"); }
add "stock (IRQ, period 1024 × 3)" ""
add "IRQ period 64 × 2"        "api.alsa.period-size = 64, api.alsa.period-num = 2, api.alsa.headroom = 0, api.alsa.disable-tsched = true"
add "IRQ period 64 × 3"        "api.alsa.period-size = 64, api.alsa.period-num = 3, api.alsa.headroom = 0, api.alsa.disable-tsched = true"
add "IRQ period 48 × 4 (USB ms)" "api.alsa.period-size = 48, api.alsa.period-num = 4, api.alsa.headroom = 0, api.alsa.disable-tsched = true"
add "IRQ period 32 × 4"        "api.alsa.period-size = 32, api.alsa.period-num = 4, api.alsa.headroom = 0, api.alsa.disable-tsched = true"
add "IRQ period 64 × 3, no batch" "api.alsa.period-size = 64, api.alsa.period-num = 3, api.alsa.headroom = 0, api.alsa.disable-tsched = true, api.alsa.disable-batch = true"
add "timer, headroom 0"        "api.alsa.disable-tsched = false, api.alsa.headroom = 0"
add "timer, headroom 128"      "api.alsa.disable-tsched = false, api.alsa.headroom = 128"
add "timer, headroom 256"      "api.alsa.disable-tsched = false, api.alsa.headroom = 256"

declare -A SCORE
for i in "${!NAMES[@]}"; do
  apply "${NAMES[$i]}" "${PROPS[$i]}"
  total=0
  for f in 256 128 64; do
    r=$(test_at "$f" "$SECONDS_PER_TEST")
    g=$(echo "$r" | grep -oE '[0-9]+ GLITCHES' | grep -oE '[0-9]+' || true)
    echo "$r" | grep -q "CLEAN" && g=0
    echo "$r" | grep -q "NO SIGNAL" && g=9999
    [ -z "$g" ] && g=9999
    total=$((total + g * (f == 64 ? 4 : f == 128 ? 2 : 1)))
  done
  SCORE[$i]=$total
done

# Confirm the two best candidates with longer runs at 128 and 64.
best=$(for i in "${!SCORE[@]}"; do echo "${SCORE[$i]} $i"; done | sort -n | head -2 | awk '{print $2}')
log "══ confirming the best candidates with 60 s runs"
for i in $best; do
  apply "${NAMES[$i]} (confirm)" "${PROPS[$i]}"
  test_at 128 60 >/dev/null
  test_at 64 60 >/dev/null
done
log "══ done"
