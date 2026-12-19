#!/bin/sh
# usage: cpu.sh PID SECONDS -> exact on-CPU time (schedstat, ns) as % of one core, RSS, wakeups
pid=$1; secs=$2
a=$(cut -d' ' -f1 /proc/$pid/schedstat); wa=$(awk '/^voluntary_ctxt/{print $2}' /proc/$pid/status)
sleep $secs
b=$(cut -d' ' -f1 /proc/$pid/schedstat); wb=$(awk '/^voluntary_ctxt/{print $2}' /proc/$pid/status)
rss=$(awk '/VmRSS/{print $2}' /proc/$pid/status); hwm=$(awk '/VmHWM/{print $2}' /proc/$pid/status)
echo "pid $pid: $(( (b-a)/1000 )) us CPU in ${secs}s = $(echo "scale=5; ($b-$a)/10000000/$secs" | bc)% of one core; $(echo "scale=1; ($b-$a)/1000/($wb-$wa)" | bc) us per wakeup; $((wb-wa)) wakeups; RSS ${rss} KiB (peak ${hwm})"
