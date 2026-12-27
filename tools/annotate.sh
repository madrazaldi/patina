#!/usr/bin/env bash
# tools/annotate.sh <command...>: run it, and when it fails repeat its errors as a GitHub annotation,
# so that they show on the pull request without opening the log.
set -uo pipefail
log=$(mktemp)
"$@" 2>&1 | tee "$log"
code=${PIPESTATUS[0]}
if [[ $code != 0 ]]; then
  text=$(sed $'s/\x1b\\[[0-9;]*m//g; s/\r$//' "$log" |
    awk '/error(\[|:| )|panicked|FAILED|✘|Changed:|: (mean|there is no)/ { left = 9 } left > 0 && !/^ *(Compiling|Failed frontend|builtin-|cd |\/Applications)/ { print substr($0, 1, 400); left-- }' | head -c 30000)
  [[ -n $text ]] || text=$(tail -n 40 "$log")
  text=${text//'%'/%25}
  text=${text//$'\n'/%0A}
  echo "::error title=$1 ${2:-} failed::$text"
fi
rm -f "$log"
exit "$code"
