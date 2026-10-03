#!/bin/sh
# Waits up to two minutes for the Worker at $1 to report version $2 in its health
# answer, as it does once a deploy of that commit has taken. Fails if it never does.
set -eu

url=${1:?usage: packaging/check-worker.sh <url> <commit>}
commit=${2:?}
for _ in $(seq 24); do
    health=$(curl -sS --max-time 10 "$url/v1/health" || true)
    case $health in
        *"\"version\":\"$commit\""*) echo "check-worker: $url runs $commit"; exit 0 ;;
    esac
    sleep 5
done
echo "check-worker: $url still answers $health, not version $commit" >&2
exit 1
