# Run a command in a pty of the given size for N seconds, then print the screen.
import os, pty, sys, time, select, struct, fcntl, termios, pyte, signal
cols, rows, secs = int(sys.argv[1]), int(sys.argv[2]), float(sys.argv[3]); cmd = sys.argv[4:]
pid, fd = pty.fork()
if pid == 0:
    os.execvp(cmd[0], cmd)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack('HHHH', rows, cols, 0, 0))
os.kill(pid, signal.SIGWINCH)
scr = pyte.Screen(cols, rows); st = pyte.ByteStream(scr)
end = time.time() + secs
while time.time() < end:
    r, _, _ = select.select([fd], [], [], 0.1)
    if r:
        try: st.feed(os.read(fd, 65536))
        except OSError: break
os.write(fd, b'q'); time.sleep(0.5)
try:
    while select.select([fd], [], [], 0.2)[0]: st.feed(os.read(fd, 65536))
except OSError: pass
print('\n'.join(scr.display))
_, status = os.waitpid(pid, 0); print('exit status', status, 'alt-screen restored' if not scr.mode.__contains__(1049) else '')
