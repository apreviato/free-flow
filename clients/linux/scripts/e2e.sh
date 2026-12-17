#!/usr/bin/env bash
# Linux end-to-end test of the real backends: Xvfb, a private session bus,
# at-spi2-core and two GTK fixture windows (the target, and another app
# stacked over it). Runs on Linux only (CI: ubuntu-latest). Nothing on a
# real screen is captured or touched: each run starts its own display.
#
# Ubuntu packages:
#   sudo apt-get install -y xvfb at-spi2-core dbus dbus-x11 python3-gi gir1.2-gtk-3.0
#
# Set FREEFLOW_PYTHON to a Python with the brain installed to also run the
# whole client against the brain with the scripted fake model.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
# The fixture needs PyGObject, which the distribution's Python has.
FIXTURE_PYTHON=${FIXTURE_PYTHON:-/usr/bin/python3}

if [ "$(uname -s)" != "Linux" ]; then
  echo "e2e.sh runs on Linux only" >&2
  exit 2
fi

# Re-run inside a private D-Bus session so nothing reaches the user's bus.
if [ -z "${FREEFLOW_E2E_INNER:-}" ]; then
  exec env FREEFLOW_E2E_INNER=1 dbus-run-session -- "$0" "$@"
fi

mkdir -p "$ROOT/.scratch"
SCRATCH=$(mktemp -d "$ROOT/.scratch/linux-e2e.XXXXXXXX")
PIDS=()
cleanup() {
  local result=$?
  for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null || true; done
  for p in "${PIDS[@]}"; do wait "$p" 2>/dev/null || true; done
  if [ "$result" -eq 0 ]; then
    rm -rf -- "$SCRATCH"
  else
    printf 'Xvfb test logs kept in %s\n' "$SCRATCH" >&2
  fi
}
trap cleanup EXIT

# Xvfb selects an unused display and writes the number once it is ready.
Xvfb -displayfd 3 -screen 0 1280x800x24 -nolisten tcp +extension COMPOSITE +extension RANDR \
  3>"$SCRATCH/display" >"$SCRATCH/xvfb.log" 2>&1 &
PIDS+=($!)
for _ in $(seq 100); do
  [ -s "$SCRATCH/display" ] && break
  kill -0 "${PIDS[0]}" 2>/dev/null || break
  sleep 0.05
done
if ! read -r DISPLAY_NUM <"$SCRATCH/display" || [[ ! "$DISPLAY_NUM" =~ ^[0-9]+$ ]]; then
  echo "Xvfb did not report a display" >&2
  cat "$SCRATCH/xvfb.log" >&2
  exit 1
fi
printf 'Xvfb ready on display :%s\n' "$DISPLAY_NUM"
export DISPLAY=":$DISPLAY_NUM"

# The accessibility bus (at-spi2-core). The registry daemon starts on demand.
LAUNCHER=""
for c in /usr/libexec/at-spi-bus-launcher /usr/lib/at-spi2-core/at-spi-bus-launcher /usr/lib/at-spi-bus-launcher; do
  [ -x "$c" ] && LAUNCHER="$c" && break
done
if [ -z "$LAUNCHER" ]; then
  echo "at-spi-bus-launcher not found: install at-spi2-core" >&2
  exit 2
fi
"$LAUNCHER" --launch-immediately >"$SCRATCH/atspi.log" 2>&1 &
PIDS+=($!)
export NO_AT_BRIDGE=0 GTK_A11Y=atspi
sleep 0.5

start_fixture() { # status name color x y
  rm -f "$1"
  "$FIXTURE_PYTHON" "$ROOT/clients/linux/fixtures/gtk_fixture.py" "$1" --name "$2" --color "$3" --at "$4" "$5" \
    >"$1.log" 2>&1 &
  PIDS+=($!)
  for _ in $(seq 200); do
    [ -s "$1" ] && return 0
    sleep 0.05
  done
  echo "fixture $2 did not start:" >&2
  cat "$1.log" >&2
  exit 1
}

start_fixture "$SCRATCH/target.json" freeflow-fixture '#2050c0' 100 100
start_fixture "$SCRATCH/other.json" freeflow-other '#e02020' 300 200
sleep 0.5

