#!/usr/bin/env bash
# Run trial-webview once under the current environment, take three screenshots
# 300 ms apart, and record memory of the UI process and its WebKit helper processes
# plus GPU memory per process (nvidia-smi).
# Usage: measure-webview.sh <label> <outdir>   (env vars such as GSK_RENDERER pass through)
set -u
label=$1; out=$2
bin=${TRIAL_WEBVIEW_BIN:-target/debug/trial-webview}
mkdir -p "$out"
"$bin" --seconds 7 --autoclick ja >"$out/$label.stdout" 2>"$out/$label.stderr" &
pid=$!
sleep 3.5
mon=$(hyprctl -j monitors | python3 -c 'import json,sys;print(next(m["name"] for m in json.load(sys.stdin) if m["focused"]))')
for i in 1 2 3; do grim -o "$mon" "$out/$label-$i.png"; sleep 0.3; done
hyprctl layers | grep -q archentic-trial-webview && echo "layer: yes" >"$out/$label.meas" || echo "layer: no" >"$out/$label.meas"
descendants() { local c; for c in $(pgrep -P "$1"); do echo "$c"; descendants "$c"; done; }
kids=$(descendants "$pid" | tr '\n' ' ')
total=0
for p in $pid $kids; do
  r=$(awk '/VmRSS/{print $2}' /proc/$p/status 2>/dev/null); [ -n "$r" ] || continue
  echo "rss $(cat /proc/$p/comm) ${r} KiB" >>"$out/$label.meas"; total=$((total + r))
done
echo "rss_total $((total / 1024)) MiB" >>"$out/$label.meas"
# --query-compute-apps only lists C / C+G processes; the WebKit web process is a pure
# graphics (G) client, so the process table of plain nvidia-smi is used as well.
for p in $pid $kids; do
  nvidia-smi --query-compute-apps=pid,used_memory --format=csv,noheader 2>/dev/null | awk -F', ' -v p="$p" '$1==p{print "gpu_compute", $0}'
done >>"$out/$label.meas"
nvidia-smi | awk -v pids="$pid $kids" 'BEGIN{n=split(pids,a," ");for(i=1;i<=n;i++)P[a[i]]=1} /MiB/ && $5 in P {print "gpu", $0}' >>"$out/$label.meas"
echo "monitor $mon" >>"$out/$label.meas"
wait $pid; echo "exit $?" >>"$out/$label.meas"
