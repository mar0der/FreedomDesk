#!/usr/bin/env bash
# Run `freedomdesk host` in the background on a Mac: a per-user LaunchAgent that
# starts at login and is restarted if it stops. No root, no sudo.
#
#   macos-host-agent.sh install [--exe PATH] [-- HOST ARGS...]
#   macos-host-agent.sh uninstall | restart | status
#   macos-host-agent.sh print [--exe PATH] [--log PATH] [-- HOST ARGS...]
#
# Example: macos-host-agent.sh install -- --clipboard --ctrl-as-command
# `print` only writes the plist to stdout (works on any OS; used by the tests).
# Works with macOS's bash 3.2.
set -euo pipefail

LABEL=org.freedomdesk.host
PLIST=$HOME/Library/LaunchAgents/$LABEL.plist
LOG=$HOME/Library/Logs/FreedomDesk/host.log
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)

die() { echo "error: $*" >&2; exit 1; }
usage() { sed -n '2,12p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2; exit 2; }

template() {
  # Next to this script inside FreedomDesk.app, or in the source tree.
  local t
  for t in "$here/$LABEL.plist" "$here/../packaging/macos/$LABEL.plist"; do
    if [ -f "$t" ]; then echo "$t"; return; fi
  done
  die "$LABEL.plist template not found next to this script"
}

xml_escape() {
  printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g'
}

# render EXE LOG [HOST ARGS...]
render() {
  local exe=$1 log=$2 args='' a
  shift 2
  for a in "$@"; do
    case $a in *$'\n'*) die "host arguments cannot contain line breaks" ;; esac
    args="$args    <string>$(xml_escape "$a")</string>"$'\n'
  done
  # Values go through the environment and are spliced literally, so characters
  # that are special to sed or awk are safe.
  FD_EXE=$(xml_escape "$exe") FD_LOG=$(xml_escape "$log") FD_ARGS=$args awk '
    function put(line, key, value,   i) {
      i = index(line, key)
      return i ? substr(line, 1, i - 1) value substr(line, i + length(key)) : line
    }
    $0 == "@HOST_ARGS@" { printf "%s", ENVIRON["FD_ARGS"]; next }
    index($0, "@EXE@") { print put($0, "@EXE@", ENVIRON["FD_EXE"]); next }
    index($0, "@LOG@") { print put($0, "@LOG@", ENVIRON["FD_LOG"]); next }
    { print }
  ' "$(template)"
}

find_exe() {
  local e
  for e in "$here/../MacOS/freedomdesk" \
           "$HOME/Applications/FreedomDesk.app/Contents/MacOS/freedomdesk" \
           /Applications/FreedomDesk.app/Contents/MacOS/freedomdesk; do
    if [ -x "$e" ]; then echo "$(cd "$(dirname "$e")" && pwd)/freedomdesk"; return; fi
  done
  die "FreedomDesk.app not found in /Applications or ~/Applications; pass --exe PATH"
}

need_mac() { [ "$(uname)" = Darwin ] || die "this command only works on macOS"; }
domain() { echo "gui/$(id -u)"; }

unload() {
  # Fails if not loaded, but also with "in progress" while the job is still
  # stopping, so look at the job itself. Loading again too early would fail.
  launchctl bootout "$(domain)/$LABEL" 2>/dev/null || true
  local i
  for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    launchctl print "$(domain)/$LABEL" >/dev/null 2>&1 || return 0
    sleep 0.5
  done
  die "the running host did not stop"
}

cmd=${1:-}
[ $# -gt 0 ] && shift
exe='' log=$LOG
while [ $# -gt 0 ]; do
  case $1 in
    --exe) [ $# -ge 2 ] || usage; exe=$2; shift 2 ;;
    --log) [ $# -ge 2 ] || usage; log=$2; shift 2 ;;
    --) shift; break ;;
    *) usage ;;
  esac
done
# "$@" now holds the host arguments.

case $cmd in
  print)
    render "${exe:-/Applications/FreedomDesk.app/Contents/MacOS/freedomdesk}" "$log" "$@"
    ;;
  install)
    need_mac
    [ -n "$exe" ] || exe=$(find_exe)
    case $exe in /*) ;; *) exe=$PWD/$exe ;; esac
    [ -x "$exe" ] || die "$exe is not an executable file"
    # Catch a mistyped flag now instead of in a restart loop.
    "$exe" host "$@" --help >/dev/null || die "the host does not accept these arguments"
    mkdir -p "$(dirname "$PLIST")" "$(dirname "$log")"
    [ "$log" != "$LOG" ] || chmod 700 "$(dirname "$LOG")"
    render "$exe" "$log" "$@" > "$PLIST.new"
    plutil -lint "$PLIST.new" >/dev/null || die "generated an invalid plist: $PLIST.new"
    unload
    mv "$PLIST.new" "$PLIST"
    launchctl enable "$(domain)/$LABEL"
    launchctl bootstrap "$(domain)" "$PLIST"
    echo "Installed. The host starts now and at every login."
    echo "  Program:  $exe"
    echo "  Log:      $log"
    echo "Allow the two macOS prompts (Screen Recording, Accessibility) at this Mac."
    "$exe" id
    ;;
  uninstall)
    need_mac
    unload
    rm -f "$PLIST" "$PLIST.new"
    echo "Removed. The identity, access list and logs are kept."
    ;;
  restart)
    need_mac
    launchctl kickstart -k "$(domain)/$LABEL"
    ;;
  status)
    need_mac
    if ! launchctl print "$(domain)/$LABEL" 2>/dev/null | grep -E '^[[:space:]]*(state|pid|last exit code) ='; then
      echo "not installed (or not loaded)"
      exit 1
    fi
    echo "Last log lines ($log):"
    tail -n 15 "$log" 2>/dev/null || true
    ;;
  *) usage ;;
esac
