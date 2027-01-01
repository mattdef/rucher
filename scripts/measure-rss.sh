#!/usr/bin/env bash
# Mesure le RSS d'un processus Linux via /proc/<pid>/smaps_rollup,
# pour la procédure RSS de docs/PERF_BASELINE.md.
#
# Usage :
#   scripts/measure-rss.sh <pid> [<pid> ...]
#   scripts/measure-rss.sh --name rucher          # premier processus du nom
#   scripts/measure-rss.sh --name rucher --all    # tous les processus du nom
#
# Sortie (une ligne par processus) :
#   pid=<pid> processus=<nom> rss_kib=<kib> rss_mib=<mib> source=/proc/<pid>/smaps_rollup
set -euo pipefail

name=""
all=0
pids=()

while [ $# -gt 0 ]; do
  case "$1" in
    --name)
      name="${2:?--name attend un nom de processus}"
      shift 2
      ;;
    --all)
      all=1
      shift
      ;;
    -h|--help)
      sed -n '2,12p' "$0"
      exit 0
      ;;
    --*)
      echo "option inconnue : $1" >&2
      exit 2
      ;;
    *)
      pids+=("$1")
      shift
      ;;
  esac
done

if [ -n "$name" ]; then
  mapfile -t found < <(pgrep -x "$name" || true)
  if [ "${#found[@]}" -eq 0 ]; then
    echo "aucun processus nommé « $name »" >&2
    exit 1
  fi
  if [ "$all" -eq 1 ]; then
    pids+=("${found[@]}")
  else
    pids+=("${found[0]}")
  fi
fi

if [ "${#pids[@]}" -eq 0 ]; then
  echo "usage : measure-rss.sh <pid> [<pid> ...] | --name <nom> [--all]" >&2
  exit 2
fi

for pid in "${pids[@]}"; do
  rollup="/proc/${pid}/smaps_rollup"
  if [ ! -r "$rollup" ]; then
    echo "illisible ou inexistant : $rollup" >&2
    exit 1
  fi
  rss_kib=$(awk '/^Rss:/ {print $2; exit}' "$rollup")
  if [ -z "$rss_kib" ]; then
    echo "ligne Rss absente dans $rollup" >&2
    exit 1
  fi
  proc_name=$(awk '/^Name:/ {print $2; exit}' "/proc/${pid}/status" 2>/dev/null || echo "?")
  rss_mib=$(awk -v kib="$rss_kib" 'BEGIN { printf "%.2f", kib / 1024 }')
  printf 'pid=%s processus=%s rss_kib=%s rss_mib=%s source=%s\n' \
    "$pid" "$proc_name" "$rss_kib" "$rss_mib" "$rollup"
done
