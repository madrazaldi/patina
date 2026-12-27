#!/usr/bin/env bash
# Run under a private X server. Compare two locally built debug clients at the same size.
set -euo pipefail
base=$1
candidate=$2
cli=$3
out=$4
mkdir -p "$out"
root=$(mktemp -d)
export XDG_CONFIG_HOME="$root/config" PATINA_DATA_DIR="$root/data" XDG_CACHE_HOME="$root/cache"
export PATINA_AUTOMATION="$root"
mkdir -p "$root/media/img"
ffmpeg -v error -f lavfi -i color=s=160x90:d=1 "$root/media/movie.mkv"
for n in {0..7}; do
    convert -size 160x240 gradient:navy-steelblue "$root/media/img/poster$n.jpg"
    convert -size 480x270 gradient:teal-black "$root/media/img/art$n.jpg"
done
python3 tools/mock_pms.py --media "$root/media" --port 0 >"$root/mock" 2>"$root/address" &
server=$!
trap 'kill "$server" 2>/dev/null || true; if [[ -n "${app:-}" ]]; then kill "$app" 2>/dev/null || true; fi' EXIT
for _ in {1..100}; do if grep -q 'mock PMS on' "$root/address"; then break; fi; sleep .1; done
"$cli" login --url "$(awk '/mock PMS on/{print $4; exit}' "$root/address")" --token mock
for route in settings library/1 item/100; do
    key=${route//\//-}
    for which in base candidate; do
        PATINA_ROUTE="/$route" "${!which}" &
        app=$!
        sleep 6
        kill -0 "$app"
        window=$(xdotool search --onlyvisible --pid "$app" | tail -1)
        xdotool windowsize "$window" 1200 800
        sleep 2
        import -window "$window" "$out/$key-$which.png"
        kill "$app"
        wait "$app" || true
        app=
    done
    compare -metric RMSE "$out/$key-base.png" "$out/$key-candidate.png" "$out/$key-diff.png" 2>"$out/$key.rmse" || test "$?" = 1
    awk -F'[()]' 'NF<3 || $2+0>0.12 { exit 1 }' "$out/$key.rmse"
done
