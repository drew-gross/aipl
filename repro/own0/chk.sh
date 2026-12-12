#!/bin/bash
# The repro still shows the bug iff the parse finishes (prints "parsed") and the run then crashes.
cd "$(dirname "$0")"
out=$(MallocScribble=1 ../../target/debug/aipl run 2>&1); rc=$?
if [ $rc = 139 ] && [ "$out" = "parsed" ]; then echo "REPRO ok ($(cat *.aipl | wc -l) lines)"; else echo "LOST rc=$rc: $(echo "$out" | head -c 600)"; fi