export FREEFLOW_LINUX_E2E=1
export FREEFLOW_FIXTURE_STATUS="$SCRATCH/target.json"
export FREEFLOW_OTHER_STATUS="$SCRATCH/other.json"
cargo test --locked --manifest-path "$ROOT/clients/Cargo.toml" -p freeflow-linux --test xvfb_e2e -- --nocapture

# The whole product with a local model: `freeflow run --live` finds the model
# server, plans with it, and the client really clicks and types (XTest, on
# this private display). The model is a stand-in with scripted replies.
if [ -n "${FREEFLOW_PYTHON:-}" ]; then
  cargo build --locked --manifest-path "$ROOT/clients/Cargo.toml" -p freeflow-linux
  CLIENT_DIR=${CARGO_TARGET_DIR:-$ROOT/clients/target}/debug
  field() { "$FIXTURE_PYTHON" -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$@"; }
  grid() { # KEY: the control's center on the 0-1000 grid the model uses
    "$FIXTURE_PYTHON" -c 'import json, sys; x, y = json.load(open(sys.argv[1]))[sys.argv[2]]; print(round(x * 1000 / 1280), round(y * 1000 / 800))' \
      "$SCRATCH/target.json" "$1"
  }
  # A window manager gives windows the focus, as on a real desktop.
  openbox >"$SCRATCH/openbox.log" 2>&1 &
  PIDS+=($!)
  # The confirmation dialog, answered yes; what it was asked is kept.
  mkdir -p "$SCRATCH/bin" "$SCRATCH/home"
  printf '#!/bin/sh\nprintf "%%s\\n" "$@" >>"%s"\n' "$SCRATCH/asked.txt" >"$SCRATCH/bin/zenity"
  chmod +x "$SCRATCH/bin/zenity"
  sleep 1
  before=$(field "$SCRATCH/target.json" pressed)
  # Four turns: press the button, pick the field, write in it, press Return.
  "$FREEFLOW_PYTHON" "$ROOT/clients/scripts/fake_ollama.py" --delay "${FREEFLOW_E2E_DELAY:-2.5}" --log "$SCRATCH/ollama.jsonl" \
    --reply "click $(grid button_at)" \
    --reply "click $(grid name_at)" \
    --reply 'type "olá mundo"' \
    --reply 'press return' \
    --reply 'done "pressed the button and wrote the name"' >"$SCRATCH/ollama.port" &
  PIDS+=($!)
  for _ in $(seq 100); do [ -s "$SCRATCH/ollama.port" ] && break; sleep 0.05; done
  OLLAMA_PORT=$(sed 's/PORT //' "$SCRATCH/ollama.port")
  (
    cd "$SCRATCH/home"
    env HOME="$SCRATCH/home" PATH="$SCRATCH/bin:$CLIENT_DIR:$PATH" \
      FREEFLOW_OLLAMA_BASE_URL="http://127.0.0.1:$OLLAMA_PORT/v1" \
      "$FREEFLOW_PYTHON" -m freeflow.cli run --local-only --live --yes-live --text "press the button and write a name"
  ) | tee "$SCRATCH/live.log"
  [ "$(field "$SCRATCH/target.json" pressed)" -gt "$before" ] || { echo "the live run did not press the button" >&2; exit 1; }
  case "$(field "$SCRATCH/target.json" name)" in
    *"olá mundo"*) ;;
    *) echo "the live run did not type into the field" >&2; exit 1 ;;
  esac
  # Writing into a field the client names does not ask; Return in it does.
  grep -q "press return" "$SCRATCH/asked.txt" || { echo "Return ran without asking" >&2; exit 1; }
  ! grep -q "type " "$SCRATCH/asked.txt" || { echo "asked about plain typing: $(cat "$SCRATCH/asked.txt")" >&2; exit 1; }
  grep -q '"num_ctx": 8192' "$SCRATCH/ollama.jsonl" && grep -q '"jpeg": true' "$SCRATCH/ollama.jsonl"
  [ ! -e "$SCRATCH/home/runs" ] || { echo "a run log was written without being asked for" >&2; exit 1; }
  echo "live run with a local model: ok"
fi
