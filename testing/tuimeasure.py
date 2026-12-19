# Run the TUI in a pty, measure its CPU over a window, then quit.
import os, pty, sys, time, select, struct, fcntl, termios, signal
secs = float(sys.argv[1]); cmd = sys.argv[2:]
pid, fd = pty.fork()
if pid == 0: os.execvp(cmd[0], cmd)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack('HHHH', 30, 100, 0, 0)); os.kill(pid, signal.SIGWINCH)
def drain(t):
    end = time.time() + t; n = 0
    while time.time() < end:
        if select.select([fd], [], [], 0.2)[0]: n += len(os.read(fd, 65536))
    return n
drain(3)
cpu = lambda: int(open(f'/proc/{pid}/schedstat').read().split()[0])
a = cpu(); n = drain(secs); b = cpu()
rss = [l for l in open(f'/proc/{pid}/status') if l.startswith('VmRSS')][0].split()[1]
print(f"TUI: {(b-a)/1e3:.0f} us CPU in {secs:.0f}s = {(b-a)/1e7/secs:.4f}% of one core; {n/secs:.0f} bytes/s to the terminal; RSS {rss} KiB")
os.write(fd, b'q'); os.waitpid(pid, 0)
